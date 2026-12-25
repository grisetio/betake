use std::rc::Rc;

use betake_adapter_protocol::{ops, types};
use betake_artifacts::ArtifactName;
use betake_core::SessionId;
use betake_core::downloads::DOWNLOAD_MAX_BYTES;
use betake_core::inputs::{MediaBody, MediaKind};
use betake_core::page_media::{MEDIA_FETCHED_SCHEMES, is_storable, media_file};
use betake_core::python::text::lower;
use betake_core::python::url::urlsplit;
use betake_core::shown_documents::document_file;
use betake_page_data::redaction::safe_url;
use betake_protocol::{Integer, JsonString, Object, Value};
use betake_values::CanonicalUrl;

use crate::broker::Broker;
use crate::convert::{engine_tab, engine_target};
use crate::engine::{EngineFailure, call};
use crate::failure::RequestFailure;
use crate::json::text;
use crate::observation::At;
use crate::workspace::TabLoad;

const DOCUMENT_KIND: &str = "document";
const TEXT_TYPES: [&str; 6] = [
    "application/json",
    "application/xml",
    "application/javascript",
    "application/ecmascript",
    "application/x-javascript",
    "image/svg+xml",
];

fn textual(media_type: &str) -> bool {
    let essence = lower(media_type.split(';').next().unwrap_or_default().trim());
    essence.starts_with("text/")
        || essence.ends_with("+xml")
        || essence.ends_with("+json")
        || TEXT_TYPES.contains(&essence.as_str())
}

fn core_media_kind(kind: types::MediaKind) -> MediaKind {
    match kind {
        types::MediaKind::Image => MediaKind::Image,
        types::MediaKind::Svg => MediaKind::Svg,
        types::MediaKind::Background => MediaKind::Background,
        types::MediaKind::Poster => MediaKind::Poster,
        types::MediaKind::Canvas => MediaKind::Canvas,
    }
}

fn core_media_body(body: &types::MediaBody) -> MediaBody {
    MediaBody {
        content: body.content.to_vec(),
        declared_type: body.declared_type.clone(),
    }
}

fn unsaved_document(state: types::ShownDocumentState) -> RequestFailure {
    let detail = match state {
        types::ShownDocumentState::WebPage => {
            "the tab shows a web page; save without a ref keeps a file the tab \
             shows, such as a PDF, and save @REF keeps an image, SVG, background \
             image, video poster, or canvas"
                .to_owned()
        }
        types::ShownDocumentState::Loading => {
            "the tab is still receiving the file it shows; run save again once \
             it has loaded"
                .to_owned()
        }
        types::ShownDocumentState::TooLarge => {
            format!(
                "the file the tab shows is larger than {} MiB, so it was not kept",
                DOWNLOAD_MAX_BYTES / (1024 * 1024)
            )
        }
        types::ShownDocumentState::Kept | types::ShownDocumentState::Unkept => {
            "the tab did not keep the bytes of the file it shows, and betake does \
             not fetch them with another client; open its address again to load it \
             in the tab, then save"
                .to_owned()
        }
    };
    RequestFailure::NotFound(detail)
}

impl Broker {
    fn scrubbed_content(&self, content: &[u8], media_type: &str) -> Vec<u8> {
        if textual(media_type) {
            self.secrets.borrow().scrub_bytes(content.to_vec())
        } else {
            content.to_vec()
        }
    }

    fn keep_saved(
        &self,
        session: SessionId,
        content: &[u8],
        name: &str,
        kind: &str,
    ) -> Result<String, RequestFailure> {
        let artifact_name = name.parse::<ArtifactName>().map_err(|_| {
            RequestFailure::StorageUnavailable(format!("{kind} storage is unavailable"))
        })?;
        let path = self
            .stores
            .borrow_mut()
            .write_download(session, content, artifact_name, self.clock.wall())
            .map_err(|_| {
                RequestFailure::StorageUnavailable(format!("{kind} storage is unavailable"))
            })?;
        self.artifacts_stored();
        Ok(path.to_string_lossy().into_owned())
    }

