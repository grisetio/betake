use std::collections::BTreeMap;
use std::time::Duration;

use betake_adapter_protocol::types::SkippedData;
pub use betake_page_data::page_data::{
    DATA_BODY_MAX_BYTES, DATA_MAX_READING, DATA_TAB_MAX_BYTES, DATA_TAB_MAX_ENTRIES,
};
use betake_page_data::skipped::{SkipReason, SkippedLog};

use super::requests::RequestsInFlight;
use super::standin::{Arrived, Event, JsonResponse, NetworkRequest, Response, TabId};

pub const DATA_FRESH_DOCUMENT: Duration = Duration::from_secs(1);
pub const DATA_LOADING_POLL: Duration = Duration::from_millis(50);

const JSON_MEDIA_TYPES: [&str; 3] = ["application/json", "text/json", "application/x-json"];
const JSON_TYPE_FAMILY: (&str, &str) = ("application/", "+json");
const PADDING: u8 = b'=';
const MAX_PADDING: usize = 2;
const QUANTUM: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResponseLimits {
    pub max_body_bytes: usize,
    pub max_bytes: usize,
    pub max_entries: usize,
    pub max_reading: usize,
    pub fresh_document: Duration,
}

impl Default for ResponseLimits {
    fn default() -> Self {
        Self {
            max_body_bytes: DATA_BODY_MAX_BYTES,
            max_bytes: DATA_TAB_MAX_BYTES,
            max_entries: DATA_TAB_MAX_ENTRIES,
            max_reading: DATA_MAX_READING,
            fresh_document: DATA_FRESH_DOCUMENT,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct BodyRead {
    tab: TabId,
    sequence: u64,
    url: String,
    encoded: String,
    max_bytes: usize,
}

impl BodyRead {
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn decoded(&self) -> Option<Vec<u8>> {
        decoded_body(&self.encoded, self.max_bytes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redacted {
    pub url: String,
    pub size: usize,
    pub content: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Patience {
    pub quiet: Duration,
    pub hold: Duration,
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    tab: TabId,
    quiet: Duration,
    hold: Duration,
    deadline: Duration,
    fresh_until: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureWait {
    Ready,
    Pause(Duration),
}

#[derive(Debug, Clone, Copy)]
struct Requested {
    sequence: u64,
    at: Duration,
}

#[derive(Debug)]
struct Reading {
    url: String,
    at: Duration,
}

#[derive(Debug)]
struct Arrival {
    sequence: u64,
    expected: bool,
}

#[derive(Debug, Default)]
struct TabResponses {
    requested: BTreeMap<NetworkRequest, Requested>,
    reading: BTreeMap<u64, Reading>,
    arriving: BTreeMap<NetworkRequest, Arrival>,
    kept: BTreeMap<u64, JsonResponse>,
    kept_bytes: usize,
    skipped: SkippedLog,
    floor: u64,
    navigation: Option<u64>,
    committed: Option<Duration>,
    changed: Option<Duration>,
}

impl TabResponses {
    fn loading(&self) -> impl Iterator<Item = Duration> {
        let requested = self.requested.values().map(|requested| requested.at);
        requested.chain(self.reading.values().map(|reading| reading.at))
    }

    fn is_quiet(&self, capture: &Capture, now: Duration) -> bool {
        let passed = |since: Duration, span: Duration| now >= since.saturating_add(span);
        self.loading().all(|at| passed(at, capture.hold))
            && self
                .changed
                .is_none_or(|changed| passed(changed, capture.quiet))
    }
}

#[derive(Debug, Default)]
pub struct ResponseTap {
    limits: ResponseLimits,
    sequences: u64,
    tabs: BTreeMap<TabId, TabResponses>,
    in_flight: RequestsInFlight,
    page_in_flight: RequestsInFlight,
}

impl ResponseTap {
    pub fn new(limits: ResponseLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    pub fn page_requested(
        &mut self,
        tab: &TabId,
        request: NetworkRequest,
        now: Duration,
    ) -> Option<Event> {
        self.page_in_flight
            .started(tab, request.clone(), now)
            .then(|| started(tab, request))
    }

    pub fn page_request_ended(&mut self, tab: &TabId, request: NetworkRequest) -> Option<Event> {
        self.page_in_flight
            .ended(tab, &request)
            .then(|| ended(tab, request))
    }

    pub fn requested(
        &mut self,
        tab: &TabId,
        request: NetworkRequest,
        now: Duration,
    ) -> Option<Event> {
        let sequence = self.allocate();
        let state = self.tabs.entry(tab.clone()).or_default();
        state
            .requested
            .insert(request.clone(), Requested { sequence, at: now });
        state.changed = Some(now);
        self.in_flight
            .started(tab, request.clone(), now)
            .then(|| started(tab, request))
    }

    pub fn ended(&mut self, tab: &TabId, request: NetworkRequest, now: Duration) -> Option<Event> {
        if let Some(state) = self.tabs.get_mut(tab)
            && state.requested.remove(&request).is_some()
        {
            state.changed = Some(now);
        }
        self.in_flight
            .ended(tab, &request)
            .then(|| ended(tab, request))
    }

    pub fn responded(
        &mut self,
        tab: &TabId,
        request: NetworkRequest,
        response: Response,
        now: Duration,
    ) {
        let sequence = self.allocate();
        let too_long = response
            .length
            .and_then(|length| usize::try_from(length).ok())
            .is_some_and(|length| length > self.limits.max_body_bytes);
        let json = is_json_type(response.declared.as_deref());
        let state = self.tabs.entry(tab.clone()).or_default();
        let requested = state.requested.remove(&request);
        if requested.is_some() {
            state.changed = Some(now);
        }
        if response.navigation {
            state.navigation = Some(sequence);
            state.skipped.navigating(sequence);
        }
        let full = state.reading.len() >= self.limits.max_reading;
        let refusal = if too_long {
            Some(SkipReason::TooLarge)
        } else {
            response
                .skipped
                .or((response.body && full).then_some(SkipReason::Busy))
        };
        if let Some(reason) = refusal.filter(|_| json && !response.navigation) {
            let size = response
                .length
                .and_then(|length| u64::try_from(length).ok());
            state.skipped.refused(sequence, reason, &response.url, size);
        }
        let expected = response.body && json && refusal.is_none();
        if let Some(superseded) = state.arriving.remove(&request)
            && superseded.expected
        {
            state.reading.remove(&superseded.sequence);
        }
        if !response.body {
            return;
        }
        if expected {
            let reading = Reading {
                url: response.url,
                at: requested.map_or(now, |requested| requested.at),
            };
            state.reading.insert(sequence, reading);
        }
        state
            .arriving
            .insert(request, Arrival { sequence, expected });
    }

    pub fn arrived(
        &mut self,
        tab: &TabId,
        request: &NetworkRequest,
        body: Arrived,
        now: Duration,
    ) -> Option<BodyRead> {
        let state = self.tabs.get_mut(tab)?;
        let arrival = state.arriving.remove(request)?;
        if !arrival.expected {
            return None;
        }
        let limit = self.limits.max_body_bytes;
        let (encoded, too_large) = match body {
            Arrived::Body(encoded) => {
                let size = decoded_size(&encoded).filter(|size| *size > limit);
                (Some(encoded), size.map(|size| Some(wire_size(size))))
            }
            Arrived::TooLarge => (None, Some(None)),
            Arrived::Lost => (None, None),
        };
        if let Some(size) = too_large {
            let reading = state.reading.remove(&arrival.sequence)?;
            state
                .skipped
                .refused(arrival.sequence, SkipReason::TooLarge, &reading.url, size);
            state.changed = Some(now);
            return None;
        }
        let Some(encoded) = encoded else {
            state.reading.remove(&arrival.sequence);
            state.changed = Some(now);
            return None;
        };
        Some(BodyRead {
            tab: tab.clone(),
            sequence: arrival.sequence,
            url: state.reading.get(&arrival.sequence)?.url.clone(),
            encoded,
            max_bytes: limit,
        })
    }

    pub fn finish(&mut self, read: BodyRead, redacted: Option<Redacted>, now: Duration) {
        let Some(state) = self.tabs.get_mut(&read.tab) else {
            return;
        };
        if state.reading.remove(&read.sequence).is_none() {
            return;
        }
        state.changed = Some(now);
        if read.sequence < state.floor {
            return;
        }
        let Some(redacted) = redacted else {
            return;
        };
        if redacted.content.len() > self.limits.max_bytes {
            state
                .skipped
                .evicted(read.sequence, &redacted.url, Some(wire_size(redacted.size)));
            return;
        }
        state.kept_bytes += redacted.content.len();
        state.kept.insert(
            read.sequence,
            JsonResponse {
                sequence: read.sequence,
                url: redacted.url,
                size: redacted.size,
                content: redacted.content,
            },
        );
        while state.kept.len() > self.limits.max_entries || state.kept_bytes > self.limits.max_bytes
        {
            let Some((_, dropped)) = state.kept.pop_first() else {
                break;
            };
            state.kept_bytes -= dropped.content.len();
            state.skipped.evicted(
                dropped.sequence,
                &dropped.url,
                Some(wire_size(dropped.size)),
            );
        }
    }

    pub fn navigated(&mut self, tab: &TabId, now: Duration) {
        let Some(state) = self.tabs.get_mut(tab) else {
            return;
        };
        let Some(sequence) = state.navigation.take() else {
            return;
        };
        state.floor = sequence;
        state.skipped.navigated();
        state.committed = Some(now);
        state.kept = state.kept.split_off(&sequence);
        state.kept_bytes = state.kept.values().map(|kept| kept.content.len()).sum();
        state
            .requested
            .retain(|_, requested| requested.sequence >= sequence);
    }

    pub fn loading(&self, tab: &TabId) -> usize {
        self.tabs
            .get(tab)
            .map_or(0, |state| state.loading().count())
    }

    pub fn capture(&self, tab: &TabId, now: Duration, patience: Patience) -> Capture {
        Capture {
            tab: tab.clone(),
            quiet: patience.quiet,
            hold: patience.hold,
            deadline: now.saturating_add(patience.timeout),
            fresh_until: self
                .tabs
                .get(tab)
                .and_then(|state| state.committed)
                .map(|committed| committed.saturating_add(self.limits.fresh_document)),
        }
    }

    pub fn capture_wait(&self, capture: &Capture, now: Duration) -> CaptureWait {
        let remaining = capture.deadline.saturating_sub(now);
        let quiet = self
            .tabs
            .get(&capture.tab)
            .is_none_or(|state| state.is_quiet(capture, now));
        let settled = quiet && capture.fresh_until.is_none_or(|until| now >= until);
        if remaining.is_zero() || settled {
            CaptureWait::Ready
        } else {
            CaptureWait::Pause(remaining.min(DATA_LOADING_POLL))
        }
    }

    pub fn kept(&self, tab: &TabId) -> impl Iterator<Item = &JsonResponse> {
        self.tabs
            .get(tab)
            .into_iter()
            .flat_map(|state| state.kept.values())
    }

    pub fn skipped(&self, tab: &TabId) -> SkippedData {
        self.tabs
            .get(tab)
            .map(|state| state.skipped.report())
            .unwrap_or_default()
    }

    pub fn kept_bytes(&self, tab: &TabId) -> usize {
        self.tabs.get(tab).map_or(0, |state| state.kept_bytes)
    }

    pub fn holding(&self, tab: &TabId, now: Duration) -> usize {
        self.in_flight.holding(tab, now)
    }

    pub fn requests(&self, tab: &TabId) -> impl Iterator<Item = &NetworkRequest> {
        self.in_flight
            .requests(tab)
            .chain(self.page_in_flight.requests(tab))
    }

    pub fn in_flight(&self, tab: &TabId, now: Duration, within: Duration) -> usize {
        self.in_flight.started_within(tab, now, within)
    }

    pub fn forget(&mut self, tab: &TabId) {
        self.tabs.remove(tab);
        self.in_flight.forget(tab);
        self.page_in_flight.forget(tab);
    }

    pub fn reset(&mut self) {
        self.tabs.clear();
        self.in_flight.reset();
        self.page_in_flight.reset();
    }

    fn allocate(&mut self) -> u64 {
        self.sequences += 1;
        self.sequences
    }
}

fn wire_size(size: usize) -> u64 {
    u64::try_from(size).unwrap_or(u64::MAX)
}

fn started(tab: &TabId, request: NetworkRequest) -> Event {
    Event::NetworkRequestStarted {
        tab_id: tab.clone(),
        request,
    }
}

fn ended(tab: &TabId, request: NetworkRequest) -> Event {
    Event::NetworkRequestEnded {
        tab_id: tab.clone(),
        request,
    }
}

fn is_json_type(declared: Option<&str>) -> bool {
    let Some(declared) = declared else {
        return false;
    };
    let media_type = declared
        .split(';')
        .next()
        .unwrap_or_default()
        .trim_matches(python_space)
        .to_lowercase();
    let (prefix, suffix) = JSON_TYPE_FAMILY;
    JSON_MEDIA_TYPES.contains(&media_type.as_str())
        || (media_type.starts_with(prefix) && media_type.ends_with(suffix))
}

fn python_space(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

fn digits(encoded: &str) -> Option<&[u8]> {
    let bytes = encoded.as_bytes();
    let padding = bytes
        .iter()
        .rev()
        .take_while(|byte| **byte == PADDING)
        .count();
    if !bytes.len().is_multiple_of(QUANTUM) || padding > MAX_PADDING {
        return None;
    }
    bytes.get(..bytes.len() - padding)
}

fn decoded_size(encoded: &str) -> Option<usize> {
    digits(encoded).map(|digits| digits.len() * 3 / QUANTUM)
}

pub fn decoded_body(encoded: &str, limit: usize) -> Option<Vec<u8>> {
    let size = decoded_size(encoded).filter(|size| *size <= limit)?;
    let mut decoded = Vec::with_capacity(size);
    let (mut held, mut bits) = (0u32, 0u32);
    for digit in digits(encoded)? {
        held = (held << 6) | sextet(*digit)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            decoded.push(u8::try_from((held >> bits) & 0xff).ok()?);
        }
    }
    Some(decoded)
}

fn sextet(digit: u8) -> Option<u32> {
    let value = match digit {
        b'A'..=b'Z' => digit - b'A',
        b'a'..=b'z' => digit - b'a' + 26,
        b'0'..=b'9' => digit - b'0' + 52,
        b'+' | b'-' => 62,
        b'/' | b'_' => 63,
        _ => return None,
    };
    Some(u32::from(value))
}

#[cfg(test)]
mod tests {
    use super::{
        Arrived, CaptureWait, Duration, Event, NetworkRequest, Patience, Redacted, Response,
        ResponseLimits, ResponseTap, TabId,
    };

    const PATIENCE: Patience = Patience {
        quiet: Duration::from_millis(150),
        hold: Duration::from_secs(10),
        timeout: Duration::from_secs(20),
    };

    fn at(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn tab() -> TabId {
        TabId::new("tab-1")
    }

    fn request(name: &str) -> NetworkRequest {
        NetworkRequest::new(name)
    }

    fn tap() -> ResponseTap {
        ResponseTap::new(ResponseLimits {
            fresh_document: Duration::ZERO,
            ..ResponseLimits::default()
        })
    }

    fn answer(tap: &mut ResponseTap, name: &str, now: Duration) {
        tap.responded(
            &tab(),
            request(name),
            Response {
                url: "https://a.test/api".to_owned(),
                declared: Some("application/json".to_owned()),
                length: None,
                body: true,
                skipped: None,
                navigation: false,
            },
            now,
        );
    }

    fn ready_at(tap: &ResponseTap, now: Duration) -> bool {
        let capture = tap.capture(&tab(), Duration::ZERO, PATIENCE);
        tap.capture_wait(&capture, now) == CaptureWait::Ready
    }

    #[test]
    fn a_body_being_read_holds_until_it_is_kept_and_the_tab_is_quiet() {
        let mut tap = tap();
        assert!(ready_at(&tap, at(0)));
        tap.requested(&tab(), request("1"), at(0));
        answer(&mut tap, "1", at(3_000));
        assert!(!ready_at(&tap, at(3_900)));
        let body = Arrived::Body("e30=".to_owned());
        let read = tap.arrived(&tab(), &request("1"), body, at(3_900)).unwrap();
        assert!(!ready_at(&tap, at(4_000)));
        let redacted = Redacted {
            url: "https://a.test/api".to_owned(),
            size: 2,
            content: b"{}".to_vec(),
        };
        tap.finish(read, Some(redacted), at(4_000));
        assert!(!ready_at(&tap, at(4_149)));
        assert!(ready_at(&tap, at(4_150)));
        assert_eq!(tap.kept(&tab()).count(), 1);
    }

    #[test]
    fn a_request_older_than_the_hold_is_counted_but_not_waited_for() {
        let mut tap = tap();
        tap.requested(&tab(), request("poll"), at(0));
        tap.requested(&tab(), request("2"), at(5_000));
        tap.ended(&tab(), request("2"), at(9_000));
        assert!(!ready_at(&tap, at(9_999)));
        assert!(ready_at(&tap, at(10_000)));
        assert_eq!(tap.loading(&tab()), 1);
    }

    #[test]
    fn a_page_request_is_reported_but_holds_neither_the_listing_nor_a_settle() {
        let mut tap = tap();
        let started = tap.page_requested(&tab(), request("chunk"), at(0));
        assert!(matches!(started, Some(Event::NetworkRequestStarted { .. })));
        assert_eq!(tap.page_requested(&tab(), request("chunk"), at(1)), None);
        assert!(ready_at(&tap, at(1)));
        assert_eq!((tap.loading(&tab()), tap.holding(&tab(), at(1))), (0, 0));
        assert_eq!(tap.requests(&tab()).count(), 1);
        let ended = tap.page_request_ended(&tab(), request("chunk"));
        assert!(matches!(ended, Some(Event::NetworkRequestEnded { .. })));
        assert_eq!(tap.page_request_ended(&tab(), request("chunk")), None);
        assert_eq!(tap.requests(&tab()).count(), 0);
    }

    #[test]
    fn requests_that_never_stop_starting_end_the_wait_at_its_timeout() {
        let mut tap = tap();
        for second in 0..20 {
            tap.requested(&tab(), request(&second.to_string()), at(second * 1_000));
            assert!(!ready_at(&tap, at(second * 1_000 + 999)));
        }
        assert!(ready_at(&tap, PATIENCE.timeout));
    }
}
