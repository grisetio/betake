use std::collections::HashMap;
use std::hash::Hash;

use betake_adapter_protocol::types::{
    EmbeddedDataKind, SkippedData, SkippedResponse, SkippedResponses, SkippedScript, SkippedSocket,
    SkippedSockets,
};
use betake_protocol::{Integer, JsonString, Object, Value};

use crate::page_data::{
    DATA_BODY_MAX_BYTES, DATA_EMBEDDED_MAX_SCRIPTS, DATA_MAX_READING, DATA_TAB_MAX_BYTES,
    DATA_TAB_MAX_ENTRIES,
};
use crate::redaction::safe_url;

pub const SKIPPED_LATEST: usize = 5;
const SKIPPED_URL_CHARS: usize = 1000;
const SKIPPED_NAME_CHARS: usize = 80;
pub const SOCKETS_TRACKED: usize = 64;
const MEBIBYTE: usize = 1024 * 1024;
const OPEN_AND_SAVE: &str = "if a GET returns it, tab new URL then save keeps the whole file";
const SHOWN_BY_PAGE: &str = "read or look shows what the page drew";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    TooLarge,
    Busy,
}

#[derive(Debug, Default)]
pub struct SkippedLog {
    shown: SkippedData,
    arriving: SkippedData,
    navigation: Option<u64>,
    floor: u64,
}

fn safe_skipped_url(url: &str) -> String {
    let shown = safe_url(url);
    if shown
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        let rest = shown.get(5..).unwrap_or("");
        let media = rest.split_once(',').map_or("", |(head, _)| head);
        let kind = media.split(';').next().unwrap_or("").trim();
        return if kind.is_empty() {
            "data:".to_owned()
        } else {
            format!("data:{kind}")
        };
    }
    shown
}

impl SkippedLog {
    pub fn refused(&mut self, sequence: u64, reason: SkipReason, url: &str, size: Option<u64>) {
        if let Some(document) = self.document(sequence) {
            let responses = match reason {
                SkipReason::TooLarge => &mut document.too_large,
                SkipReason::Busy => &mut document.busy,
            };
            note(responses, &safe_skipped_url(url), size);
        }
    }

    pub fn evicted(&mut self, sequence: u64, shown_url: &str, size: Option<u64>) {
        if let Some(document) = self.document(sequence) {
            note(&mut document.evicted, &safe_skipped_url(shown_url), size);
        }
    }

    pub fn navigating(&mut self, sequence: u64) {
        let arrived = std::mem::take(&mut self.arriving);
        join(&mut self.shown, arrived);
        self.navigation = Some(sequence);
    }

    pub fn navigated(&mut self) {
        if let Some(sequence) = self.navigation.take() {
            self.floor = sequence;
            self.shown = std::mem::take(&mut self.arriving);
        }
    }

    pub fn report(&self) -> SkippedData {
        let mut report = self.shown.clone();
        join(&mut report, self.arriving.clone());
        report
    }

    fn document(&mut self, sequence: u64) -> Option<&mut SkippedData> {
        if sequence < self.floor {
            return None;
        }
        let arriving = self.navigation.is_some_and(|start| sequence >= start);
        Some(if arriving {
            &mut self.arriving
        } else {
            &mut self.shown
        })
    }
}

fn wire_count(count: u64) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

fn cut(text: &str, limit: usize) -> String {
    if text.chars().nth(limit).is_none() {
        return text.to_owned();
    }
    let mut kept: String = text.chars().take(limit).collect();
    kept.push('…');
    kept
}

fn note(responses: &mut SkippedResponses, shown_url: &str, size: Option<u64>) {
    responses.count = responses.count.saturating_add(1);
    remember(
        &mut responses.latest,
        SkippedResponse {
            url: cut(shown_url, SKIPPED_URL_CHARS),
            size: size.map(wire_count),
        },
    );
}

fn remember(latest: &mut Vec<SkippedResponse>, response: SkippedResponse) {
    if response.url.is_empty() {
        return;
    }
    latest.retain(|known| known.url != response.url);
    latest.push(response);
    keep_newest(latest);
}