    async fn media_body(
        &self,
        at: At<'_>,
        tab: betake_core::TabId,
        media: &types::Media,
    ) -> Result<(types::MediaBody, bool), RequestFailure> {
        if let Some(body) = media.body.clone() {
            return Ok((body, false));
        }
        let Some(url) = media.url.as_deref() else {
            return Err(RequestFailure::NotFound(
                "the media has no web address it can be saved from".to_owned(),
            ));
        };
        let scheme = urlsplit(url, "").map(|split| lower(&split.scheme)).ok();
        if !scheme
            .as_deref()
            .is_some_and(|scheme| MEDIA_FETCHED_SCHEMES.contains(&scheme))
        {
            return Err(RequestFailure::NotFound(
                "the media has no web address it can be saved from".to_owned(),
            ));
        }
        let tab_id = engine_tab(tab);
        let deadline = at.deadline();
        let received = call(
            at.link,
            ops::ReceivedMedia {
                tab_id: tab_id.clone(),
                url: url.to_owned(),
            },
            deadline.as_ref(),
        )
        .await?;
        if let Some(body) = received {
            return Ok((body, false));
        }
        let Ok(canonical) = CanonicalUrl::parse(url) else {
            return Err(RequestFailure::NotFound(
                "the media's web address could reach another site than it names, \
                 so it is not fetched; save another image on the page"
                    .to_owned(),
            ));
        };
        let _paced = self.pace_url(canonical.as_str(), deadline.as_ref()).await?;
        let body = call(
            at.link,
            ops::RequestMedia {
                tab_id,
                url: canonical.into_string(),
            },
            deadline.as_ref(),
        )
        .await?;
        Ok((body, true))
    }

    fn store_media(
        &self,
        session: SessionId,
        media: &types::Media,
        body: &types::MediaBody,
        loaded: bool,
    ) -> Result<Object, RequestFailure> {
        let fetched = media.url.is_some() && media.body.is_none();
        let kind = core_media_kind(media.kind);
        let core_body = core_media_body(body);
        let (name, media_type) = media_file(kind, media.url.as_deref(), &core_body)
            .map_err(|_| EngineFailure::Unexpected)?;
        if !is_storable(&core_body, &media_type) {
            return Err(RequestFailure::NotFound(format!(
                "the {} is not an image file of at most {} MiB",
                kind.value(),
                DOWNLOAD_MAX_BYTES / (1024 * 1024)
            )));
        }
        let content = self.scrubbed_content(&body.content, &media_type);
        let path = self.keep_saved(session, &content, name.as_str(), "media")?;
        let mut result = Object::new();
        result.insert("path", text(path));
        result.insert("name", text(name.as_str()));
        result.insert("type", text(media_type));
        result.insert(
            "size",
            Value::Integer(Integer::from(
                u64::try_from(content.len()).unwrap_or(u64::MAX),
            )),
        );
        result.insert("kind", text(kind.value()));
        result.insert("loaded", Value::Bool(loaded));
        if fetched && let Some(url) = media.url.as_deref() {
            result.insert("source", text(safe_url(url)));
        }
        Ok(result)
    }

    fn store_document(
        &self,
        session: SessionId,
        shown: &types::ShownDocument,
    ) -> Result<Object, RequestFailure> {
        let Some(body) = shown
            .body
            .as_ref()
            .filter(|_| shown.state == types::ShownDocumentState::Kept)
        else {
            return Err(unsaved_document(shown.state));
        };
        let (name, media_type) =
            document_file(&shown.url, &shown.file_name, body.declared_type.as_deref())
                .map_err(|_| EngineFailure::Unexpected)?;
        let content = self.scrubbed_content(&body.content, &media_type);
        let path = self.keep_saved(session, &content, name.as_str(), DOCUMENT_KIND)?;
        let mut result = Object::new();
        result.insert("path", text(path));
        result.insert("name", text(name.as_str()));
        result.insert("type", text(media_type));
        result.insert(
            "size",
            Value::Integer(Integer::from(
                u64::try_from(content.len()).unwrap_or(u64::MAX),
            )),
        );
        result.insert("kind", text(DOCUMENT_KIND));
        result.insert("final_url", text(shown.url.as_str()));
        Ok(result)
    }

