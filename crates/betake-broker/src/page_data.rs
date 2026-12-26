use std::rc::Rc;

use betake_adapter_protocol::{ops, types};
use betake_core::Deadline;
use betake_core::navigation::UNBOUND_ENGINE_TIMEOUT_MS;
use betake_page_data::driver::{EmbeddedDataKind, EmbeddedScript, JsonResponse, MetaTag};
use betake_page_data::page_data::{
    DataRequest, embedded_sources, meta_sources, render_data, response_sources,
};
use betake_page_data::skipped::skipped_notes;
use betake_protocol::{JsonString, Object, Value};
use betake_registry::{ArgumentName, Operation};

use crate::broker::Broker;
use crate::convert::engine_tab;
use crate::engine::call;
use crate::failure::RequestFailure;
use crate::observation::{At, milliseconds};
use crate::trace::{Running, Trace};
use crate::workspace::TabLoad;

const QUIET_MS: i64 = 150;
const SETTLE_TIMEOUT_MS: u64 = 2_000;
const RESPONSE_HOLD_MS: i64 = 10_000;
const RESPONSE_TIMEOUT_MS: u64 = 10_000;
const DEADLINE_RESERVE_MS: u64 = 1_000;

#[derive(Debug, Clone, Copy)]
pub struct DataAsk<'a> {
    pub tab: Option<&'a JsonString>,
    pub source: Option<&'a str>,
    pub find: Option<&'a str>,
    pub path: Option<&'a str>,
    pub full: bool,
}

fn convert_embedded_kind(kind: types::EmbeddedDataKind) -> EmbeddedDataKind {
    match kind {
        types::EmbeddedDataKind::JsonLd => EmbeddedDataKind::JsonLd,
        types::EmbeddedDataKind::Json => EmbeddedDataKind::Json,
        types::EmbeddedDataKind::State => EmbeddedDataKind::State,
    }
}

impl Broker {
    fn page_data_budget(&self, limit_ms: u64, deadline: Option<&Deadline>) -> i64 {
        let remaining_ms = deadline.map_or(UNBOUND_ENGINE_TIMEOUT_MS, |deadline| {
            deadline.remaining_ms(self.clock.monotonic())
        });
        milliseconds(limit_ms.min(remaining_ms.saturating_sub(DEADLINE_RESERVE_MS)))
    }

    pub async fn page_data(
        self: &Rc<Self>,
        at: At<'_>,
        ask: DataAsk<'_>,
        trace: &mut Trace<Running>,
    ) -> Result<Object, RequestFailure> {
        let deadline = at.deadline();
        let shown = self
            .resolve(
                at.session,
                ask.tab,
                TabLoad::Restored,
                at.link,
                deadline.as_ref(),
            )
            .await?;
        let tab_id = engine_tab(shown.id);
        call(
            at.link,
            ops::Settle {
                tab_id: tab_id.clone(),
                include_frames: false,
                quiet_ms: QUIET_MS,
                timeout_ms: self.page_data_budget(SETTLE_TIMEOUT_MS, deadline.as_ref()),
            },
            deadline.as_ref(),
        )
        .await?;
        let response_timeout_ms = match ask.source {
            Some(_) => 0,
            None => RESPONSE_TIMEOUT_MS,
        };
        let data = call(
            at.link,
            ops::PageData {
                tab_id,
                quiet_ms: QUIET_MS,
                hold_ms: RESPONSE_HOLD_MS,
                timeout_ms: self.page_data_budget(response_timeout_ms, deadline.as_ref()),
            },
            deadline.as_ref(),
        )
        .await?;
        let skipped = if ask.source.is_none() {
            skipped_notes(&data.skipped)
        } else {
            Vec::new()
        };
        let responses: Vec<JsonResponse> = data
            .responses
            .into_iter()
            .map(|response| JsonResponse {
                sequence: u64::try_from(response.sequence).unwrap_or(0),
                url: response.url,
                size: u64::try_from(response.size).unwrap_or(0),
                content: response.content.to_vec(),
            })
            .collect();
        let embedded: Vec<EmbeddedScript> = data
            .embedded
            .into_iter()
            .map(|script| EmbeddedScript {
                kind: convert_embedded_kind(script.kind),
                name: script.name,
                text: script.text,
            })
            .collect();
        let meta: Vec<MetaTag> = data
            .meta
            .into_iter()
            .map(|tag| MetaTag {
                name: tag.name,
                content: tag.content,
            })
            .collect();
        let mut sources = response_sources(&responses);
        sources.extend(embedded_sources(&embedded));
        sources.extend(meta_sources(&meta));
        let rendered = render_data(
            &sources,
            DataRequest {
                source: ask.source,
                find: ask.find,
                path: ask.path,
                full: ask.full,
                loading: usize::try_from(data.loading).unwrap_or(0),
                skipped: !skipped.is_empty(),
            },
        )
        .map_err(|error| RequestFailure::NotFound(error.to_string()))?;
        let mut selected = Vec::new();
        if ask.source.is_some() {
            selected.push(ArgumentName::Source);
        }
        if ask.find.is_some() {
            selected.push(ArgumentName::Find);
        }
        if ask.path.is_some() {
            selected.push(ArgumentName::Path);
        }
        let mut extra = Object::new();
        if !skipped.is_empty() {
            extra.insert("skipped", Value::Array(skipped));
        }
        self.bounded_content(
            trace,
            Operation::PageData,
            &selected,
            &rendered.to_string_lossy(),
            extra,
            ask.full,
        )
    }
}

