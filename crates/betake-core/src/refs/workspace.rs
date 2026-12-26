use std::collections::HashMap;
use std::num::NonZeroU64;

use betake_observation::{
    CheckedMatches, DescribedElement, ElementDescriptor, ElementTarget, FindRequest, Found,
    HeldQuery, HeldRefs, LifecycleToken, ObservationError, Observed, ObservedPage, PageSurvey,
    PendingFind, Prepared, Published, Ref, RefLimits, RefNumbers, RefTable, Scope, Snapshot,
    SnapshotRequest, prepare_find, prepare_snapshot, survey,
};

use crate::ids::TabId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Document {
    tab: TabId,
    token: LifecycleToken,
}

impl Document {
    pub(crate) fn at(tab: TabId, token: LifecycleToken) -> Self {
        Self { tab, token }
    }

    pub fn tab(&self) -> TabId {
        self.tab
    }

    pub fn survey(&self, page: &ObservedPage, scope: Scope) -> TabSurvey {
        TabSurvey {
            tab: self.tab,
            survey: survey(self.token, page, scope),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabSurvey {
    tab: TabId,
    survey: PageSurvey,
}

impl TabSurvey {
    pub fn tab(&self) -> TabId {
        self.tab
    }

    pub fn url(&self) -> &str {
        &self.survey.url
    }

    pub fn elements(&self) -> &[DescribedElement] {
        &self.survey.elements
    }

    pub fn frame_urls(&self) -> &[String] {
        &self.survey.frame_urls
    }

    pub fn page(&self) -> &PageSurvey {
        &self.survey
    }

    pub fn document(&self) -> Document {
        Document::at(self.tab, self.survey.token)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabHeldQuery {
    document: Document,
    query: HeldQuery,
}

impl TabHeldQuery {
    pub fn known(&self) -> &[ElementTarget] {
        self.query.known()
    }

    pub fn answer(self, same: &[Option<i64>]) -> TabHeldRefs {
        TabHeldRefs {
            document: self.document,
            refs: self.query.answer(same),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabHeldRefs {
    document: Document,
    refs: HeldRefs,
}

impl TabHeldRefs {
    pub fn none(document: Document) -> Self {
        Self {
            document,
            refs: HeldRefs::default(),
        }
    }

    pub fn listed(survey: &TabSurvey, held: impl IntoIterator<Item = (usize, Ref)>) -> Self {
        Self {
            document: survey.document(),
            refs: held.into_iter().collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unpublished<T> {
    tab: TabId,
    prepared: Prepared<T>,
}

impl<T> Unpublished<T> {
    pub fn tab(&self) -> TabId {
        self.tab
    }

    pub fn view(&self) -> &T {
        self.prepared.view()
    }

    pub fn refs(&self) -> &[(Ref, ElementTarget)] {
        self.prepared.refs()
    }

    pub fn descriptors(&self) -> &[(Ref, ElementDescriptor)] {
        self.prepared.descriptors()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnpublishedFind {
    tab: TabId,
    pending: PendingFind,
}

impl UnpublishedFind {
    pub fn url_targets(&self) -> Vec<&ElementTarget> {
        self.pending.url_targets()
    }

    pub fn finish(self, urls: Vec<Option<String>>) -> Result<Unpublished<Found>, ObservationError> {
        Ok(Unpublished {
            tab: self.tab,
            prepared: self.pending.finish(urls)?,
        })
    }
}

#[derive(Debug)]
pub struct WorkspaceRefs {
    limits: RefLimits,
    numbers: RefNumbers,
    tabs: HashMap<TabId, RefTable>,
}

impl Default for WorkspaceRefs {
    fn default() -> Self {
        Self::new(RefLimits::default())
    }
}

impl WorkspaceRefs {
    pub fn new(limits: RefLimits) -> Self {
        Self {
            limits,
            numbers: RefNumbers::default(),
            tabs: HashMap::new(),
        }
    }

    pub fn next_number(&self) -> NonZeroU64 {
        self.numbers.next_number()
    }

    pub fn document(&mut self, tab: TabId) -> Document {
        Document {
            tab,
            token: self.parts(tab).0.token(),
        }
    }

    pub fn held_query(&self, document: &Document, found: &[ElementTarget]) -> Option<TabHeldQuery> {
        if !self.owns(*document) {
            return None;
        }
        Some(TabHeldQuery {
            document: *document,
            query: self.tabs.get(&document.tab)?.held_query(found)?,
        })
    }

    fn held<'h>(
        &self,
        document: &Document,
        held: &'h TabHeldRefs,
    ) -> Result<&'h HeldRefs, ObservationError> {
        if held.document == *document && self.owns(held.document) {
            Ok(&held.refs)
        } else {
            Err(ObservationError::StateChanged)
        }
    }

    pub fn snapshot(
        &mut self,
        document: &Document,
        page: &ObservedPage,
        held: &TabHeldRefs,
        request: SnapshotRequest,
    ) -> Result<Unpublished<Snapshot>, ObservationError> {
        let held = self.held(document, held)?;
        let prepared = prepare_snapshot(
            document.token,
            &document.tab.to_string(),
            page,
            held,
            &mut self.numbers,
            request,
        )?;
        Ok(Unpublished {
            tab: document.tab,
            prepared,
        })
    }

    pub fn find(
        &mut self,
        document: &Document,
        matches: &CheckedMatches,
        held: &TabHeldRefs,
        request: &FindRequest,
    ) -> Result<UnpublishedFind, ObservationError> {
        let held = self.held(document, held)?;
        Ok(UnpublishedFind {
            tab: document.tab,
            pending: prepare_find(document.token, matches, held, &mut self.numbers, request),
        })
    }

    pub fn include<T>(
        &mut self,
        unpublished: &mut Unpublished<T>,
        target: ElementTarget,
        descriptor: ElementDescriptor,
    ) -> Ref {
        unpublished
            .prepared
            .include(&mut self.numbers, target, descriptor)
    }

    pub fn publish<T: Observed>(
        &mut self,
        unpublished: Unpublished<T>,
    ) -> Result<Published<T>, ObservationError> {
        self.parts(unpublished.tab).0.publish(unpublished.prepared)
    }

    pub fn add<T: Observed>(
        &mut self,
        unpublished: Unpublished<T>,
    ) -> Result<Published<T>, ObservationError> {
        self.parts(unpublished.tab).0.add(unpublished.prepared)
    }

    pub fn attach(
        &mut self,
        survey: &TabSurvey,
        elements: &[DescribedElement],
        known: &TabHeldRefs,
        supersede: bool,
    ) -> Result<Vec<Option<Ref>>, ObservationError> {
        let known = self.held(&survey.document(), known)?;
        let (table, numbers) = self.parts(survey.tab);
        table.attach(numbers, survey.survey.token, elements, known, supersede)
    }

    pub fn active(&self, tab: TabId) -> impl Iterator<Item = (Ref, &ElementTarget)> {
        self.tabs.get(&tab).into_iter().flat_map(RefTable::active)
    }

    pub fn current(&self, tab: TabId) -> impl Iterator<Item = (Ref, &ElementTarget)> {
        self.tabs.get(&tab).into_iter().flat_map(RefTable::current)
    }

    pub fn descriptor(&self, tab: TabId, reference: Ref) -> Option<&ElementDescriptor> {
        self.tabs.get(&tab)?.descriptor(reference)
    }

    pub fn invalidate_tab(&mut self, tab: TabId) {
        if let Some(table) = self.tabs.get_mut(&tab) {
            table.invalidate();
        }
    }

    pub fn invalidate_all(&mut self) {
        for table in self.tabs.values_mut() {
            table.invalidate();
        }
    }

    pub(crate) fn owns(&self, document: Document) -> bool {
        self.tabs
            .get(&document.tab)
            .is_some_and(|table| table.issued(document.token))
    }

    pub(crate) fn table(&self, tab: TabId) -> Option<&RefTable> {
        self.tabs.get(&tab)
    }

    pub(crate) fn parts(&mut self, tab: TabId) -> (&mut RefTable, &mut RefNumbers) {
        let limits = self.limits;
        (
            self.tabs
                .entry(tab)
                .or_insert_with(|| RefTable::new(limits)),
            &mut self.numbers,
        )
    }
}
