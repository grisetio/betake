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

    pub(crate) fn page(&self) -> &PageSurvey {
        &self.survey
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

    pub fn held_query(&self, tab: TabId, found: &[ElementTarget]) -> Option<HeldQuery> {
        self.tabs.get(&tab)?.held_query(found)
    }

    pub fn snapshot(
        &mut self,
        document: &Document,
        page: &ObservedPage,
        held: &HeldRefs,
        request: SnapshotRequest,
    ) -> Result<Unpublished<Snapshot>, ObservationError> {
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
        held: &HeldRefs,
        request: &FindRequest,
    ) -> UnpublishedFind {
        UnpublishedFind {
            tab: document.tab,
            pending: prepare_find(document.token, matches, held, &mut self.numbers, request),
        }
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

    pub fn attach(
        &mut self,
        survey: &TabSurvey,
        elements: &[DescribedElement],
        known: &HeldRefs,
        supersede: bool,
    ) -> Result<Vec<Option<Ref>>, ObservationError> {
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
