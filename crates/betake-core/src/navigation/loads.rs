use std::collections::{BTreeMap, BTreeSet, VecDeque};

use betake_classifier::{
    ChallengeOutcome, Classification, PageClass, PageClassifier, RuleName, Vendor,
};

use crate::ids::TabId;

pub const MAX_PENDING_LOADS_PER_TAB: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageLoad {
    pub url: String,
    pub status: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChallengeResolution {
    pub url: String,
    pub classification: Classification,
    pub outcome: ChallengeOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageLoadRow {
    pub site: String,
    pub page_class: PageClass,
    pub vendor: Option<Vendor>,
    pub rule: Option<RuleName>,
    pub http_status: Option<u16>,
    pub flags: Vec<RuleName>,
    pub challenge_outcome: Option<ChallengeOutcome>,
}

#[derive(Debug, Clone)]
pub(super) struct HeldLoad {
    serial: u64,
    pub(super) load: PageLoad,
    pub(super) resolution: Option<ChallengeResolution>,
}

#[derive(Debug, Clone)]
pub(super) struct PendingLoad {
    pub(super) tab: TabId,
    pub(super) held: HeldLoad,
    pub(super) current: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct KeyUnreadable;

#[derive(Debug, Clone)]
struct Queues<T>(Vec<(TabId, VecDeque<T>)>);

impl<T> Default for Queues<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Queues<T> {
    fn tabs(&self) -> impl Iterator<Item = TabId> + '_ {
        self.0.iter().map(|(tab, _)| *tab)
    }

    fn of(&mut self, tab: TabId) -> Option<&mut VecDeque<T>> {
        self.0
            .iter_mut()
            .find(|(owner, _)| *owner == tab)
            .map(|(_, queue)| queue)
    }

    fn extend(&mut self, tab: TabId, items: impl IntoIterator<Item = T>) {
        let index = match self.0.iter().position(|(owner, _)| *owner == tab) {
            Some(index) => index,
            None => {
                self.0.push((tab, VecDeque::new()));
                self.0.len() - 1
            }
        };
        if let Some((_, queue)) = self.0.get_mut(index) {
            for item in items {
                if queue.len() == MAX_PENDING_LOADS_PER_TAB {
                    queue.pop_front();
                }
                queue.push_back(item);
            }
        }
    }

    fn take(&mut self, tab: TabId) -> VecDeque<T> {
        match self.0.iter().position(|(owner, _)| *owner == tab) {
            Some(index) => self.0.remove(index).1,
            None => VecDeque::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PageLoadLog {
    arrived: Queues<PageLoad>,
    latest: BTreeMap<TabId, PageLoad>,
    held: Queues<HeldLoad>,
    resolutions: Queues<(u64, ChallengeResolution)>,
    landings: BTreeMap<TabId, u64>,
    sites: BTreeMap<TabId, String>,
    serials: u64,
}

impl PageLoadLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn arrived(&mut self, tab: TabId, load: PageLoad) {
        self.latest.insert(tab, load.clone());
        self.arrived.extend(tab, [load]);
    }

    pub(super) fn latest(&self, tab: TabId) -> Option<&PageLoad> {
        self.latest.get(&tab)
    }

    pub fn tab_closed(&mut self, tab: TabId) {
        self.arrived.take(tab);
        self.latest.remove(&tab);
    }

    pub fn browser_restarted(&mut self) {
        self.arrived.0.clear();
        self.latest.clear();
    }

    pub fn landed(&mut self, tab: TabId) -> Option<PageLoad> {
        self.landings.remove(&tab);
        let arrived = self.arrived.take(tab);
        let landing = self.hold(tab, arrived)?;
        self.landings.insert(tab, landing.serial);
        Some(landing.load)
    }

    pub fn resolved(&mut self, tab: TabId, resolution: ChallengeResolution) {
        let Some(serial) = self.landings.remove(&tab) else {
            self.serials += 1;
            self.resolutions.extend(tab, [(self.serials, resolution)]);
            return;
        };
        let cleared = resolution.outcome.is_cleared();
        if let Some(landing) = self
            .held
            .of(tab)
            .and_then(|queue| queue.iter_mut().find(|held| held.serial == serial))
        {
            landing.resolution = Some(resolution);
        }
        if cleared {
            let last = self.arrived.take(tab).pop_back();
            self.hold(tab, last);
        }
    }

    pub fn recorded_site(&self, tab: TabId) -> Option<&str> {
        self.sites.get(&tab).map(String::as_str)
    }

    pub fn forget_site(&mut self, tab: TabId) {
        self.sites.remove(&tab);
    }

    pub fn forget_sites(&mut self) {
        self.sites.clear();
    }

    fn hold(&mut self, tab: TabId, loads: impl IntoIterator<Item = PageLoad>) -> Option<HeldLoad> {
        let held: Vec<HeldLoad> = loads
            .into_iter()
            .map(|load| {
                self.serials += 1;
                HeldLoad {
                    serial: self.serials,
                    load,
                    resolution: None,
                }
            })
            .collect();
        let last = held.last().cloned()?;
        self.held.extend(tab, held);
        Some(last)
    }

    pub(super) fn take_pending(&mut self, owned: &BTreeSet<TabId>) -> VecDeque<PendingLoad> {
        let mut tabs: Vec<TabId> = Vec::new();
        for tab in self.held.tabs().chain(self.arrived.tabs()) {
            if owned.contains(&tab) && !tabs.contains(&tab) {
                tabs.push(tab);
            }
        }
        let mut pending = VecDeque::new();
        for tab in tabs {
            self.landings.remove(&tab);
            let mut held = self.held.take(tab);
            for load in self.arrived.take(tab) {
                self.serials += 1;
                held.push_back(HeldLoad {
                    serial: self.serials,
                    load,
                    resolution: None,
                });
            }
            let last = held.len().saturating_sub(1);
            pending.extend(
                held.into_iter()
                    .enumerate()
                    .map(|(index, held)| PendingLoad {
                        tab,
                        held,
                        current: index == last,
                    }),
            );
        }
        pending
    }

    pub(super) fn claim(
        &mut self,
        tab: TabId,
        url: &str,
        classifier: &PageClassifier,
    ) -> Result<Option<ChallengeResolution>, KeyUnreadable> {
        let Some(queue) = self.resolutions.of(tab) else {
            return Ok(None);
        };
        for index in 0..queue.len() {
            let Some((_, resolution)) = queue.get(index) else {
                break;
            };
            let resolved = classifier
                .document_key(&resolution.url)
                .ok_or(KeyUnreadable)?;
            let loaded = classifier.document_key(url).ok_or(KeyUnreadable)?;
            if resolved == loaded {
                return Ok(queue.remove(index).map(|(_, resolution)| resolution));
            }
        }
        Ok(None)
    }

    pub(super) const fn resolution_mark(&self) -> u64 {
        self.serials
    }

    pub(super) fn take_resolution_since(
        &mut self,
        tab: TabId,
        mark: u64,
    ) -> Option<ChallengeResolution> {
        let queue = self.resolutions.of(tab)?;
        let (serial, _) = queue.back()?;
        if *serial <= mark {
            return None;
        }
        queue.pop_back().map(|(_, resolution)| resolution)
    }

    pub(super) fn take_unclaimed(&mut self, owned: &BTreeSet<TabId>) -> Vec<ChallengeResolution> {
        let tabs: Vec<TabId> = self
            .resolutions
            .0
            .iter()
            .filter(|(tab, queue)| !queue.is_empty() && owned.contains(tab))
            .map(|(tab, _)| *tab)
            .collect();
        tabs.into_iter()
            .flat_map(|tab| self.resolutions.take(tab))
            .map(|(_, resolution)| resolution)
            .collect()
    }

    pub(super) fn note_site(&mut self, tab: TabId, site: String) {
        self.sites.insert(tab, site);
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use super::{PageLoad, PageLoadLog};
    use crate::ids::TabId;

    fn tab(number: u64) -> TabId {
        TabId::numbered(NonZeroU64::new(number).unwrap_or(NonZeroU64::MIN))
    }

    fn load(url: &str) -> PageLoad {
        PageLoad {
            url: url.to_owned(),
            status: Some(200),
        }
    }

    #[test]
    fn a_closed_tab_drops_its_arrived_loads_and_keeps_the_others() {
        let mut log = PageLoadLog::new();
        log.arrived(tab(1), load("https://one.example/"));
        log.arrived(tab(2), load("https://two.example/"));
        log.tab_closed(tab(1));
        assert_eq!(log.latest(tab(1)), None);
        assert_eq!(log.latest(tab(2)), Some(&load("https://two.example/")));
        assert_eq!(log.landed(tab(1)), None);
        assert_eq!(log.landed(tab(2)), Some(load("https://two.example/")));
    }

    #[test]
    fn a_restarted_browser_drops_every_arrived_load() {
        let mut log = PageLoadLog::new();
        log.arrived(tab(1), load("https://one.example/"));
        log.arrived(tab(2), load("https://two.example/"));
        log.browser_restarted();
        assert_eq!(log.latest(tab(1)), None);
        assert_eq!(log.latest(tab(2)), None);
        assert_eq!(log.landed(tab(1)), None);
        assert_eq!(log.landed(tab(2)), None);
    }
}