fn keep_newest<T>(latest: &mut Vec<T>) {
    latest.drain(..latest.len().saturating_sub(SKIPPED_LATEST));
}

fn join(document: &mut SkippedData, newer: SkippedData) {
    for (held, newer) in [
        (&mut document.too_large, newer.too_large),
        (&mut document.evicted, newer.evicted),
        (&mut document.busy, newer.busy),
    ] {
        held.count = held.count.saturating_add(newer.count);
        for response in newer.latest {
            remember(&mut held.latest, response);
        }
    }
}

#[derive(Debug)]
struct Socket {
    opened: u64,
    used: u64,
    traffic: SkippedSocket,
}

#[derive(Debug)]
pub struct SocketLog<K> {
    sockets: HashMap<K, Socket>,
    uses: u64,
    delivered_before: i64,
}

impl<K> Default for SocketLog<K> {
    fn default() -> Self {
        Self {
            sockets: HashMap::new(),
            uses: 0,
            delivered_before: 0,
        }
    }
}

impl<K: Clone + Eq + Hash> SocketLog<K> {
    pub fn opened(&mut self, socket: K, sequence: u64, url: &str) {
        self.uses += 1;
        self.sockets.insert(
            socket,
            Socket {
                opened: sequence,
                used: self.uses,
                traffic: SkippedSocket {
                    url: url.to_owned(),
                    messages: 0,
                    size: 0,
                },
            },
        );
        if self.sockets.len() > SOCKETS_TRACKED {
            self.drop_least_recent();
        }
    }

    pub fn received(&mut self, socket: &K, size: usize) {
        if let Some(socket) = self.sockets.get_mut(socket) {
            self.uses += 1;
            socket.used = self.uses;
            socket.traffic.messages = socket.traffic.messages.saturating_add(1);
            socket.traffic.size = socket
                .traffic
                .size
                .saturating_add(i64::try_from(size).unwrap_or(i64::MAX));
        }
    }

    pub fn navigated(&mut self, sequence: u64) {
        self.sockets.retain(|_, socket| socket.opened >= sequence);
        self.delivered_before = 0;
    }

    pub fn report(&self) -> SkippedSockets {
        let mut delivered: Vec<&Socket> = self
            .sockets
            .values()
            .filter(|socket| socket.traffic.messages > 0)
            .collect();
        delivered.sort_by_key(|socket| socket.used);
        let count = i64::try_from(delivered.len()).unwrap_or(i64::MAX);
        skipped_sockets(
            self.delivered_before.saturating_add(count),
            delivered.into_iter().map(|socket| socket.traffic.clone()),
        )
    }

    fn drop_least_recent(&mut self) {
        let least = self
            .sockets
            .iter()
            .min_by_key(|(_, socket)| socket.used)
            .map(|(key, _)| key.clone());
        if let Some(dropped) = least.and_then(|key| self.sockets.remove(&key))
            && dropped.traffic.messages > 0
        {
            self.delivered_before = self.delivered_before.saturating_add(1);
        }
    }
}

pub fn skipped_sockets(
    count: i64,
    oldest_first: impl IntoIterator<Item = SkippedSocket>,
) -> SkippedSockets {
    let mut latest: Vec<SkippedSocket> = Vec::new();
    for mut socket in oldest_first {
        socket.url = cut(&safe_skipped_url(&socket.url), SKIPPED_URL_CHARS);
        if socket.url.is_empty() {
            continue;
        }
        if let Some(at) = latest.iter().position(|known| known.url == socket.url) {
            let earlier = latest.remove(at);
            socket.messages = socket.messages.saturating_add(earlier.messages);
            socket.size = socket.size.saturating_add(earlier.size);
        }
        latest.push(socket);
    }
    keep_newest(&mut latest);
    SkippedSockets { count, latest }
}

