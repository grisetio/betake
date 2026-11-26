#[cfg(test)]
mod ownership {
    use std::num::NonZeroUsize;

    use betake_core::TabId;
    use betake_core::refs::{
        Document, RefRefusal, Replacement, Replacing, ScopedRef, StaleReplay, TabHeldRefs,
        WorkspaceRefs,
    };
    use betake_observation::{
        CheckedMatches, DEFAULT_CONTENT_BYTES, DEFAULT_LIST_ITEMS, ElementMatch, ElementTarget,
        Extent, FindExtent, FindRequest, LookupKind, Mode, ObservationError, ObservedPage,
        PageSnapshot, Ref, Scope, SnapshotDocument, SnapshotEntry, SnapshotNode, SnapshotRequest,
    };

    const LISTING_LIMIT: usize = 10;

    fn tab() -> TabId {
        TabId::parse("tab-1").unwrap()
    }

    fn other_tab() -> TabId {
        TabId::parse("tab-2").unwrap()
    }

    fn target(token: &str) -> ElementTarget {
        ElementTarget::new(token).unwrap()
    }

    fn node(depth: i64, role: &str, name: Option<&str>, target: Option<&str>) -> SnapshotEntry {
        SnapshotEntry::Node(SnapshotNode {
            depth,
            role: role.to_owned(),
            name: name.map(str::to_owned),
            states: Vec::new(),
            target: target.map(|token| ElementTarget::new(token).unwrap()),
            interactive: target.is_some(),
        })
    }

    fn page(controls: &[(&str, &str, &str)]) -> ObservedPage {
        let mut entries = vec![node(0, "document", None, None)];
        entries.extend(
            controls
                .iter()
                .map(|&(role, name, target)| node(1, role, Some(name), Some(target))),
        );
        ObservedPage::check(PageSnapshot {
            url: "https://example.test/app".to_owned(),
            document: SnapshotDocument { entries },
        })
        .unwrap()
    }

    fn save(target: &str) -> ObservedPage {
        page(&[("button", "Save", target)])
    }

    fn request() -> SnapshotRequest {
        SnapshotRequest {
            mode: Mode::All,
            scope: Scope::Page,
            extent: Extent::Bounded(NonZeroUsize::new(DEFAULT_CONTENT_BYTES).unwrap()),
        }
    }

    fn observed(refs: &mut WorkspaceRefs, page: &ObservedPage) -> Ref {
        let document = refs.document(tab());
        let unpublished = refs
            .snapshot(&document, page, &TabHeldRefs::none(document), request())
            .unwrap();
        let published = refs.publish(unpublished).unwrap();
        published.refs()[0].0
    }

    fn held_first(refs: &WorkspaceRefs, document: &Document, found: &str) -> TabHeldRefs {
        let query = refs.held_query(document, &[target(found)]).unwrap();
        assert_eq!(&[target("first")][..], query.known());
        query.answer(&[Some(0)])
    }

    fn found() -> CheckedMatches {
        CheckedMatches::check(vec![ElementMatch {
            role: "button".to_owned(),
            name: Some("Save".to_owned()),
            target: Some(target("found")),
            text: None,
            name_mismatch: false,
        }])
        .unwrap()
    }

    fn find_request() -> FindRequest {
        FindRequest {
            kind: LookupKind::Role,
            query: "button".to_owned(),
            name: None,
            extent: FindExtent::Limit(NonZeroUsize::new(DEFAULT_LIST_ITEMS).unwrap()),
            with_url: false,
        }
    }

    fn refused_held(refs: &mut WorkspaceRefs, document: &Document, held: &TabHeldRefs) {
        assert_eq!(
            Some(ObservationError::StateChanged),
            refs.snapshot(document, &save("found"), held, request())
                .err()
        );
        assert_eq!(
            Some(ObservationError::StateChanged),
            refs.find(document, &found(), held, &find_request()).err()
        );
        let surveyed = document.survey(&save("found"), Scope::Page);
        assert_eq!(
            Err(ObservationError::StateChanged),
            refs.attach(&surveyed, surveyed.elements(), held, false)
        );
    }

    fn active(refs: &WorkspaceRefs) -> Vec<(String, String)> {
        refs.active(tab())
            .map(|(reference, target)| (reference.to_string(), target.as_str().to_owned()))
            .collect()
    }

    fn kept(target: &str) -> Vec<(String, String)> {
        vec![("@e1".to_owned(), target.to_owned())]
    }

    struct Workspaces {
        first: WorkspaceRefs,
        second: WorkspaceRefs,
        scoped: ScopedRef,
    }

    fn workspaces() -> Workspaces {
        let mut first = WorkspaceRefs::default();
        let mut second = WorkspaceRefs::default();
        let reference = observed(&mut first, &save("first"));
        assert_eq!(reference, observed(&mut second, &save("second")));
        let scoped = first.resolve(tab(), reference).unwrap();
        Workspaces {
            first,
            second,
            scoped,
        }
    }

