use std::rc::Rc;

use betake_adapter_protocol::{ops, types};
use betake_page_data::driver::{EmbeddedDataKind, EmbeddedScript, JsonResponse, MetaTag};
use betake_page_data::page_data::{
    DataRequest, embedded_sources, meta_sources, render_data, response_sources,
};
use betake_protocol::{JsonString, Object};
use betake_registry::{ArgumentName, Operation};

use crate::broker::Broker;
use crate::convert::engine_tab;
use crate::engine::call;
use crate::failure::RequestFailure;
use crate::observation::At;
use crate::trace::{Running, Trace};
use crate::workspace::TabLoad;

const SETTLE_QUIET_MS: i64 = 150;
const SETTLE_TIMEOUT_MS: i64 = 2_000;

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
                quiet_ms: SETTLE_QUIET_MS,
                timeout_ms: SETTLE_TIMEOUT_MS,
            },
            deadline.as_ref(),
        )
        .await?;
        let data = call(at.link, ops::PageData { tab_id }, deadline.as_ref()).await?;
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
        self.bounded_content(
            trace,
            Operation::PageData,
            &selected,
            &rendered.to_string_lossy(),
            Object::new(),
            ask.full,
        )
    }
}

#[cfg(test)]
mod tests {
    use betake_core::Command;
    use serde_json::{Value, json};

    use crate::workspace::tests::{
        Scripted, ask, created, failed, scenario, session, succeeded, text,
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
            ]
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
}
