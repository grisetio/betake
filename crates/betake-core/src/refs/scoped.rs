use betake_observation::{
    DescribedElement, ElementDescriptor, ElementTarget, HeldQuery, ObservationKind, Ref, RefStatus,
    Replacement as TableReplacement,
};

use crate::ids::TabId;
use crate::refs::refusal::{ListedControl, RefRefusal};
use crate::refs::workspace::{Document, TabHeldRefs, TabSurvey, WorkspaceRefs};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedRef {
    document: Document,
    reference: Ref,
    target: ElementTarget,
}

impl ScopedRef {
    pub fn tab(&self) -> TabId {
        self.document.tab()
    }

    pub fn document(&self) -> Document {
        self.document
    }

    pub fn reference(&self) -> Ref {
        self.reference
    }

    pub fn target(&self) -> &ElementTarget {
        &self.target
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unresolved {
    Refused(RefRefusal),
    Superseded(SupersededRef),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupersededRef {
    tab: TabId,
    by: ObservationKind,
    target: ElementTarget,
}

impl SupersededRef {
    pub fn by(&self) -> ObservationKind {
        self.by
    }

    pub fn search(&self) -> ElementSearch {
        ElementSearch {
            tab: self.tab,
            target: self.target.clone(),
        }
    }

    pub fn refusal(self, now: Option<Ref>) -> RefRefusal {
        RefRefusal::Superseded { by: self.by, now }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementSearch {
    tab: TabId,
    target: ElementTarget,
}

impl ElementSearch {
    pub fn of(tab: TabId, target: ElementTarget) -> Self {
        Self { tab, target }
    }

    pub fn tab(&self) -> TabId {
        self.tab
    }

    pub fn target(&self) -> &ElementTarget {
        &self.target
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldAnswer {
    Held(Ref),
    NotHeld,
    Unusable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleReplay {
    Never,
    BeforeVisibleInput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replacing {
    scoped: ScopedRef,
    wanted: Option<ElementDescriptor>,
}

impl Replacing {
    pub fn tab(&self) -> TabId {
        self.scoped.tab()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Replacement {
    Retry(RetryRef),
    Listing(ReplacementListing),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryRef {
    document: Document,
    reference: Ref,
    target: ElementTarget,
}

impl RetryRef {
    pub fn tab(&self) -> TabId {
        self.document.tab()
    }

    pub fn reference(&self) -> Ref {
        self.reference
    }

    pub fn target(&self) -> &ElementTarget {
        &self.target
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacementListing {
    scoped: ScopedRef,
    surveyed: TabSurvey,
    shown: Vec<DescribedElement>,
}

impl ReplacementListing {
    pub fn tab(&self) -> TabId {
        self.scoped.tab()
    }

    pub fn document(&self) -> Document {
        self.surveyed.document()
    }

    pub fn targets(&self) -> Vec<ElementTarget> {
        self.shown
            .iter()
            .filter_map(|element| element.target.clone())
            .collect()
    }
}

enum Pick {
    Nothing,
    Index(usize),
    Unusable,
}

fn pick(same: &[Option<i64>], known: usize) -> Pick {
    let Some(Some(index)) = same.first().copied() else {
        return Pick::Nothing;
    };
    let wrapped = if index < 0 {
        i64::try_from(known)
            .ok()
            .and_then(|known| index.checked_add(known))
    } else {
        Some(index)
    };
    wrapped
        .and_then(|index| usize::try_from(index).ok())
        .filter(|&index| index < known)
        .map_or(Pick::Unusable, Pick::Index)
}

impl TabSurvey {
    pub fn present(&self) -> Vec<ElementTarget> {
        self.elements()
            .iter()
            .filter_map(|element| element.target.clone())
            .collect()
    }
}

impl WorkspaceRefs {
    pub fn resolve(&self, tab: TabId, reference: Ref) -> Result<ScopedRef, Unresolved> {
        let unknown = Unresolved::Refused(RefRefusal::Unknown);
        let Some(table) = self.table(tab) else {
            return Err(unknown);
        };
        match table.status(reference) {
            RefStatus::Active(target) => Ok(ScopedRef {
                document: Document::at(tab, table.token()),
                reference,
                target: target.clone(),
            }),
            RefStatus::Stale => Err(match table.superseded(reference) {
                Some(supersession) => Unresolved::Superseded(SupersededRef {
                    tab,
                    by: supersession.observation,
                    target: supersession.target.clone(),
                }),
                None => Unresolved::Refused(RefRefusal::Stale),
            }),
            RefStatus::Unknown => Err(unknown),
        }
    }

    pub fn expire(&mut self, tab: TabId, reference: Ref) {
        if self.table(tab).is_some() {
            self.parts(tab).0.expire_ref(reference);
        }
    }

    pub fn search_held(&self, search: &ElementSearch) -> Option<HeldQuery> {
        self.table(search.tab)?
            .held_query(std::slice::from_ref(&search.target))
    }

    pub fn held_answer(query: HeldQuery, same: &[Option<i64>]) -> HeldAnswer {
        match pick(same, query.known().len()) {
            Pick::Nothing => HeldAnswer::NotHeld,
            Pick::Unusable => HeldAnswer::Unusable,
            Pick::Index(index) => i64::try_from(index)
                .ok()
                .and_then(|index| query.answer(&[Some(index)]).get(0))
                .map_or(HeldAnswer::Unusable, HeldAnswer::Held),
        }
    }

    pub fn adopt(
        &mut self,
        search: &ElementSearch,
        survey: &TabSurvey,
        same: &[Option<i64>],
    ) -> Option<Ref> {
        if search.tab != survey.tab() {
            return None;
        }
        let present: Vec<&DescribedElement> = survey
            .elements()
            .iter()
            .filter(|element| element.target.is_some())
            .collect();
        let Pick::Index(index) = pick(same, present.len()) else {
            return None;
        };
        let element = (*present.get(index)?).clone();
        self.attach(
            survey,
            &[element],
            &TabHeldRefs::none(survey.document()),
            false,
        )
        .ok()?
        .first()
        .copied()
        .flatten()
    }

    fn expire_owned(&mut self, document: Document, reference: Ref) {
        if self.owns(document) {
            self.expire(document.tab(), reference);
        }
    }

    pub fn stale_drive(&mut self, scoped: ScopedRef, replay: StaleReplay) -> Option<Replacing> {
        if !self.owns(scoped.document) {
            return None;
        }
        match replay {
            StaleReplay::Never => {
                self.expire(scoped.tab(), scoped.reference);
                None
            }
            StaleReplay::BeforeVisibleInput => Some(Replacing {
                wanted: self.descriptor(scoped.tab(), scoped.reference).cloned(),
                scoped,
            }),
        }
    }

    pub fn unobserved(&mut self, replacing: Replacing) -> RefRefusal {
        self.expire_owned(replacing.scoped.document, replacing.scoped.reference);
        RefRefusal::Detached
    }

    pub fn replace(
        &mut self,
        replacing: Replacing,
        survey: TabSurvey,
        listing_limit: usize,
    ) -> Result<Replacement, RefRefusal> {
        let Replacing { scoped, wanted } = replacing;
        let tab = scoped.tab();
        let replaced =
            if survey.tab() == tab && self.owns(scoped.document) && self.owns(survey.document()) {
                self.parts(tab)
                    .0
                    .replacement(
                        scoped.reference,
                        wanted,
                        &scoped.target,
                        survey.page(),
                        listing_limit,
                    )
                    .ok()
            } else {
                None
            };
        match replaced {
            Some(TableReplacement::Found(target)) => Ok(Replacement::Retry(RetryRef {
                document: scoped.document,
                reference: scoped.reference,
                target,
            })),
            Some(TableReplacement::Listing(shown)) if !shown.is_empty() => {
                Ok(Replacement::Listing(ReplacementListing {
                    scoped,
                    surveyed: survey,
                    shown,
                }))
            }
            Some(TableReplacement::Listing(_)) | None => {
                self.expire_owned(scoped.document, scoped.reference);
                Err(RefRefusal::Detached)
            }
        }
    }

    pub fn replacement_listed(
        &mut self,
        listing: ReplacementListing,
        held: &TabHeldRefs,
    ) -> RefRefusal {
        if !self.owns(listing.scoped.document) {
            return RefRefusal::Detached;
        }
        let attached = self.attach(&listing.surveyed, &listing.shown, held, false);
        self.expire_owned(listing.scoped.document, listing.scoped.reference);
        match attached {
            Ok(refs) => RefRefusal::Replaced {
                controls: refs
                    .into_iter()
                    .zip(&listing.shown)
                    .map(|(reference, element)| ListedControl::of(reference, element))
                    .collect(),
            },
            Err(_) => RefRefusal::Detached,
        }
    }

    pub fn retry_stale(&mut self, retry: RetryRef) {
        self.expire_owned(retry.document, retry.reference);
    }
}

#[cfg(test)]
mod tests {
    use betake_observation::{
        ElementTarget, ObservedPage, PageSnapshot, Ref, Scope, SnapshotDocument, SnapshotEntry,
        SnapshotNode,
    };

    use super::{ReplacementListing, TabHeldRefs, WorkspaceRefs};
    use crate::ids::TabId;
    use crate::refs::refusal::RefRefusal;

    fn tab() -> TabId {
        TabId::parse("tab-1").unwrap()
    }

    fn page(role: &str, name: &str, target: &str) -> ObservedPage {
        let node = |depth, role: &str, name: Option<&str>, target: Option<&str>| {
            SnapshotEntry::Node(SnapshotNode {
                depth,
                role: role.to_owned(),
                name: name.map(str::to_owned),
                states: Vec::new(),
                target: target.map(|token| ElementTarget::new(token).unwrap()),
                interactive: target.is_some(),
            })
        };
        ObservedPage::check(PageSnapshot {
            url: "https://example.test/app".to_owned(),
            document: SnapshotDocument {
                entries: vec![
                    node(0, "document", None, None),
                    node(1, role, Some(name), Some(target)),
                ],
            },
        })
        .unwrap()
    }

    fn attached(refs: &mut WorkspaceRefs, target: &str) -> Ref {
        let document = refs.document(tab());
        let surveyed = document.survey(&page("button", "Save", target), Scope::Page);
        refs.attach(
            &surveyed,
            surveyed.elements(),
            &TabHeldRefs::none(document),
            false,
        )
        .unwrap()[0]
            .unwrap()
    }

    fn active(refs: &WorkspaceRefs) -> Vec<(Ref, ElementTarget)> {
        refs.active(tab())
            .map(|(reference, target)| (reference, target.clone()))
            .collect()
    }

    #[test]
    fn a_listing_of_a_ref_from_another_workspace_never_attaches_here() {
        let mut first = WorkspaceRefs::default();
        let mut second = WorkspaceRefs::default();
        let reference = attached(&mut first, "first");
        assert_eq!(reference, attached(&mut second, "second"));
        let before = active(&second);
        let document = second.document(tab());
        let surveyed = document.survey(&page("link", "Next", "next"), Scope::Page);
        let listing = ReplacementListing {
            scoped: first.resolve(tab(), reference).unwrap(),
            shown: surveyed.elements().to_vec(),
            surveyed,
        };
        assert_eq!(
            RefRefusal::Detached,
            second.replacement_listed(listing, &TabHeldRefs::none(document))
        );
        assert_eq!(before, active(&second));
    }
}