    fn replacing(workspaces: &mut Workspaces) -> Replacing {
        workspaces
            .first
            .stale_drive(workspaces.scoped.clone(), StaleReplay::BeforeVisibleInput)
            .unwrap()
    }

    #[test]
    fn a_ref_from_another_workspace_is_never_driven_here() {
        for replay in [StaleReplay::Never, StaleReplay::BeforeVisibleInput] {
            let Workspaces {
                mut second, scoped, ..
            } = workspaces();
            assert_eq!(None, second.stale_drive(scoped, replay));
            assert_eq!(kept("second"), active(&second));
        }
    }

    #[test]
    fn a_replacement_from_another_workspace_never_finds_a_target_here() {
        let mut workspaces = workspaces();
        let replacing = replacing(&mut workspaces);
        let surveyed = workspaces
            .second
            .document(tab())
            .survey(&save("second-again"), Scope::Page);
        assert_eq!(
            Err(RefRefusal::Detached),
            workspaces
                .second
                .replace(replacing.clone(), surveyed, LISTING_LIMIT)
        );
        assert_eq!(
            RefRefusal::Detached,
            workspaces.second.unobserved(replacing)
        );
        assert_eq!(kept("second"), active(&workspaces.second));
    }

    #[test]
    fn a_retry_from_another_workspace_never_expires_a_ref_here() {
        let mut workspaces = workspaces();
        let replacing = replacing(&mut workspaces);
        let surveyed = workspaces
            .first
            .document(tab())
            .survey(&save("first-again"), Scope::Page);
        let Ok(Replacement::Retry(retry)) =
            workspaces.first.replace(replacing, surveyed, LISTING_LIMIT)
        else {
            panic!("the first workspace found no replacement");
        };
        workspaces.second.retry_stale(retry);
        assert_eq!(kept("second"), active(&workspaces.second));
    }

    #[test]
    fn a_listing_from_another_workspace_never_expires_a_ref_here() {
        let mut workspaces = workspaces();
        let replacing = replacing(&mut workspaces);
        let surveyed = workspaces
            .first
            .document(tab())
            .survey(&page(&[("link", "Next", "next")]), Scope::Page);
        let document = workspaces.second.document(tab());
        let Ok(Replacement::Listing(listing)) =
            workspaces.first.replace(replacing, surveyed, LISTING_LIMIT)
        else {
            panic!("the first workspace listed no controls");
        };
        assert_eq!(
            RefRefusal::Detached,
            workspaces
                .second
                .replacement_listed(listing, &TabHeldRefs::none(document))
        );
        assert_eq!(kept("second"), active(&workspaces.second));
    }

    #[test]
    fn a_survey_from_another_workspace_never_lists_controls_here() {
        let mut workspaces = workspaces();
        let replacing = replacing(&mut workspaces);
        let surveyed = workspaces
            .second
            .document(tab())
            .survey(&page(&[("link", "Next", "next")]), Scope::Page);
        assert_eq!(
            Err(RefRefusal::Detached),
            workspaces.first.replace(replacing, surveyed, LISTING_LIMIT)
        );
        assert_eq!(kept("second"), active(&workspaces.second));
    }

    fn invalidated() -> (WorkspaceRefs, Document, TabHeldRefs) {
        let mut refs = WorkspaceRefs::default();
        observed(&mut refs, &save("first"));
        let before = refs.document(tab());
        let held = held_first(&refs, &before, "found");
        refs.invalidate_tab(tab());
        let after = refs.document(tab());
        (refs, after, held)
    }

    #[test]
    fn a_held_answer_from_before_invalidation_never_revives_a_ref_in_a_snapshot() {
        let (mut refs, document, held) = invalidated();
        assert_eq!(
            Some(ObservationError::StateChanged),
            refs.snapshot(&document, &save("found"), &held, request())
                .err()
        );
        assert_eq!(0, refs.active(tab()).count());
    }

    #[test]
    fn a_held_answer_from_before_invalidation_never_revives_a_ref_in_a_find() {
        let (mut refs, document, held) = invalidated();
        assert_eq!(
            Some(ObservationError::StateChanged),
            refs.find(&document, &found(), &held, &find_request()).err()
        );
        assert_eq!(0, refs.active(tab()).count());
    }

    #[test]
    fn a_held_answer_from_another_tab_never_supplies_a_ref() {
        let mut refs = WorkspaceRefs::default();
        observed(&mut refs, &save("first"));
        let here = refs.document(tab());
        let held = held_first(&refs, &here, "found");
        let elsewhere = refs.document(other_tab());
        refused_held(&mut refs, &elsewhere, &held);
        assert_eq!(kept("first"), active(&refs));
        assert_eq!(0, refs.active(other_tab()).count());
    }

    #[test]
    fn a_held_answer_from_another_workspace_never_supplies_a_ref() {
        let Workspaces {
            mut first,
            mut second,
            ..
        } = workspaces();
        let there = first.document(tab());
        let held = held_first(&first, &there, "found");
        let document = second.document(tab());
        refused_held(&mut second, &document, &held);
        assert_eq!(kept("second"), active(&second));
    }
}
