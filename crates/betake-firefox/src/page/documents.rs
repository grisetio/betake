use betake_adapter_protocol::types::{
    AdapterError, EmbeddedDataKind, EmbeddedScript, ErrorCode, Media, MediaBody, MediaKind,
    MetaTag, ShownDocument, ShownDocumentState, ShownFile, SkippedScript, SkippedScripts,
    SkippedSocket, SkippedSockets,
};
use betake_adapter_protocol::{Bytes, ElementTarget};
use betake_core::page_media::{data_url_body, largest_source};
use betake_core::python::base64::{Alphabet, b64decode_strict};
use betake_core::python::url::urljoin;
use betake_core::shown_documents::is_page_type;
use betake_page_data::page_data::DATA_EMBEDDED_MAX_SCRIPTS;
use betake_page_data::skipped::{SKIPPED_LATEST, skipped_sockets};
use betake_protocol::FiniteF64;

use super::area::{intersect, viewport_box};
use super::fault::{Fault, Step, detached, failed, refused};
use super::reply::{field, int, is_true, list, mapping, number, object, target, text};
use super::target::{TOP_FRAME, Target, scoped};
use super::{DOWNLOAD_MAX_BYTES, Host, MEDIA_WAIT_MS, Page};
use crate::scripts::{
    CANVAS_SOURCE, EMBEDDED_DATA_SCRIPT, LOAD_MEDIA_SCRIPT, MEDIA_SCRIPT, VIEWPORT_SCRIPT,
};
use crate::state::responses::{DATA_BODY_MAX_BYTES, DATA_TAB_MAX_BYTES};
use crate::wire::command::Command;
use crate::wire::json::{Json, Object};

const MOST_PADDING: usize = 2;
const NOT_MODIFIED: i64 = 304;
pub const DATA_META_MAX_TAGS: usize = 256;
pub const PAGE_DATA_WAIT_MS: u64 = 1000;

#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddedData {
    pub scripts: Vec<EmbeddedScript>,
    pub meta: Vec<MetaTag>,
    pub skipped: SkippedScripts,
}

fn no_media() -> Fault {
    refused(
        ErrorCode::NotFound,
        "the ref shows no image, SVG, background image, video poster, or canvas",
    )
}

fn canvas_gone() -> Fault {
    refused(ErrorCode::NotFound, "the ref's canvas has gone")
}

fn no_image_source() -> Fault {
    refused(ErrorCode::NotFound, "the ref's image has no source")
}

fn revalidated_media() -> AdapterError {
    failed(
        ErrorCode::NotFound,
        "the browser drew the image from its cache after the site confirmed \
         it unchanged, and those cached bytes cannot be read without a \
         request the page would not make",
    )
}

fn memory_cached_media() -> AdapterError {
    failed(
        ErrorCode::NotFound,
        "the browser drew the image from its memory cache, and those bytes \
         cannot be read without a request the page would not make",
    )
}

fn unloaded_media() -> AdapterError {
    failed(ErrorCode::NotFound, "the browser could not load the media")
}

fn embedded_kind(kind: &Json) -> Option<EmbeddedDataKind> {
    match text(kind)? {
        "json-ld" => Some(EmbeddedDataKind::JsonLd),
        "json" => Some(EmbeddedDataKind::Json),
        "state" => Some(EmbeddedDataKind::State),
        _ => None,
    }
}

pub fn embedded_scripts(found: &Json) -> Vec<EmbeddedScript> {
    let Some(items) = object(found).and_then(|fields| list(field(fields, "scripts"))) else {
        return Vec::new();
    };
    let mut scripts = Vec::new();
    for item in items {
        let Some([kind, name, content]) = list(item) else {
            continue;
        };
        let (Some(kind), Some(name), Some(content)) =
            (embedded_kind(kind), text(name), text(content))
        else {
            continue;
        };
        scripts.push(EmbeddedScript {
            kind,
            name: name.to_owned(),
            text: content.to_owned(),
        });
    }
    scripts
}

fn skipped_script(item: &Json) -> Option<SkippedScript> {
    let [kind, name, size] = list(item)? else {
        return None;
    };
    Some(SkippedScript {
        kind: embedded_kind(kind)?,
        name: text(name)?.to_owned(),
        size: int(size)?,
    })
}