fn script_label(script: &SkippedScript) -> String {
    let words: Vec<&str> = script.name.split_whitespace().collect();
    let name = cut(&words.join(" "), SKIPPED_NAME_CHARS);
    match script.kind {
        EmbeddedDataKind::JsonLd => "json-ld".to_owned(),
        EmbeddedDataKind::Json if name.is_empty() => "script application/json".to_owned(),
        EmbeddedDataKind::Json => format!("script #{name}"),
        EmbeddedDataKind::State => format!("state {name}"),
    }
}

fn text(value: &str) -> Value {
    Value::String(JsonString::from(value))
}

fn integer(value: i64) -> Value {
    Value::Integer(Integer::from(value))
}

struct Reason {
    name: &'static str,
    one: String,
    many: String,
    next: &'static str,
}

impl Reason {
    fn note(self, count: i64, latest: Vec<Object>) -> Option<Value> {
        if count <= 0 {
            return None;
        }
        let mut note = Object::new();
        note.insert("reason", text(self.name));
        note.insert("count", integer(count));
        note.insert(
            "detail",
            text(if count == 1 { &self.one } else { &self.many }),
        );
        note.insert("next", text(self.next));
        note.insert(
            "latest",
            Value::Array(latest.into_iter().map(Value::Object).collect()),
        );
        Some(Value::Object(note))
    }

    fn responses(self, skipped: &SkippedResponses) -> Option<Value> {
        let latest = skipped
            .latest
            .iter()
            .map(|response| {
                let mut shown = Object::new();
                shown.insert("url", text(&response.url));
                if let Some(size) = response.size {
                    shown.insert("size", integer(size));
                }
                shown
            })
            .collect();
        self.note(skipped.count, latest)
    }
}