    pub async fn page_save(
        self: &Rc<Self>,
        at: At<'_>,
        tab: Option<&JsonString>,
        reference: Option<&JsonString>,
    ) -> Result<Object, RequestFailure> {
        let deadline = at.deadline();
        let shown = self
            .resolve(
                at.session,
                tab,
                TabLoad::Restored,
                at.link,
                deadline.as_ref(),
            )
            .await?;
        let Some(reference) = reference else {
            let document = call(
                at.link,
                ops::ShownDocument {
                    tab_id: engine_tab(shown.id),
                },
                deadline.as_ref(),
            )
            .await?;
            return self.store_document(at.session, &document);
        };
        let media = self
            .run_scoped_ref(at, shown.id, reference, |target| async move {
                let target = engine_target(&target).ok_or(EngineFailure::Unexpected)?;
                call(
                    at.link,
                    ops::FindMedia {
                        tab_id: engine_tab(shown.id),
                        target,
                    },
                    at.deadline().as_ref(),
                )
                .await
                .map_err(RequestFailure::from)
            })
            .await?;
        let (body, loaded) = self.media_body(at, shown.id, &media).await?;
        self.store_media(at.session, &media, &body, loaded)
    }
}

#[cfg(test)]
mod tests {
    use betake_core::Command;
    use betake_protocol::{JsonString, Value as Wire};
    use serde_json::{Value, json};

    use crate::workspace::tests::{
        Scripted, ask, created, failed, scenario_with_stores, session, succeeded, text,
    };

