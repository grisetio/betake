use std::collections::BTreeMap;
use std::time::Duration;

use super::standin::{NetworkRequest, TabId};

pub const SETTLE_REQUEST_HOLD: Duration = Duration::from_millis(1500);

#[derive(Debug, Default)]
pub struct RequestsInFlight {
    started: BTreeMap<TabId, BTreeMap<NetworkRequest, Duration>>,
}

impl RequestsInFlight {
    pub fn started(&mut self, tab: &TabId, request: NetworkRequest, now: Duration) -> bool {
        let requests = self.started.entry(tab.clone()).or_default();
        if requests.contains_key(&request) {
            return false;
        }
        requests.insert(request, now);
        true
    }

    pub fn ended(&mut self, tab: &TabId, request: &NetworkRequest) -> bool {
        self.started
            .get_mut(tab)
            .is_some_and(|requests| requests.remove(request).is_some())
    }

    pub fn holding(&self, tab: &TabId, now: Duration) -> usize {
        self.started_within(tab, now, SETTLE_REQUEST_HOLD)
    }

    pub fn requests(&self, tab: &TabId) -> impl Iterator<Item = &NetworkRequest> {
        self.started.get(tab).into_iter().flat_map(BTreeMap::keys)
    }

    pub fn started_within(&self, tab: &TabId, now: Duration, within: Duration) -> usize {
        self.started.get(tab).map_or(0, |requests| {
            requests
                .values()
                .filter(|started| started.saturating_add(within) > now)
                .count()
        })
    }

    pub fn forget(&mut self, tab: &TabId) {
        self.started.remove(tab);
    }

    pub fn reset(&mut self) {
        self.started.clear();
    }
}