pub fn skipped_scripts(found: &Json) -> SkippedScripts {
    let Some(skipped) = object(found).and_then(|fields| object(field(fields, "skipped"))) else {
        return SkippedScripts::default();
    };
    SkippedScripts {
        count: int(field(skipped, "count")).unwrap_or_default(),
        latest: list(field(skipped, "latest"))
            .unwrap_or_default()
            .iter()
            .filter_map(skipped_script)
            .collect(),
    }
}

fn socket_traffic(item: &Json) -> Option<SkippedSocket> {
    let fields = object(item)?;
    Some(SkippedSocket {
        url: text(field(fields, "url"))?.to_owned(),
        messages: int(field(fields, "messages"))?,
        size: int(field(fields, "size"))?,
    })
}

pub fn meta_tags(found: &Json) -> Vec<MetaTag> {
    let Some(items) = object(found).and_then(|fields| list(field(fields, "meta"))) else {
        return Vec::new();
    };
    let mut tags = Vec::new();
    for item in items {
        let Some([name, content]) = list(item) else {
            continue;
        };
        let (Some(name), Some(content)) = (text(name), text(content)) else {
            continue;
        };
        tags.push(MetaTag {
            name: name.to_owned(),
            content: content.to_owned(),
        });
    }
    tags
}

fn media_kind(value: &Json) -> Option<MediaKind> {
    match text(value)? {
        "image" => Some(MediaKind::Image),
        "svg" => Some(MediaKind::Svg),
        "background" => Some(MediaKind::Background),
        "poster" => Some(MediaKind::Poster),
        "canvas" => Some(MediaKind::Canvas),
        _ => None,
    }
}

fn could_fit(encoded: &str, limit: usize) -> bool {
    encoded.len() / 4 * 3 <= limit.saturating_add(MOST_PADDING)
}

pub(crate) fn decoded_body(value: &Json, limit: usize) -> Option<Vec<u8>> {
    let encoded = text(value)?;
    if !could_fit(encoded, limit) {
        return None;
    }
    b64decode_strict(encoded, Alphabet::UrlSafe).filter(|content| content.len() <= limit)
}

pub(crate) fn media_reply_body(reply: &Json) -> Option<MediaBody> {
    let fields = object(reply)?;
    let content = decoded_body(field(fields, "body"), DOWNLOAD_MAX_BYTES)?;
    Some(MediaBody {
        content: Bytes::from(content),
        declared_type: text(field(fields, "type")).map(str::to_owned),
    })
}

fn state(url: String, state: ShownDocumentState) -> ShownDocument {
    ShownDocument {
        url,
        state,
        body: None,
        file_name: String::new(),
    }
}

pub(crate) fn shown_document_reply(reply: &Json) -> ShownDocument {
    let empty = Object::new();
    let fields = object(reply).unwrap_or(&empty);
    let url = text(field(fields, "url")).unwrap_or_default().to_owned();
    let Some(kept) = object(field(fields, "held")) else {
        return state(
            url,
            if is_page_type(text(field(fields, "type"))) {
                ShownDocumentState::WebPage
            } else {
                ShownDocumentState::Unkept
            },
        );
    };
    for (flag, shown) in [
        ("page", ShownDocumentState::WebPage),
        ("loading", ShownDocumentState::Loading),
        ("tooLarge", ShownDocumentState::TooLarge),
    ] {
        if is_true(field(kept, flag)) {
            return state(url, shown);
        }
    }
    let Some(body) = media_reply_body(field(fields, "held")) else {
        return state(url, ShownDocumentState::Unkept);
    };
    ShownDocument {
        url,
        state: ShownDocumentState::Kept,
        body: Some(body),
        file_name: text(field(kept, "name")).unwrap_or_default().to_owned(),
    }
}

pub(crate) fn shown_file_reply(reply: &Json) -> Option<ShownFile> {
    let empty = Object::new();
    let fields = object(reply).unwrap_or(&empty);
    let url = text(field(fields, "url"))?;
    let shown = text(field(fields, "type")).filter(|shown| !shown.is_empty())?;
    if is_page_type(Some(shown)) {
        return None;
    }
    Some(ShownFile {
        url: url.to_owned(),
        media_type: shown.to_owned(),
        file_name: text(field(fields, "name")).unwrap_or_default().to_owned(),
        size: int(field(fields, "size")).filter(|size| *size >= 0),
    })
}

