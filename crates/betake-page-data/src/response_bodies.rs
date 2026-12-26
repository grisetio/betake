use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;
use std::time::Duration;

use betake_adapter_protocol::types::SkippedData;
use betake_protocol::Integer;

use crate::driver::JsonResponse;
use crate::page_data::{
    DATA_BODY_MAX_BYTES, DATA_FRESH_DOCUMENT_MS, DATA_MAX_READING, DATA_TAB_MAX_BYTES,
    DATA_TAB_MAX_ENTRIES,
};
use crate::redaction::{is_json_type, redacted_json, safe_url};
use crate::skipped::{SkipReason, SkippedLog, SocketLog};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BodyLimits {
    pub max_body_bytes: usize,
    pub max_bytes: usize,
    pub max_entries: usize,
    pub max_reading: usize,
    pub fresh_document: Duration,
}

impl Default for BodyLimits {
    fn default() -> Self {
        Self {
            max_body_bytes: DATA_BODY_MAX_BYTES,
            max_bytes: DATA_TAB_MAX_BYTES,
            max_entries: DATA_TAB_MAX_ENTRIES,
            max_reading: DATA_MAX_READING,
            fresh_document: Duration::from_millis(DATA_FRESH_DOCUMENT_MS),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Responded<'a> {
    pub url: &'a str,
    pub declared: Option<&'a str>,
    pub length: Option<&'a Integer>,
    pub navigation: bool,
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "read the body and pass it to ResponseBodies::finish"]
pub struct BodyRead<P> {
    page: P,
    sequence: u64,
    url: String,
    declared_size: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyEnd<'a> {
    Read(&'a [u8]),
    TooLarge,
    Evicted,
    Lost,
}

#[derive(Debug)]
pub struct ResponseBodies<P, R> {
    limits: BodyLimits,
    next_sequence: u64,
    kept: HashMap<P, BTreeMap<u64, JsonResponse>>,
    kept_bytes: HashMap<P, usize>,
    floors: HashMap<P, u64>,
    navigations: HashMap<P, u64>,
    reading: HashMap<P, BTreeSet<u64>>,
    requested: HashMap<P, HashMap<R, u64>>,
    committed: HashMap<P, Duration>,
    skipped: HashMap<P, SkippedLog>,
    sockets: HashMap<P, SocketLog<R>>,
}

impl<P: Clone + Eq + Hash, R: Clone + Eq + Hash> ResponseBodies<P, R> {
    pub fn new(limits: BodyLimits) -> Self {
        Self {
            limits,
            next_sequence: 1,
            kept: HashMap::new(),
            kept_bytes: HashMap::new(),
            floors: HashMap::new(),
            navigations: HashMap::new(),
            reading: HashMap::new(),
            requested: HashMap::new(),
            committed: HashMap::new(),
            skipped: HashMap::new(),
            sockets: HashMap::new(),
        }
    }

    fn allocate(&mut self) -> u64 {
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        sequence
    }

    pub fn started(&mut self, page: P, request: R) {
        let sequence = self.allocate();
        self.requested
            .entry(page)
            .or_default()
            .insert(request, sequence);
    }

    pub fn request_ended(&mut self, page: &P, request: &R) {
        if let Some(requested) = self.requested.get_mut(page) {
            requested.remove(request);
        }
    }

    pub fn loading(&self, page: &P) -> usize {
        self.requested.get(page).map_or(0, HashMap::len)
            + self.reading.get(page).map_or(0, BTreeSet::len)
    }

    pub fn responded(
        &mut self,
        page: &P,
        request: &R,
        response: Responded<'_>,
    ) -> Option<BodyRead<P>> {
        let sequence = self.allocate();
        self.request_ended(page, request);
        if response.navigation {
            self.navigations.insert(page.clone(), sequence);
            self.log(page).navigating(sequence);
        }
        if !is_json_type(response.declared) {
            return None;
        }
        let declared_size = response
            .length
            .and_then(|length| length.as_str().parse::<u64>().ok());
        let too_large = response
            .length
            .is_some_and(|length| exceeds(length, self.limits.max_body_bytes));
        let reading = self.reading.entry(page.clone()).or_default();
        let refusal = if too_large {
            Some(SkipReason::TooLarge)
        } else {
            (reading.len() >= self.limits.max_reading).then_some(SkipReason::Busy)
        };
        if let Some(reason) = refusal {
            if !response.navigation {
                self.log(page)
                    .refused(sequence, reason, response.url, declared_size);
            }
            return None;
        }
        reading.insert(sequence);
        Some(BodyRead {
            page: page.clone(),
            sequence,
            url: response.url.to_owned(),
            declared_size,
        })
    }

    pub fn navigated(&mut self, page: &P, now: Duration) {
        let Some(sequence) = self.navigations.remove(page) else {
            return;
        };
        self.log(page).navigated();
        if let Some(sockets) = self.sockets.get_mut(page) {
            sockets.navigated(sequence);
        }
        self.floors.insert(page.clone(), sequence);
        self.committed.insert(page.clone(), now);
        let stale: Vec<u64> = self
            .kept
            .get(page)
            .map(|kept| kept.range(..sequence).map(|(&number, _)| number).collect())
            .unwrap_or_default();
        for number in stale {
            self.drop_kept(page, number);
        }
        if let Some(requested) = self.requested.get_mut(page) {
            requested.retain(|_, started| *started >= sequence);
        }
    }

    pub fn settled(&self, page: &P, now: Duration) -> bool {
        self.loading(page) == 0
            && self.committed.get(page).is_none_or(|committed| {
                now.checked_sub(*committed)
                    .is_some_and(|elapsed| elapsed >= self.limits.fresh_document)
            })
    }

    pub fn captured(&self, page: &P) -> Vec<&JsonResponse> {
        self.kept
            .get(page)
            .map(|kept| kept.values().collect())
            .unwrap_or_default()
    }

    pub fn socket_opened(&mut self, page: P, socket: R, url: &str) {
        let sequence = self.allocate();
        self.sockets
            .entry(page)
            .or_default()
            .opened(socket, sequence, url);
    }

    pub fn socket_received(&mut self, page: &P, socket: &R, size: usize) {
        if let Some(sockets) = self.sockets.get_mut(page) {
            sockets.received(socket, size);
        }
    }

    pub fn skipped(&self, page: &P) -> SkippedData {
        let mut skipped = self
            .skipped
            .get(page)
            .map(SkippedLog::report)
            .unwrap_or_default();
        if let Some(sockets) = self.sockets.get(page) {
            skipped.sockets = sockets.report();
        }
        skipped
    }

    fn log(&mut self, page: &P) -> &mut SkippedLog {
        self.skipped.entry(page.clone()).or_default()
    }

    pub fn kept_bytes(&self, page: &P) -> usize {
        self.kept_bytes.get(page).copied().unwrap_or(0)
    }

    pub fn forget(&mut self, page: &P) {
        self.reading.remove(page);
        self.requested.remove(page);
        self.committed.remove(page);
        self.kept.remove(page);
        self.kept_bytes.remove(page);
        self.floors.remove(page);
        self.navigations.remove(page);
        self.skipped.remove(page);
        self.sockets.remove(page);
    }

    pub fn reset(&mut self) {
        self.reading.clear();
        self.requested.clear();
        self.committed.clear();
        self.kept.clear();
        self.kept_bytes.clear();
        self.floors.clear();
        self.navigations.clear();
        self.skipped.clear();
        self.sockets.clear();
    }

    pub fn finish(&mut self, read: BodyRead<P>, end: BodyEnd<'_>) {
        let BodyRead {
            page,
            sequence,
            url,
            declared_size,
        } = read;
        let was_reading = self
            .reading
            .get_mut(&page)
            .is_some_and(|reading| reading.remove(&sequence));
        if !was_reading {
            return;
        }
        let body = match end {
            BodyEnd::Read(body) if body.len() <= self.limits.max_body_bytes => body,
            BodyEnd::Read(body) => {
                let size = Some(body.len() as u64);
                self.log(&page)
                    .refused(sequence, SkipReason::TooLarge, &url, size);
                return;
            }
            BodyEnd::TooLarge => {
                self.log(&page)
                    .refused(sequence, SkipReason::TooLarge, &url, None);
                return;
            }
            BodyEnd::Evicted => {
                self.log(&page).evicted(sequence, &url, declared_size);
                return;
            }
            BodyEnd::Lost => return,
        };
        let Ok(content) = redacted_json(body) else {
            return;
        };
        if sequence < self.floors.get(&page).copied().unwrap_or(0) {
            return;
        }
        self.keep(
            page,
            JsonResponse {
                sequence,
                url: safe_url(&url),
                size: body.len() as u64,
                content,
            },
        );
    }

    fn keep(&mut self, page: P, captured: JsonResponse) {
        if captured.content.len() > self.limits.max_bytes {
            self.log(&page)
                .evicted(captured.sequence, &captured.url, Some(captured.size));
            return;
        }
        let added = captured.content.len();
        self.kept
            .entry(page.clone())
            .or_default()
            .insert(captured.sequence, captured);
        *self.kept_bytes.entry(page.clone()).or_default() += added;
        loop {
            let entries = self.kept.get(&page).map_or(0, BTreeMap::len);
            if entries <= self.limits.max_entries && self.kept_bytes(&page) <= self.limits.max_bytes
            {
                break;
            }
            let Some(oldest) = self
                .kept
                .get(&page)
                .and_then(|kept| kept.keys().next().copied())
            else {
                break;
            };
            let Some(evicted) = self.drop_kept(&page, oldest) else {
                break;
            };
            self.log(&page)
                .evicted(evicted.sequence, &evicted.url, Some(evicted.size));
        }
    }

    fn drop_kept(&mut self, page: &P, sequence: u64) -> Option<JsonResponse> {
        let dropped = self
            .kept
            .get_mut(page)
            .and_then(|kept| kept.remove(&sequence))?;
        if let Some(bytes) = self.kept_bytes.get_mut(page) {
            *bytes -= dropped.content.len();
        }
        Some(dropped)
    }
}

fn exceeds(length: &Integer, limit: usize) -> bool {
    let digits = length.as_str();
    if digits.starts_with('-') {
        return false;
    }
    digits
        .parse::<usize>()
        .map_or(true, |length| length > limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicted_finish_keeps_declared_length_when_known() {
        let mut bodies: ResponseBodies<&str, &str> = ResponseBodies::new(BodyLimits::default());
        let known = Integer::from(4096_u64);
        let first = bodies
            .responded(
                &"p",
                &"r1",
                Responded {
                    url: "https://a.test/known",
                    declared: Some("application/json"),
                    length: Some(&known),
                    navigation: false,
                },
            )
            .expect("accepted response");
        let second = bodies
            .responded(
                &"p",
                &"r2",
                Responded {
                    url: "https://a.test/unknown",
                    declared: Some("application/json"),
                    length: None,
                    navigation: false,
                },
            )
            .expect("accepted response");

        bodies.finish(first, BodyEnd::Evicted);
        bodies.finish(second, BodyEnd::Evicted);

        let skipped = bodies.skipped(&"p").evicted;
        assert_eq!(skipped.count, 2);
        assert_eq!(skipped.latest[0].url, "https://a.test/known");
        assert_eq!(skipped.latest[0].size, Some(4096));
        assert_eq!(skipped.latest[1].url, "https://a.test/unknown");
        assert_eq!(skipped.latest[1].size, None);
    }
}
