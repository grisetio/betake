use std::collections::{BTreeMap, HashMap};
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

#[derive(Debug, Clone, Copy)]
struct Requested {
    sequence: u64,
    at: Duration,
}

#[derive(Debug)]
pub struct ResponseBodies<P, R> {
    limits: BodyLimits,
    next_sequence: u64,
    kept: HashMap<P, BTreeMap<u64, JsonResponse>>,
    kept_bytes: HashMap<P, usize>,
    floors: HashMap<P, u64>,
    navigations: HashMap<P, u64>,
    reading: HashMap<P, BTreeMap<u64, Duration>>,
    requested: HashMap<P, HashMap<R, Requested>>,
    changed: HashMap<P, Duration>,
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
            changed: HashMap::new(),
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

    pub fn started(&mut self, page: P, request: R, now: Duration) {
        let sequence = self.allocate();
        self.changed.insert(page.clone(), now);
        self.requested
            .entry(page)
            .or_default()
            .insert(request, Requested { sequence, at: now });
    }

    pub fn request_ended(&mut self, page: &P, request: &R, now: Duration) {
        self.take_requested(page, request, now);
    }

    fn take_requested(&mut self, page: &P, request: &R, now: Duration) -> Option<Requested> {
        let requested = self.requested.get_mut(page)?.remove(request)?;
        self.changed.insert(page.clone(), now);
        Some(requested)
    }

    fn started_at(&self, page: &P) -> impl Iterator<Item = Duration> {
        let requested = self
            .requested
            .get(page)
            .into_iter()
            .flat_map(HashMap::values);
        let reading = self
            .reading
            .get(page)
            .into_iter()
            .flat_map(BTreeMap::values);
        requested
            .map(|requested| requested.at)
            .chain(reading.copied())
    }

    pub fn loading(&self, page: &P) -> usize {
        self.started_at(page).count()
    }

    pub fn responded(
        &mut self,
        page: &P,
        request: &R,
        response: Responded<'_>,
        now: Duration,
    ) -> Option<BodyRead<P>> {
        let sequence = self.allocate();
        let requested = self.take_requested(page, request, now);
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
        reading.insert(sequence, requested.map_or(now, |requested| requested.at));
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
            requested.retain(|_, requested| requested.sequence >= sequence);
        }
    }

    pub fn settled(&self, page: &P, now: Duration, quiet: Duration, hold: Duration) -> bool {
        let passed = |since: Duration, span: Duration| now >= since.saturating_add(span);
        let since = |times: &HashMap<P, Duration>, span: Duration| {
            times.get(page).is_none_or(|at| passed(*at, span))
        };
        self.started_at(page).all(|at| passed(at, hold))
            && since(&self.changed, quiet)
            && since(&self.committed, self.limits.fresh_document)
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
        self.changed.remove(page);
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
        self.changed.clear();
        self.committed.clear();
        self.kept.clear();
        self.kept_bytes.clear();
        self.floors.clear();
        self.navigations.clear();
        self.skipped.clear();
        self.sockets.clear();
    }

    pub fn finish(&mut self, read: BodyRead<P>, end: BodyEnd<'_>, now: Duration) {
        let BodyRead {
            page,
            sequence,
            url,
            declared_size,
        } = read;
        let was_reading = self
            .reading
            .get_mut(&page)
            .is_some_and(|reading| reading.remove(&sequence).is_some());
        if !was_reading {
            return;
        }
        self.changed.insert(page.clone(), now);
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

    const QUIET: Duration = Duration::from_millis(150);
    const HOLD: Duration = Duration::from_secs(10);

    fn at(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn bodies() -> ResponseBodies<(), u32> {
        ResponseBodies::new(BodyLimits {
            fresh_document: Duration::ZERO,
            ..BodyLimits::default()
        })
    }

    const ANSWER: Responded<'static> = Responded {
        url: "https://a.test/api",
        declared: Some("application/json"),
        length: None,
        navigation: false,
    };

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
                Duration::ZERO,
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
                Duration::ZERO,
            )
            .expect("accepted response");

        bodies.finish(first, BodyEnd::Evicted, Duration::ZERO);
        bodies.finish(second, BodyEnd::Evicted, Duration::ZERO);

        let skipped = bodies.skipped(&"p").evicted;
        assert_eq!(skipped.count, 2);
        assert_eq!(skipped.latest[0].url, "https://a.test/known");
        assert_eq!(skipped.latest[0].size, Some(4096));
        assert_eq!(skipped.latest[1].url, "https://a.test/unknown");
        assert_eq!(skipped.latest[1].size, None);
    }

    #[test]
    fn a_body_being_read_holds_until_it_is_kept_and_the_tab_is_quiet() {
        let mut bodies = bodies();
        bodies.started((), 1, at(0));
        let read = bodies.responded(&(), &1, ANSWER, at(3_000)).unwrap();
        assert!(!bodies.settled(&(), at(4_000), QUIET, HOLD));
        bodies.finish(read, BodyEnd::Read(b"{}"), at(4_000));
        assert!(!bodies.settled(&(), at(4_149), QUIET, HOLD));
        assert!(bodies.settled(&(), at(4_150), QUIET, HOLD));
        assert_eq!(bodies.captured(&()).len(), 1);
    }

    #[test]
    fn a_request_older_than_the_hold_is_counted_but_not_waited_for() {
        let mut bodies = bodies();
        bodies.started((), 1, at(0));
        bodies.started((), 2, at(5_000));
        assert!(!bodies.settled(&(), at(9_999), QUIET, HOLD));
        bodies.request_ended(&(), &2, at(9_000));
        assert!(!bodies.settled(&(), at(9_999), QUIET, HOLD));
        assert!(bodies.settled(&(), at(10_000), QUIET, HOLD));
        assert_eq!(bodies.loading(&()), 1);
    }

    #[test]
    fn a_slow_body_keeps_the_age_of_its_request() {
        let mut bodies = bodies();
        bodies.started((), 1, at(0));
        assert!(bodies.responded(&(), &1, ANSWER, at(9_000)).is_some());
        assert!(!bodies.settled(&(), at(9_999), QUIET, HOLD));
        assert!(bodies.settled(&(), at(10_000), QUIET, HOLD));
    }
}