pub fn skipped_notes(skipped: &SkippedData) -> Vec<Value> {
    let body = DATA_BODY_MAX_BYTES / MEBIBYTE;
    let tab = DATA_TAB_MAX_BYTES / MEBIBYTE;
    let too_large = Reason {
        name: "too_large",
        one: format!("JSON response over {body} MiB"),
        many: format!("JSON responses over {body} MiB"),
        next: OPEN_AND_SAVE,
    };
    let dropped = format!(
        "dropped from the browser cache or past the newest {DATA_TAB_MAX_ENTRIES} and {tab} MiB"
    );
    let evicted = Reason {
        name: "evicted",
        one: format!("JSON response {dropped}"),
        many: format!("JSON responses {dropped}"),
        next: OPEN_AND_SAVE,
    };
    let came = format!("that came while {DATA_MAX_READING} others were being read");
    let busy = Reason {
        name: "busy",
        one: format!("JSON response {came}"),
        many: format!("JSON responses {came}"),
        next: OPEN_AND_SAVE,
    };
    let past = format!("past {body} MiB each, {tab} MiB or {DATA_EMBEDDED_MAX_SCRIPTS} in all");
    let scripts = Reason {
        name: "script",
        one: format!("embedded script {past}"),
        many: format!("embedded scripts {past}"),
        next: SHOWN_BY_PAGE,
    };
    let sockets = Reason {
        name: "web_socket",
        one: "WebSocket with messages, which data does not keep".to_owned(),
        many: "WebSockets with messages, which data does not keep".to_owned(),
        next: SHOWN_BY_PAGE,
    };
    let scripts_shown = skipped
        .scripts
        .latest
        .iter()
        .map(|script| {
            let mut shown = Object::new();
            shown.insert("script", text(&script_label(script)));
            shown.insert("size", integer(script.size));
            shown
        })
        .collect();
    let sockets_shown = skipped
        .sockets
        .latest
        .iter()
        .map(|socket| {
            let mut shown = Object::new();
            shown.insert("url", text(&socket.url));
            shown.insert("messages", integer(socket.messages));
            shown.insert("size", integer(socket.size));
            shown
        })
        .collect();
    [
        too_large.responses(&skipped.too_large),
        evicted.responses(&skipped.evicted),
        busy.responses(&skipped.busy),
        scripts.note(skipped.scripts.count, scripts_shown),
        sockets.note(skipped.sockets.count, sockets_shown),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::SkippedScripts;

    use super::*;

    const FRAME_PREFIX_BYTES: usize = 4;

    fn urls(responses: &SkippedResponses) -> Vec<&str> {
        responses
            .latest
            .iter()
            .map(|response| response.url.as_str())
            .collect()
    }

    fn refused(log: &mut SkippedLog, sequence: u64, url: &str) {
        log.refused(sequence, SkipReason::TooLarge, url, None);
    }

    fn encoded(notes: Vec<Value>) -> String {
        let mut message = Object::new();
        message.insert("skipped", Value::Array(notes));
        let frame = betake_protocol::encode_frame(&message).unwrap();
        String::from_utf8(frame[FRAME_PREFIX_BYTES..].to_vec()).unwrap()
    }

    #[test]
    fn a_log_counts_every_response_and_keeps_the_newest_urls() {
        let mut log = SkippedLog::default();
        for sequence in 1..=7 {
            refused(&mut log, sequence, &format!("https://a.test/{sequence}"));
        }
        refused(&mut log, 8, "https://a.test/4");
        refused(&mut log, 9, "");

        let noted = log.report().too_large;

        assert_eq!(noted.count, 9);
        assert_eq!(
            urls(&noted),
            ["3", "5", "6", "7", "4"].map(|name| format!("https://a.test/{name}"))
        );
    }

    #[test]
    fn a_log_redacts_and_shortens_what_it_shows() {
        let mut log = SkippedLog::default();
        refused(&mut log, 1, "https://a.test/api?token=hidden&page=2");
        refused(
            &mut log,
            2,
            &format!("https://a.test/{}", "x".repeat(5_000)),
        );

        let noted = log.report().too_large;

        assert_eq!(
            noted.latest[0].url,
            "https://a.test/api?token=[redacted]&page=2"
        );
        assert_eq!(noted.latest[1].url.chars().count(), SKIPPED_URL_CHARS + 1);
        assert!(noted.latest[1].url.ends_with('…'));
    }

    #[test]
    fn a_commit_drops_what_the_old_document_skipped() {
        let mut log = SkippedLog::default();
        refused(&mut log, 1, "https://a.test/old");
        log.navigating(2);
        refused(&mut log, 3, "https://a.test/abandoned");
        log.navigating(4);
        refused(&mut log, 5, "https://a.test/new");
        assert_eq!(log.report().too_large.count, 3);

        log.navigated();
        refused(&mut log, 3, "https://a.test/late");
        log.navigated();

        assert_eq!(urls(&log.report().too_large), ["https://a.test/new"]);
        assert_eq!(log.report().too_large.count, 1);
    }

    #[test]
    fn sockets_count_once_they_deliver_and_go_with_their_document() {
        let mut log = SocketLog::default();
        log.opened("quiet", 1, "wss://a.test/quiet");
        log.opened("feed", 2, "wss://a.test/feed?token=hidden");
        log.opened("live", 3, "wss://a.test/live");
        log.received(&"live", 5);
        log.received(&"feed", 10);
        log.received(&"feed", 20);
        log.received(&"unknown", 40);

        let noted = log.report();

        assert_eq!(noted.count, 2);
        assert_eq!(
            noted.latest,
            [("live", 1, 5), ("feed?token=[redacted]", 2, 30)].map(|(name, messages, size)| {
                SkippedSocket {
                    url: format!("wss://a.test/{name}"),
                    messages,
                    size,
                }
            })
        );
        log.navigated(3);
        assert_eq!(log.report().count, 1);
        log.navigated(4);
        assert_eq!(log.report(), SkippedSockets::default());
    }

    #[test]
    fn sockets_past_the_bound_stay_counted() {
        let mut log = SocketLog::default();
        for socket in 0..200 {
            log.opened(socket, socket, "wss://a.test/feed");
            log.received(&socket, 1);
        }

        let noted = log.report();

        assert_eq!(noted.count, 200);
        assert_eq!(noted.latest.len(), 1);
        assert_eq!(noted.latest[0].messages, 64);
        assert_eq!(log.sockets.len(), SOCKETS_TRACKED);
    }

    #[test]
    fn nothing_skipped_gives_no_notes() {
        assert!(skipped_notes(&SkippedData::default()).is_empty());
    }

    #[test]
    fn each_reason_is_one_note_that_says_what_to_do_next() {
        let responses = |count, url: &str, size| SkippedResponses {
            count,
            latest: vec![SkippedResponse {
                url: url.to_owned(),
                size,
            }],
        };
        let script = |kind, name: &str| SkippedScript {
            kind,
            name: name.to_owned(),
            size: 9,
        };
        let notes = skipped_notes(&SkippedData {
            too_large: responses(1, "https://a.test/large", Some(3_000_000)),
            evicted: responses(2, "https://a.test/old", Some(7)),
            busy: responses(1, "https://a.test/ninth", None),
            scripts: SkippedScripts {
                count: 4,
                latest: vec![
                    script(EmbeddedDataKind::JsonLd, "ignored"),
                    script(EmbeddedDataKind::Json, ""),
                    script(EmbeddedDataKind::Json, "page\n  data"),
                    script(EmbeddedDataKind::State, "__STATE__"),
                ],
            },
            sockets: SkippedSockets {
                count: 1,
                latest: vec![SkippedSocket {
                    url: "wss://a.test/feed".to_owned(),
                    messages: 2,
                    size: 30,
                }],
            },
        });

        assert_eq!(
            encoded(notes),
            concat!(
                r#"{"skipped":[{"reason":"too_large","count":1,"detail":"JSON response over 2 MiB","#,
                r#""next":"if a GET returns it, tab new URL then save keeps the whole file","#,
                r#""latest":[{"url":"https://a.test/large","size":3000000}]},"#,
                r#"{"reason":"evicted","count":2,"#,
                r#""detail":"JSON responses dropped from the browser cache or past the newest 64 and 8 MiB","#,
                r#""next":"if a GET returns it, tab new URL then save keeps the whole file","#,
                r#""latest":[{"url":"https://a.test/old","size":7}]},"#,
                r#"{"reason":"busy","count":1,"#,
                r#""detail":"JSON response that came while 8 others were being read","#,
                r#""next":"if a GET returns it, tab new URL then save keeps the whole file","#,
                r#""latest":[{"url":"https://a.test/ninth"}]},"#,
                r#"{"reason":"script","count":4,"#,
                r#""detail":"embedded scripts past 2 MiB each, 8 MiB or 64 in all","#,
                r#""next":"read or look shows what the page drew","#,
                r#""latest":[{"script":"json-ld","size":9},"#,
                r#"{"script":"script application/json","size":9},"#,
                r##"{"script":"script #page data","size":9},"##,
                r#"{"script":"state __STATE__","size":9}]},"#,
                r#"{"reason":"web_socket","count":1,"#,
                r#""detail":"WebSocket with messages, which data does not keep","#,
                r#""next":"read or look shows what the page drew","#,
                r#""latest":[{"url":"wss://a.test/feed","messages":2,"size":30}]}]}"#,
            )
        );
    }

    #[test]
    fn inline_data_urls_drop_their_payload_in_skipped_reports() {
        let mut log = SkippedLog::default();
        let secret = r#"data:application/json;charset=utf-8,{"secret":"hunter2"}"#;
        log.refused(1, SkipReason::TooLarge, secret, Some(3_000_000));
        log.refused(2, SkipReason::Busy, r#"DATA:,{"secret":"hunter2"}"#, None);
        log.evicted(3, secret, Some(64));

        let report = log.report();
        assert_eq!(report.too_large.latest[0].url, "data:application/json");
        assert_eq!(report.busy.latest[0].url, "data:");
        assert_eq!(report.evicted.latest[0].url, "data:application/json");
    }
}
