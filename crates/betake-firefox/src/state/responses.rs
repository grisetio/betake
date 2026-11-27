use std::collections::BTreeMap;
use std::time::Duration;

use super::requests::RequestsInFlight;
use super::standin::{Event, JsonResponse, NetworkRequest, Response, TabId};

pub const DATA_BODY_MAX_BYTES: usize = 2 * 1024 * 1024;
pub const DATA_TAB_MAX_BYTES: usize = 8 * 1024 * 1024;
pub const DATA_TAB_MAX_ENTRIES: usize = 64;
pub const DATA_MAX_READING: usize = 8;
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    tab: TabId,
    deadline: Duration,
    fresh_until: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureWait {
    Ready,
    Pause(Duration),
}

#[derive(Debug)]
struct Arrival {
    sequence: u64,
    expected: bool,
}

#[derive(Debug, Default)]
struct TabResponses {
    requested: BTreeMap<NetworkRequest, u64>,
    reading: BTreeMap<u64, String>,
    arriving: BTreeMap<NetworkRequest, Arrival>,
    kept: BTreeMap<u64, JsonResponse>,
    kept_bytes: usize,
    floor: u64,
    navigation: Option<u64>,
    committed: Option<Duration>,
}

#[derive(Debug, Default)]
pub struct ResponseTap {
    limits: ResponseLimits,
    sequences: u64,
    tabs: BTreeMap<TabId, TabResponses>,
    in_flight: RequestsInFlight,
}

impl ResponseTap {
    pub fn new(limits: ResponseLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    pub fn requested(
        &mut self,
        tab: &TabId,
        request: NetworkRequest,
        now: Duration,
    ) -> Option<Event> {
        let sequence = self.allocate();
        self.tabs
            .entry(tab.clone())
            .or_default()
            .requested
            .insert(request.clone(), sequence);
        self.in_flight
            .started(tab, request.clone(), now)
            .then(|| Event::NetworkRequestStarted {
                tab_id: tab.clone(),
                request,
            })
    }

    pub fn ended(&mut self, tab: &TabId, request: NetworkRequest) -> Option<Event> {
        if let Some(state) = self.tabs.get_mut(tab) {
            state.requested.remove(&request);
        }
        self.in_flight
            .ended(tab, &request)
            .then(|| Event::NetworkRequestEnded {
                tab_id: tab.clone(),
                request,
            })
    }

    pub fn responded(&mut self, tab: &TabId, request: NetworkRequest, response: Response) {
        let sequence = self.allocate();
        let too_long = response
            .length
            .and_then(|length| usize::try_from(length).ok())
            .is_some_and(|length| length > self.limits.max_body_bytes);
        let wanted = is_json_type(response.declared.as_deref()) && !too_long;
        let state = self.tabs.entry(tab.clone()).or_default();
        state.requested.remove(&request);
        if response.navigation {
            state.navigation = Some(sequence);
        }
        let expected = response.body && wanted && state.reading.len() < self.limits.max_reading;
        if let Some(superseded) = state.arriving.remove(&request)
            && superseded.expected
        {
            state.reading.remove(&superseded.sequence);
        }
        if !response.body {
            return;
        }
        if expected {
            state.reading.insert(sequence, response.url);
        }
        state
            .arriving
            .insert(request, Arrival { sequence, expected });
    }

    pub fn arrived(
        &mut self,
        tab: &TabId,
        request: &NetworkRequest,
        body: Option<String>,
    ) -> Option<BodyRead> {
        let state = self.tabs.get_mut(tab)?;
        let arrival = state.arriving.remove(request)?;
        if !arrival.expected {
            return None;
        }
        let Some(encoded) = body else {
            state.reading.remove(&arrival.sequence);
            return None;
        };
        Some(BodyRead {
            tab: tab.clone(),
            sequence: arrival.sequence,
            url: state.reading.get(&arrival.sequence)?.clone(),
            encoded,
            max_bytes: self.limits.max_body_bytes,
        })
    }

    pub fn finish(&mut self, read: BodyRead, redacted: Option<Redacted>) {
        let Some(state) = self.tabs.get_mut(&read.tab) else {
            return;
        };
        if state.reading.remove(&read.sequence).is_none() || read.sequence < state.floor {
            return;
        }
        let Some(redacted) = redacted else {
            return;
        };
        if redacted.content.len() > self.limits.max_bytes {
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
        state.committed = Some(now);
        state.kept = state.kept.split_off(&sequence);
        state.kept_bytes = state.kept.values().map(|kept| kept.content.len()).sum();
        state.requested.retain(|_, started| *started >= sequence);
    }

    pub fn loading(&self, tab: &TabId) -> usize {
        self.tabs
            .get(tab)
            .map_or(0, |state| state.requested.len() + state.reading.len())
    }

    pub fn capture(&self, tab: &TabId, now: Duration, timeout: Duration) -> Capture {
        Capture {
            tab: tab.clone(),
            deadline: now.saturating_add(timeout),
            fresh_until: self
                .tabs
                .get(tab)
                .and_then(|state| state.committed)
                .map(|committed| committed.saturating_add(self.limits.fresh_document)),
        }
    }

    pub fn capture_wait(&self, capture: &Capture, now: Duration) -> CaptureWait {
        let remaining = capture.deadline.saturating_sub(now);
        let settled =
            self.loading(&capture.tab) == 0 && capture.fresh_until.is_none_or(|until| now >= until);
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

    pub fn kept_bytes(&self, tab: &TabId) -> usize {
        self.tabs.get(tab).map_or(0, |state| state.kept_bytes)
    }

    pub fn holding(&self, tab: &TabId, now: Duration) -> usize {
        self.in_flight.holding(tab, now)
    }

    pub fn requests(&self, tab: &TabId) -> impl Iterator<Item = &NetworkRequest> {
        self.in_flight.requests(tab)
    }

    pub fn in_flight(&self, tab: &TabId, now: Duration, within: Duration) -> usize {
        self.in_flight.started_within(tab, now, within)
    }

    pub fn forget(&mut self, tab: &TabId) {
        self.tabs.remove(tab);
        self.in_flight.forget(tab);
    }

    pub fn reset(&mut self) {
        self.tabs.clear();
        self.in_flight.reset();
    }

    fn allocate(&mut self) -> u64 {
        self.sequences += 1;
        self.sequences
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

pub fn decoded_body(encoded: &str, limit: usize) -> Option<Vec<u8>> {
    let bytes = encoded.as_bytes();
    let padding = bytes
        .iter()
        .rev()
        .take_while(|byte| **byte == PADDING)
        .count();
    if !bytes.len().is_multiple_of(QUANTUM) || padding > MAX_PADDING {
        return None;
    }
    let digits = bytes.get(..bytes.len() - padding)?;
    if digits.len() * 3 / QUANTUM > limit {
        return None;
    }
    let mut decoded = Vec::with_capacity(digits.len() * 3 / QUANTUM);
    let (mut held, mut bits) = (0u32, 0u32);
    for digit in digits {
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