#[cfg(test)]
mod tests {
    use betake_core::Command;
    use serde_json::{Value, json};

    use crate::json::compact;
    use crate::requests::Recorded;
    use crate::workspace::tests::{
        Scripted, ask, ask_within, created, failed, scenario, session, succeeded, text,
    };

    fn page_data_script(name: &str, replies: Vec<Value>) -> Scripted {
        let mut all = vec![
            json!({"operation": "start", "result": null}),
            created("tab-1"),
        ];
        all.extend(replies);
        all.push(json!({"operation": "stop", "result": null}));
        Scripted::able(name, &["core", "page_data"], &Value::Array(all))
    }

    fn nothing_skipped() -> Value {
        let none = json!({"count": 0, "latest": []});
        json!({
            "too_large": none, "evicted": none, "busy": none, "scripts": none, "sockets": none
        })
    }

    fn noted(recorded: &Recorded) -> Value {
        let result = compact(succeeded(recorded)).expect("a result");
        serde_json::from_slice::<Value>(&result).expect("JSON")["skipped"].clone()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn page_data_lists_sources_blanks_secrets_and_reads_a_path() {
        let payload = br#"{"user":"alice","access_token":"super-secret-value","items":[1,2]}"#;
        let data = json!({
            "responses": [
                {
                    "sequence": 1,
                    "url": "https://api.example.com/profile?token=topsecret&page=2",
                    "size": payload.len(),
                    "content": 0
                }
            ],
            "embedded": [
                {
                    "kind": "json-ld",
                    "name": "",
                    "text": "{\"@type\":\"Article\",\"headline\":\"Hello\",\"access_token\":\"super-secret-value\"}"
                }
            ],
            "loading": 0,
            "meta": [
                {"name": "description", "content": "Summary"}
            ],
            "skipped": nothing_skipped()
        });
        let script = page_data_script(
            "page-data-secret",
            vec![
                json!({"operation": "settle", "result": null, "repeat": true}),
                json!({"operation": "page_data", "result": data, "attachments_hex": [hex(payload)], "repeat": true}),
            ],
        );
        scenario(&script, |broker| async move {
            let s = session("data");
            let listed = ask(
                &broker,
                s,
                "d1",
                Command::PageData {
                    tab: None,
                    source: None,
                    find: None,
                    path: None,
                    full: false,
                },
            )
            .await;
            let content = text(succeeded(&listed), "content");
            assert!(content.contains("r1"), "{content}");
            assert!(content.contains("p1"), "{content}");
            assert!(content.contains("m1"), "{content}");

            let read = ask(
                &broker,
                s,
                "d2",
                Command::PageData {
                    tab: None,
                    source: Some("p1".to_owned()),
                    find: None,
                    path: None,
                    full: false,
                },
            )
            .await;
            let body = text(succeeded(&read), "content");
            assert!(body.contains("\"headline\": \"Hello\""), "{body}");
            assert!(body.contains("\"access_token\": \"[redacted]\""), "{body}");
            assert!(!body.contains("super-secret-value"), "{body}");

            let response_read = ask(
                &broker,
                s,
                "d2b",
                Command::PageData {
                    tab: None,
                    source: Some("r1".to_owned()),
                    find: None,
                    path: Some("$.user".to_owned()),
                    full: false,
                },
            )
            .await;
            assert_eq!(
                "r1 $.user\n\"alice\"\n",
                text(succeeded(&response_read), "content")
            );

            let missing = ask(
                &broker,
                s,
                "d3",
                Command::PageData {
                    tab: None,
                    source: Some("r99".to_owned()),
                    find: None,
                    path: None,
                    full: false,
                },
            )
            .await;
            assert_eq!("not_found", failed(&missing).0);
        });
    }
    #[test]
    fn page_data_says_what_it_skipped_unless_one_source_is_asked_for() {
        let responses = |count: u64, url: &str, size: Value| json!({"count": count, "latest": [{"url": url, "size": size}]});
        let mut skipped = nothing_skipped();
        skipped["too_large"] = responses(1, "https://a.example/large.json", json!(3_000_000));
        skipped["busy"] = responses(2, "https://a.example/ninth.json", Value::Null);
        let data = |embedded: Value| {
            json!({
                "responses": [], "embedded": embedded, "loading": 0, "meta": [], "skipped": skipped
            })
        };
        let script = page_data_script(
            "page-data-skipped",
            vec![
                json!({"operation": "settle", "result": null, "repeat": true}),
                json!({"operation": "page_data", "result": data(json!([]))}),
                json!({"operation": "page_data", "repeat": true, "result": data(json!([
                    {"kind": "json", "name": "", "text": "{\"a\":1}"}
                ]))}),
            ],
        );
        scenario(&script, |broker| async move {
            let s = session("data");
            let command = |source: Option<&str>, find: Option<&str>| Command::PageData {
                tab: None,
                source: source.map(str::to_owned),
                find: find.map(str::to_owned),
                path: None,
                full: false,
            };
            let expected = json!([
                {
                    "reason": "too_large",
                    "count": 1,
                    "detail": "JSON response over 2 MiB",
                    "next": "if a GET returns it, tab new URL then save keeps the whole file",
                    "latest": [{"url": "https://a.example/large.json", "size": 3_000_000}],
                },
                {
                    "reason": "busy",
                    "count": 2,
                    "detail": "JSON responses that came while 8 others were being read",
                    "next": "if a GET returns it, tab new URL then save keeps the whole file",
                    "latest": [{"url": "https://a.example/ninth.json"}],
                },
            ]);

            let empty = ask(&broker, s, "d1", command(None, None)).await;
            assert_eq!(
                "no data: data kept none of the JSON or messages the page has received or embeds\n",
                text(succeeded(&empty), "content")
            );
            assert_eq!(expected, noted(&empty));

            let listed = ask(&broker, s, "d2", command(None, None)).await;
            assert!(text(succeeded(&listed), "content").starts_with("p1 "));
            assert_eq!(expected, noted(&listed));

            let searched = ask(&broker, s, "d3", command(None, Some("absent"))).await;
            assert_eq!(expected, noted(&searched));

            let read = ask(&broker, s, "d4", command(Some("p1"), None)).await;
            assert_eq!(Value::Null, noted(&read));
        });
    }

    #[test]
    fn a_listing_waits_for_responses_within_the_deadline_and_a_named_source_does_not() {
        let nothing = json!({
            "responses": [], "embedded": [], "loading": 1, "meta": [], "skipped": nothing_skipped()
        });
        let script = page_data_script(
            "page-data-waits",
            vec![
                json!({"operation": "settle", "result": null, "repeat": true}),
                json!({"operation": "page_data", "result": nothing, "repeat": true}),
            ],
        );
        scenario(&script, |broker| async move {
            let s = session("data");
            for (name, source, timeout_ms) in [
                ("d1", None, None),
                ("d2", None, Some(5_000)),
                ("d3", None, Some(500)),
                ("d4", Some("r1".to_owned()), None),
            ] {
                let listed = Command::PageData {
                    tab: None,
                    source,
                    find: None,
                    path: None,
                    full: false,
                };
                ask_within(&broker, s, name, listed, timeout_ms).await;
            }
        });
        let asked = script.asked();
        let limits = |operation: &str, name: &str| -> Vec<Value> {
            let calls = asked.iter().filter(|call| call[0] == operation);
            calls.map(|call| call[1][name].clone()).collect()
        };
        assert_eq!(limits("settle", "timeout_ms"), [2_000, 2_000, 0, 2_000]);
        assert_eq!(limits("page_data", "timeout_ms"), [10_000, 4_000, 0, 0]);
        assert_eq!(limits("page_data", "hold_ms"), [10_000; 4]);
        assert_eq!(limits("page_data", "quiet_ms"), [150; 4]);
    }
}