impl<H: Host> Page<'_, H> {
    pub async fn shown_document(&mut self) -> Result<ShownDocument, AdapterError> {
        let reply = self
            .call(Command::DocumentShown {
                tab: self.tab.clone(),
                wait_ms: self.host.engine_timeout_ms() / 2,
            })
            .await
            .map_err(Fault::into_error)?;
        Ok(shown_document_reply(&reply))
    }

    pub async fn shown_file(&mut self) -> Result<Option<ShownFile>, AdapterError> {
        let reply = self
            .call(Command::DocumentDescribed {
                tab: self.tab.clone(),
            })
            .await
            .map_err(Fault::into_error)?;
        Ok(shown_file_reply(&reply))
    }

    pub async fn received_media(&mut self, url: &str) -> Result<Option<MediaBody>, AdapterError> {
        let reply = self
            .call(Command::MediaReceived {
                tab: self.tab.clone(),
                url: url.to_owned(),
                wait_ms: MEDIA_WAIT_MS,
            })
            .await
            .map_err(Fault::into_error)?;
        Ok(media_reply_body(&reply))
    }

    pub async fn sockets(&mut self) -> Result<SkippedSockets, AdapterError> {
        let reply = self
            .call(Command::DataSockets {
                tab: self.tab.clone(),
            })
            .await
            .map_err(Fault::into_error)?;
        let Some(fields) = object(&reply) else {
            return Ok(SkippedSockets::default());
        };
        Ok(skipped_sockets(
            int(field(fields, "count")).unwrap_or_default(),
            list(field(fields, "sockets"))
                .unwrap_or_default()
                .iter()
                .filter_map(socket_traffic),
        ))
    }

    pub async fn embedded_data(&mut self) -> Result<EmbeddedData, AdapterError> {
        let arg: Json = Object::new()
            .with(
                "maxChars",
                u64::try_from(DATA_BODY_MAX_BYTES).unwrap_or(u64::MAX),
            )
            .with(
                "maxTotal",
                u64::try_from(DATA_TAB_MAX_BYTES).unwrap_or(u64::MAX),
            )
            .with(
                "maxScripts",
                u64::try_from(DATA_EMBEDDED_MAX_SCRIPTS).unwrap_or(u64::MAX),
            )
            .with(
                "maxMeta",
                u64::try_from(DATA_META_MAX_TAGS).unwrap_or(u64::MAX),
            )
            .with(
                "maxSkipped",
                u64::try_from(SKIPPED_LATEST).unwrap_or(u64::MAX),
            )
            .into();
        let found = match self.run(TOP_FRAME, EMBEDDED_DATA_SCRIPT, arg, None).await {
            Ok(found) => found,
            Err(fault) => {
                return Err(self
                    .element_failure(fault, None, "the page's embedded data could not be read")
                    .await
                    .into_error());
            }
        };
        Ok(EmbeddedData {
            scripts: embedded_scripts(&found),
            meta: meta_tags(&found),
            skipped: skipped_scripts(&found),
        })
    }

    pub async fn find_media(&mut self, target: &ElementTarget) -> Result<Media, AdapterError> {
        let element = scoped(target)
            .ok_or_else(detached)
            .map_err(Fault::into_error)?;
        match self.found_media(&element).await {
            Ok(media) => Ok(media),
            Err(fault) => Err(self
                .element_failure(fault, Some(&element), "the ref's media could not be read")
                .await
                .into_error()),
        }
    }

    async fn found_media(&mut self, element: &Target) -> Step<Media> {
        let found = self
            .run(element.frame(), MEDIA_SCRIPT, Json::Null, Some(element))
            .await?;
        let Some(described) = mapping(&found) else {
            return Err(no_media());
        };
        let kind = media_kind(field(described, "kind")).ok_or(Fault::Malformed)?;
        if kind == MediaKind::Canvas {
            let png = self
                .canvas_png(element, is_true(field(described, "self")))
                .await?;
            return Ok(Media {
                kind,
                url: None,
                body: Some(MediaBody {
                    content: png,
                    declared_type: Some("image/png".to_owned()),
                }),
            });
        }
        if kind == MediaKind::Svg {
            let markup = text(field(described, "markup")).ok_or(Fault::Malformed)?;
            return Ok(Media {
                kind,
                url: None,
                body: Some(MediaBody {
                    content: Bytes::from(markup.as_bytes().to_vec()),
                    declared_type: Some("image/svg+xml".to_owned()),
                }),
            });
        }
        let base = text(field(described, "base")).ok_or(Fault::Malformed)?;
        let url = if kind == MediaKind::Image {
            let src = text(field(described, "src")).ok_or(Fault::Malformed)?;
            let current_src = text(field(described, "currentSrc")).ok_or(Fault::Malformed)?;
            let srcsets = list(field(described, "srcsets"))
                .and_then(|items| items.iter().map(text).collect::<Option<Vec<_>>>())
                .ok_or(Fault::Malformed)?;
            let layout_width = number(field(described, "layoutWidth"))
                .and_then(FiniteF64::new)
                .ok_or(Fault::Malformed)?;
            largest_source(base, src, current_src, &srcsets, layout_width)
                .map_err(|_| Fault::Malformed)?
        } else {
            let src = text(field(described, "src")).ok_or(Fault::Malformed)?;
            Some(urljoin(base, src).map_err(|_| Fault::Malformed)?)
        };
        let Some(url) = url else {
            return Err(no_image_source());
        };
        let body = data_url_body(&url).map(|body| MediaBody {
            content: Bytes::from(body.content),
            declared_type: body.declared_type,
        });
        Ok(Media {
            kind,
            url: Some(url),
            body,
        })
    }

    async fn canvas_png(&mut self, element: &Target, itself: bool) -> Step<Bytes> {
        let canvas = if itself {
            element.clone()
        } else {
            let found = self
                .run(element.frame(), CANVAS_SOURCE, Json::Null, Some(element))
                .await?;
            target(&found, element.frame()).ok_or_else(canvas_gone)?
        };
        self.host.reveal(&canvas).await.map_err(Fault::from)?;
        let viewport = viewport_box(
            &self
                .run(TOP_FRAME, VIEWPORT_SCRIPT, Json::Null, None)
                .await?,
        )?;
        let area = intersect(self.bounding_box(&canvas).await?, viewport)
            .ok_or_else(|| refused(ErrorCode::NotFound, "the ref has no visible area"))?;
        self.image(area, None).await
    }

    pub async fn request_media(&mut self, url: &str) -> Result<MediaBody, AdapterError> {
        self.call(Command::MediaExpect {
            tab: self.tab.clone(),
            url: url.to_owned(),
        })
        .await
        .map_err(Fault::into_error)?;
        let loaded = self.load_expected_media(url).await;
        let (drawn, arrival) = match loaded {
            Ok(outcome) => outcome,
            Err(fault) => {
                let _ = self
                    .call(Command::MediaUnexpect {
                        tab: self.tab.clone(),
                        url: url.to_owned(),
                    })
                    .await;
                if fault.is_deadline() {
                    return Err(unloaded_media());
                }
                return Err(self
                    .element_failure(fault, None, "the media could not be loaded")
                    .await
                    .into_error());
            }
        };
        let empty = Object::new();
        let reply = object(&arrival).unwrap_or(&empty);
        let status_field = field(reply, "status");
        let status = int(status_field);
        if status == Some(NOT_MODIFIED)
            || (status_field.is_null() && drawn && is_true(field(reply, "revalidated")))
        {
            return Err(revalidated_media());
        }
        if status_field.is_null() && drawn {
            let cached = self
                .call(Command::MediaCached {
                    tab: self.tab.clone(),
                    url: url.to_owned(),
                })
                .await
                .map_err(Fault::into_error)?;
            return media_reply_body(&cached).ok_or_else(memory_cached_media);
        }
        media_reply_body(&arrival).ok_or_else(unloaded_media)
    }

    async fn load_expected_media(&mut self, url: &str) -> Step<(bool, Json)> {
        let drawn = is_true(
            &self
                .run(TOP_FRAME, LOAD_MEDIA_SCRIPT, Json::from(url), None)
                .await?,
        );
        let arrival = self
            .call(Command::MediaArrived {
                tab: self.tab.clone(),
                url: url.to_owned(),
                wait_ms: MEDIA_WAIT_MS,
            })
            .await?;
        Ok((drawn, arrival))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::future::{Future, ready};
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use betake_adapter_protocol::types::{
        AdapterError, EmbeddedDataKind, EmbeddedScript, ErrorCode, Media, MediaBody, MediaKind,
        MetaTag, PlainFailure,
    };
    use betake_adapter_protocol::{Bytes, ElementTarget};

    use super::{
        DOWNLOAD_MAX_BYTES, could_fit, decoded_body, embedded_scripts, media_reply_body, meta_tags,
    };
    use crate::page::{Host, Page, Target};
    use crate::wire::command::Command;
    use crate::wire::ids::TabHandle;
    use crate::wire::json::Json;

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        let mut future = pin!(future);
        let mut context = Context::from_waker(Waker::noop());
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("unexpected pending future in unit test"),
        }
    }

    struct ScriptedHost {
        replies: VecDeque<Result<Json, AdapterError>>,
        methods: Vec<String>,
        revealed: Vec<Target>,
    }

    impl ScriptedHost {
        fn new(replies: Vec<Result<Json, AdapterError>>) -> Self {
            Self {
                replies: VecDeque::from(replies),
                methods: Vec::new(),
                revealed: Vec::new(),
            }
        }
    }

    impl Host for ScriptedHost {
        fn call(&mut self, command: Command) -> impl Future<Output = Result<Json, AdapterError>> {
            self.methods.push(command.method().as_str().to_owned());
            ready(
                self.replies
                    .pop_front()
                    .unwrap_or_else(|| Ok(Json::parse("{}").unwrap())),
            )
        }

        fn reveal(&mut self, target: &Target) -> impl Future<Output = Result<(), AdapterError>> {
            self.revealed.push(target.clone());
            ready(Ok(()))
        }

        fn pause(&mut self, _: u64) -> impl Future<Output = ()> {
            ready(())
        }

        fn now_ms(&self) -> u64 {
            0
        }

        fn engine_timeout_ms(&self) -> u64 {
            30_000
        }

        fn requests_holding(&self) -> usize {
            0
        }
    }

    fn encoded(bytes: usize) -> String {
        let quads = bytes.div_ceil(3);
        let pads = quads * 3 - bytes;
        format!(
            "{}{}",
            "QUFB".repeat(quads - 1),
            ["QUFB", "QUE=", "QQ=="][pads]
        )
    }

    #[test]
    fn a_body_of_exactly_the_limit_decodes() {
        for limit in [3, 4, 5] {
            let body = decoded_body(&Json::from(encoded(limit)), limit);
            assert_eq!(Some(vec![b'A'; limit]), body, "{limit}");
        }
    }

    #[test]
    fn a_body_one_byte_over_the_limit_is_refused() {
        for limit in [3, 4, 5] {
            assert_eq!(None, decoded_body(&Json::from(encoded(limit + 1)), limit));
        }
    }

    #[test]
    fn an_encoding_too_long_for_the_limit_is_refused_before_decoding() {
        assert!(could_fit(&encoded(DOWNLOAD_MAX_BYTES), DOWNLOAD_MAX_BYTES));
        assert!(!could_fit(
            &encoded(DOWNLOAD_MAX_BYTES + 3),
            DOWNLOAD_MAX_BYTES
        ));
        let oversized = "A".repeat(DOWNLOAD_MAX_BYTES * 2);
        assert!(!could_fit(&oversized, DOWNLOAD_MAX_BYTES));
        assert_eq!(
            None,
            decoded_body(&Json::from(oversized), DOWNLOAD_MAX_BYTES)
        );
    }

    #[test]
    fn embedded_scripts_and_meta_tags_ignore_malformed_entries() {
        let found = Json::parse(
            r#"{
                "scripts": [
                    ["json-ld", "", "{\"@type\":\"Article\"}"],
                    ["json", "next-data", "{\"page\":\"/\"}"],
                    ["state", "__STATE__", "window.__STATE__={\"a\":1}"],
                    ["unknown", "x", "{}"],
                    ["json", 7, "{}"]
                ],
                "meta": [
                    ["description", "hello"],
                    ["bad", 42],
                    ["only-one"]
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(
            embedded_scripts(&found),
            vec![
                EmbeddedScript {
                    kind: EmbeddedDataKind::JsonLd,
                    name: String::new(),
                    text: r#"{"@type":"Article"}"#.to_owned(),
                },
                EmbeddedScript {
                    kind: EmbeddedDataKind::Json,
                    name: "next-data".to_owned(),
                    text: r#"{"page":"/"}"#.to_owned(),
                },
                EmbeddedScript {
                    kind: EmbeddedDataKind::State,
                    name: "__STATE__".to_owned(),
                    text: r#"window.__STATE__={"a":1}"#.to_owned(),
                },
            ]
        );
        assert_eq!(
            meta_tags(&found),
            vec![MetaTag {
                name: "description".to_owned(),
                content: "hello".to_owned(),
            }]
        );
    }

    #[test]
    fn media_replies_carry_bytes_and_optional_declared_type() {
        let png = b"\x89PNG\r\n\x1a\nmedia";
        let b64 = "iVBORw0KGgptZWRpYQ==";
        assert_eq!(
            media_reply_body(
                &Json::parse(&format!(r#"{{"body":"{b64}","type":"image/png"}}"#)).unwrap()
            ),
            Some(MediaBody {
                content: Bytes::from_static(png),
                declared_type: Some("image/png".to_owned()),
            })
        );
        assert_eq!(
            media_reply_body(&Json::parse(&format!(r#"{{"body":"{b64}"}}"#)).unwrap()),
            Some(MediaBody {
                content: Bytes::from_static(png),
                declared_type: None,
            })
        );
        assert_eq!(media_reply_body(&Json::parse("{}").unwrap()), None);
        assert_eq!(media_reply_body(&Json::Null), None);
    }

    #[test]
    fn request_media_handles_arrived_revalidated_cached_memory_and_unloaded() {
        let png = b"\x89PNG\r\n\x1a\nmedia";
        let b64 = "iVBORw0KGgptZWRpYQ==";

        let mut host = ScriptedHost::new(vec![
            Ok(Json::Null),
            Ok(Json::parse(r#"{"value":true}"#).unwrap()),
            Ok(Json::parse(&format!(
                r#"{{"status":200,"body":"{b64}","type":"image/png"}}"#
            ))
            .unwrap()),
        ]);
        let body = block_on(
            Page::new(&mut host, TabHandle::new("1")).request_media("https://a.test/a.png"),
        )
        .unwrap();
        assert_eq!(
            body,
            MediaBody {
                content: Bytes::from_static(png),
                declared_type: Some("image/png".to_owned()),
            }
        );
        assert_eq!(host.methods, ["media_expect", "page_run", "media_arrived"]);

        let mut host = ScriptedHost::new(vec![
            Ok(Json::Null),
            Ok(Json::parse(r#"{"value":true}"#).unwrap()),
            Ok(Json::parse(r#"{"status":304}"#).unwrap()),
        ]);
        let refused = block_on(
            Page::new(&mut host, TabHandle::new("1")).request_media("https://a.test/a.png"),
        )
        .unwrap_err();
        assert!(matches!(
            refused,
            AdapterError::Failed(PlainFailure {
                code: ErrorCode::NotFound,
                detail,
            }) if detail.contains("confirmed it unchanged")
        ));

        let mut host = ScriptedHost::new(vec![
            Ok(Json::Null),
            Ok(Json::parse(r#"{"value":true}"#).unwrap()),
            Ok(Json::parse(r#"{"status":null,"revalidated":false}"#).unwrap()),
            Ok(Json::parse(&format!(r#"{{"body":"{b64}","type":"image/png"}}"#)).unwrap()),
        ]);
        let body = block_on(
            Page::new(&mut host, TabHandle::new("1")).request_media("https://a.test/a.png"),
        )
        .unwrap();
        assert_eq!(
            body,
            MediaBody {
                content: Bytes::from_static(png),
                declared_type: Some("image/png".to_owned()),
            }
        );
        assert_eq!(
            host.methods,
            ["media_expect", "page_run", "media_arrived", "media_cached"]
        );

        let mut host = ScriptedHost::new(vec![
            Ok(Json::Null),
            Ok(Json::parse(r#"{"value":true}"#).unwrap()),
            Ok(Json::parse(r#"{"status":null,"revalidated":false}"#).unwrap()),
            Ok(Json::parse("{}").unwrap()),
        ]);
        let refused = block_on(
            Page::new(&mut host, TabHandle::new("1")).request_media("https://a.test/a.png"),
        )
        .unwrap_err();
        assert!(matches!(
            refused,
            AdapterError::Failed(PlainFailure {
                code: ErrorCode::NotFound,
                detail,
            }) if detail.contains("memory cache")
        ));

        let mut host = ScriptedHost::new(vec![
            Ok(Json::Null),
            Ok(Json::parse(r#"{"value":false}"#).unwrap()),
            Ok(Json::parse(r#"{"status":null,"revalidated":false}"#).unwrap()),
        ]);
        let refused = block_on(
            Page::new(&mut host, TabHandle::new("1")).request_media("https://a.test/a.png"),
        )
        .unwrap_err();
        assert!(matches!(
            refused,
            AdapterError::Failed(PlainFailure {
                code: ErrorCode::NotFound,
                detail,
            }) if detail == "the browser could not load the media"
        ));
        assert_eq!(host.methods, ["media_expect", "page_run", "media_arrived"]);
    }

    #[test]
    fn request_media_unexpects_when_load_script_fails() {
        let mut host = ScriptedHost::new(vec![
            Ok(Json::Null),
            Ok(Json::parse(r#"{"unavailable":true}"#).unwrap()),
            Ok(Json::Null),
        ]);
        let error = block_on(
            Page::new(&mut host, TabHandle::new("1")).request_media("https://a.test/a.png"),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            AdapterError::Failed(PlainFailure {
                code: ErrorCode::BrowserPage,
                ..
            })
        ));
        assert_eq!(host.methods, ["media_expect", "page_run", "media_unexpect"]);

        let mut host = ScriptedHost::new(vec![
            Ok(Json::parse("{}").unwrap()),
            Err(AdapterError::DeadlineExpired),
            Ok(Json::parse("{}").unwrap()),
        ]);
        let timed_out = block_on(
            Page::new(&mut host, TabHandle::new("1")).request_media("https://a.test/slow.png"),
        )
        .unwrap_err();
        assert!(matches!(
            timed_out,
            AdapterError::Failed(PlainFailure {
                code: ErrorCode::NotFound,
                detail,
            }) if detail == "the browser could not load the media"
        ));
        assert_eq!(host.methods, ["media_expect", "page_run", "media_unexpect"]);
    }

    #[test]
    fn find_media_extracts_svg_image_and_canvas_and_refuses_non_media() {
        let token = ElementTarget::new(r#"[0, "doc-1", "el-1"]"#).unwrap();

        let mut host = ScriptedHost::new(vec![Ok(Json::parse(
            r#"{"value":{"kind":"svg","markup":"<svg/>"}}"#,
        )
        .unwrap())]);
        let media = block_on(Page::new(&mut host, TabHandle::new("1")).find_media(&token)).unwrap();
        assert_eq!(
            media,
            Media {
                kind: MediaKind::Svg,
                url: None,
                body: Some(MediaBody {
                    content: Bytes::from_static(b"<svg/>"),
                    declared_type: Some("image/svg+xml".to_owned()),
                }),
            }
        );

        let mut host = ScriptedHost::new(vec![Ok(Json::parse(
            r#"{"value":{"kind":"image","base":"https://a.test/dir/","src":"small.png","currentSrc":"","srcsets":["big.png 800w, small.png 200w"],"layoutWidth":400}}"#,
        )
        .unwrap())]);
        let media = block_on(Page::new(&mut host, TabHandle::new("1")).find_media(&token)).unwrap();
        assert_eq!(
            media,
            Media {
                kind: MediaKind::Image,
                url: Some("https://a.test/dir/big.png".to_owned()),
                body: None,
            }
        );

        let mut host = ScriptedHost::new(vec![
            Ok(Json::parse(r#"{"value":{"kind":"canvas","self":true}}"#).unwrap()),
            Ok(Json::parse(r#"{"value":[800,600]}"#).unwrap()),
            Ok(Json::parse(r#"{"value":[10,20,100,50]}"#).unwrap()),
            Ok(Json::parse(r#"{"value":2}"#).unwrap()),
            Ok(Json::parse(r#"{"png":"iVBORw0KGgo="}"#).unwrap()),
        ]);
        let media = block_on(Page::new(&mut host, TabHandle::new("1")).find_media(&token)).unwrap();
        assert_eq!(media.kind, MediaKind::Canvas);
        assert_eq!(media.url, None);
        assert_eq!(
            media.body,
            Some(MediaBody {
                content: Bytes::from_static(b"\x89PNG\r\n\x1a\n"),
                declared_type: Some("image/png".to_owned()),
            })
        );
        assert_eq!(host.revealed, vec![Target::new(0, "doc-1", "el-1")]);

        let mut host = ScriptedHost::new(vec![Ok(Json::parse(r#"{"value":null}"#).unwrap())]);
        let refused =
            block_on(Page::new(&mut host, TabHandle::new("1")).find_media(&token)).unwrap_err();
        assert!(matches!(
            refused,
            AdapterError::Failed(PlainFailure {
                code: ErrorCode::NotFound,
                detail,
            }) if detail.contains("shows no image")
        ));
    }
}