    fn save_script(name: &str, replies: Vec<Value>) -> Scripted {
        let mut all = vec![
            json!({"operation": "start", "result": null}),
            created("tab-1"),
        ];
        all.extend(replies);
        all.push(json!({"operation": "stop", "result": null}));
        Scripted::able(name, &["core", "observe", "page_data"], &Value::Array(all))
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn page_save_without_ref_stores_a_shown_pdf_and_refuses_web_pages() {
        let pdf = b"%PDF-1.7\nhello";
        let script = save_script(
            "save-document",
            vec![
                json!({
                    "operation": "shown_document",
                    "result": {
                        "url": "https://example.com/files/report.pdf",
                        "state": "kept",
                        "body": {
                            "content": 0,
                            "declared_type": "application/pdf"
                        },
                        "file_name": ""
                    },
                    "attachments_hex": [hex(pdf)]
                }),
                json!({
                    "operation": "shown_document",
                    "result": {
                        "url": "https://example.com/",
                        "state": "web_page",
                        "body": null,
                        "file_name": ""
                    }
                }),
            ],
        );
        scenario_with_stores(&script, |broker| async move {
            let s = session("save-doc");
            let saved = ask(
                &broker,
                s,
                "s1",
                Command::PageSave {
                    tab: None,
                    reference: None,
                },
            )
            .await;
            let result = succeeded(&saved);
            assert_eq!("report.pdf", text(result, "name"));
            assert_eq!("application/pdf", text(result, "type"));
            assert_eq!("document", text(result, "kind"));
            assert_eq!(
                "https://example.com/files/report.pdf",
                text(result, "final_url")
            );
            let path = text(result, "path");
            assert_eq!(
                b"%PDF-1.7\nhello",
                std::fs::read(&path).expect("saved").as_slice()
            );

            let webpage = ask(
                &broker,
                s,
                "s2",
                Command::PageSave {
                    tab: None,
                    reference: None,
                },
            )
            .await;
            let (code, detail) = failed(&webpage);
            assert_eq!("not_found", code);
            assert!(detail.contains("the tab shows a web page"));
        });
    }

    #[test]
    fn page_save_with_ref_fetches_uncached_media_and_redacts_source_secrets() {
        let png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let snapshot = json!({
            "url": "https://example.com/",
            "document": {
                "entries": [
                    {
                        "kind": "node",
                        "depth": 0,
                        "role": "img",
                        "name": "Logo",
                        "states": [],
                        "target": "img-1",
                        "interactive": false
                    }
                ]
            }
        });
        let script = save_script(
            "save-media",
            vec![
                json!({"operation": "inertness", "result": {"dialogs": [], "inert_controls": 0}, "repeat": true}),
                json!({"operation": "capture", "result": snapshot}),
                json!({
                    "operation": "find_media",
                    "result": {
                        "kind": "image",
                        "url": "https://cdn.example.com/logo.png?token=secret123&w=200",
                        "body": null
                    }
                }),
                json!({"operation": "received_media", "result": null}),
                json!({
                    "operation": "request_media",
                    "result": {
                        "content": 0,
                        "declared_type": "image/png"
                    },
                    "attachments_hex": [hex(&png)]
                }),
            ],
        );
        scenario_with_stores(&script, |broker| async move {
            let s = session("save-media");
            let snap = ask(
                &broker,
                s,
                "m1",
                Command::PageSnapshot {
                    tab: None,
                    scope: None,
                    interactive: false,
                    full: false,
                },
            )
            .await;
            let _ = succeeded(&snap);
            let saved = ask(
                &broker,
                s,
                "m2",
                Command::PageSave {
                    tab: None,
                    reference: Some(JsonString::from("@e1")),
                },
            )
            .await;
            let result = succeeded(&saved);
            assert_eq!("logo.png", text(result, "name"));
            assert_eq!("image/png", text(result, "type"));
            assert_eq!("image", text(result, "kind"));
            assert_eq!(Some(&Wire::Bool(true)), result.get("loaded"));
            let source = text(result, "source");
            assert!(source.contains("token=[redacted]"));
            assert!(source.contains("w=200"));
            assert!(!source.contains("secret123"));
        });
    }

    #[test]
    fn saved_text_and_svg_lose_learned_secrets_but_a_binary_file_keeps_its_bytes() {
        let shown = |url: &str, declared: &str, content: &[u8]| {
            json!({
                "operation": "shown_document",
                "result": {
                    "url": url,
                    "state": "kept",
                    "body": {"content": 0, "declared_type": declared},
                    "file_name": ""
                },
                "attachments_hex": [hex(content)]
            })
        };
        let script = save_script(
            "save-scrubbed",
            vec![
                shown(
                    "https://bank.test/notes.txt",
                    "text/plain; charset=utf-8",
                    b"\xffpass: hunter2!\n",
                ),
                shown(
                    "https://bank.test/badge.svg",
                    "image/svg+xml",
                    b"<svg><text>aHVudGVyMiE=</text></svg>",
                ),
                shown(
                    "https://bank.test/report.pdf",
                    "application/pdf",
                    b"%PDF-1.7 hunter2!",
                ),
            ],
        );
        scenario_with_stores(&script, |broker| async move {
            broker.secrets.borrow_mut().learn(["hunter2!"]);
            let s = session("save-scrubbed");
            let mut saved = Vec::new();
            for id in ["t1", "t2", "t3"] {
                let recorded = ask(
                    &broker,
                    s,
                    id,
                    Command::PageSave {
                        tab: None,
                        reference: None,
                    },
                )
                .await;
                let result = succeeded(&recorded);
                let content = std::fs::read(text(result, "path")).expect("saved");
                assert_eq!(
                    Some(&Wire::Integer(
                        u64::try_from(content.len()).expect("small").into()
                    )),
                    result.get("size")
                );
                saved.push(content);
            }
            assert_eq!(b"\xffpass: [REDACTED]\n".to_vec(), saved[0]);
            assert_eq!(b"<svg><text>[REDACTED]</text></svg>".to_vec(), saved[1]);
            assert_eq!(b"%PDF-1.7 hunter2!".to_vec(), saved[2]);
        });
    }

    #[test]
    fn tab_list_includes_shown_file_metadata_for_loaded_tabs() {
        let script = save_script(
            "tab-list-shown-file",
            vec![json!({
                "operation": "shown_file",
                "result": {
                    "url": "https://example.com/docs/manual.pdf",
                    "media_type": "application/pdf",
                    "file_name": "",
                    "size": 4096
                }
            })],
        );
        scenario_with_stores(&script, |broker| async move {
            let listed = ask(&broker, session("listed-file"), "l1", Command::TabList).await;
            let Some(Wire::Array(tabs)) = succeeded(&listed).get("tabs") else {
                panic!("tabs array");
            };
            let Some(Wire::Object(tab)) = tabs.first() else {
                panic!("first tab");
            };
            let Some(Wire::Object(file)) = tab.get("file") else {
                panic!("shown file entry missing: {tab:?}");
            };
            assert_eq!("manual.pdf", text(file, "name"));
            assert_eq!("application/pdf", text(file, "type"));
            assert_eq!(Some(&Wire::Integer(4096_i64.into())), file.get("size"));
        });
    }
}
