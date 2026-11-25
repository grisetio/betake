#[cfg(test)]
mod ownership {
    use std::num::NonZeroUsize;

    use betake_core::TabId;
    use betake_core::refs::{
        RefRefusal, Replacement, Replacing, ScopedRef, StaleReplay, WorkspaceRefs,
    };
    use betake_observation::{
        DEFAULT_CONTENT_BYTES, ElementTarget, Extent, HeldRefs, Mode, ObservedPage, PageSnapshot,
        Ref, Scope, SnapshotDocument, SnapshotEntry, SnapshotNode, SnapshotRequest,
    };

    const LISTING_LIMIT: usize = 10;

    fn tab() -> TabId {
        TabId::parse("tab-1").unwrap()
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

    fn observed(refs: &mut WorkspaceRefs, page: &ObservedPage) -> Ref {
        let document = refs.document(tab());
        let request = SnapshotRequest {
            mode: Mode::All,
            scope: Scope::Page,
            extent: Extent::Bounded(NonZeroUsize::new(DEFAULT_CONTENT_BYTES).unwrap()),
        };
        let unpublished = refs
            .snapshot(&document, page, &HeldRefs::default(), request)
            .unwrap();
        let published = refs.publish(unpublished).unwrap();
        published.refs()[0].0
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
        let Ok(Replacement::Listing(listing)) =
            workspaces.first.replace(replacing, surveyed, LISTING_LIMIT)
        else {
            panic!("the first workspace listed no controls");
        };
        assert_eq!(
            RefRefusal::Detached,
            workspaces
                .second
                .replacement_listed(listing, &HeldRefs::default())
        );
        assert_eq!(kept("second"), active(&workspaces.second));
    }
}
