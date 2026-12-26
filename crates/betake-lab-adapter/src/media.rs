use std::sync::Arc;

use betake_adapter_protocol::types::{
    EmbeddedDataKind, EmbeddedScript, Media, MediaBody, MediaKind, MetaTag, PageData, SkippedData,
    SkippedScript, SkippedScripts,
};
use betake_adapter_protocol::{Bytes, ops};
use betake_core::page_media::{data_url_body, largest_source};
use betake_core::python::url::urljoin;
use betake_page_data::page_data::{DATA_BODY_MAX_BYTES, DATA_TAB_MAX_BYTES};
use betake_page_data::skipped::SKIPPED_LATEST;
use betake_protocol::FiniteF64;
use serde_json::{Map, Value, json};

use crate::backend::{Backend, JsonWait, MediaArrival};
use crate::files::millis;
use crate::page::{Ran, Runner};
use crate::reads::{element_failure, scoped};
use crate::refusal::Refusal;
use crate::scripts;
use crate::server::Shared;
use crate::target::{TOP_FRAME, Target};
use crate::values::{DATA_EMBEDDED_MAX_SCRIPTS, DATA_META_MAX_TAGS, MEDIA_WAIT};

const EMBEDDED_FAILURE: &str = "the page's embedded data could not be read";
const MEDIA_FAILURE: &str = "the ref's media could not be read";
const LOAD_FAILURE: &str = "the media could not be loaded";
const NO_MEDIA: &str = "the ref shows no image, SVG, background image, video poster, or canvas";
const CANVAS_GONE: &str = "the ref's canvas has gone";
const CANVAS_TAINTED: &str =
    "the ref's canvas shows pixels from another site, which the page may not read";
const CANVAS_EMPTY: &str = "the ref's canvas has no pixels";
const NO_IMAGE_SOURCE: &str = "the ref's image has no source";
const REVALIDATED: &str = "the browser drew the image from its cache after the site confirmed it unchanged, and those cached bytes cannot be read without a request the page would not make";
const MEMORY_CACHED: &str = "the browser drew the image from its memory cache, and those bytes cannot be read without a request the page would not make";
const UNLOADED: &str = "the browser could not load the media";
const PNG: &str = "image/png";
const SVG: &str = "image/svg+xml";

fn listed<'a>(found: &'a Value, key: &str) -> &'a [Value] {
    found
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn embedded_kind(kind: &str) -> Option<EmbeddedDataKind> {
    match kind {
        "json-ld" => Some(EmbeddedDataKind::JsonLd),
        "json" => Some(EmbeddedDataKind::Json),
        "state" => Some(EmbeddedDataKind::State),
        _ => None,
    }
}

fn embedded_scripts(found: &Value) -> Vec<EmbeddedScript> {
    listed(found, "scripts")
        .iter()
        .filter_map(|item| match item.as_array()?.as_slice() {
            [kind, name, text] => Some(EmbeddedScript {
                kind: embedded_kind(kind.as_str()?)?,
                name: name.as_str()?.to_owned(),
                text: text.as_str()?.to_owned(),
            }),
            _ => None,
        })
        .collect()
}

fn skipped_scripts(found: &Value) -> SkippedScripts {
    let Some(skipped) = found.get("skipped") else {
        return SkippedScripts::default();
    };
    SkippedScripts {
        count: skipped
            .get("count")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        latest: listed(skipped, "latest")
            .iter()
            .filter_map(|item| match item.as_array()?.as_slice() {
                [kind, name, size] => Some(SkippedScript {
                    kind: embedded_kind(kind.as_str()?)?,
                    name: name.as_str()?.to_owned(),
                    size: size.as_i64()?,
                }),
                _ => None,
            })
            .collect(),
    }
}

fn meta_tags(found: &Value) -> Vec<MetaTag> {
    listed(found, "meta")
        .iter()
        .filter_map(|item| match item.as_array()?.as_slice() {
            [name, content] => Some(MetaTag {
                name: name.as_str()?.to_owned(),
                content: content.as_str()?.to_owned(),
            }),
            _ => None,
        })
        .collect()
}

pub(crate) async fn page_data<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::PageData,
) -> Result<PageData, Refusal> {
    let page = core.page(&call.tab_id)?;
    let wait = JsonWait {
        quiet: millis(call.quiet_ms),
        hold: millis(call.hold_ms),
        timeout: millis(call.timeout_ms),
    };
    let captured = core.backend.json_responses(page, wait).await?;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let limits = json!({
        "maxChars": DATA_BODY_MAX_BYTES,
        "maxTotal": DATA_TAB_MAX_BYTES,
        "maxScripts": DATA_EMBEDDED_MAX_SCRIPTS,
        "maxMeta": DATA_META_MAX_TAGS,
        "maxSkipped": SKIPPED_LATEST,
    });
    let found = match runner
        .run(TOP_FRAME, scripts::EMBEDDED_DATA, limits, None)
        .await
    {
        Ok(found) => found,
        Err(ran) => return Err(element_failure(&runner, ran, None, EMBEDDED_FAILURE).await),
    };
    Ok(PageData {
        responses: captured.responses,
        embedded: embedded_scripts(&found),
        loading: captured.loading,
        meta: meta_tags(&found),
        skipped: SkippedData {
            scripts: skipped_scripts(&found),
            ..captured.skipped
        },
    })
}

fn body(content: Vec<u8>, declared: &str) -> MediaBody {
    MediaBody {
        content: Bytes::from(content),
        declared_type: Some(declared.to_owned()),
    }
}

fn media_kind(kind: &str) -> Option<MediaKind> {
    match kind {
        "image" => Some(MediaKind::Image),
        "svg" => Some(MediaKind::Svg),
        "background" => Some(MediaKind::Background),
        "poster" => Some(MediaKind::Poster),
        "canvas" => Some(MediaKind::Canvas),
        _ => None,
    }
}

fn text<'a>(fields: &'a Map<String, Value>, key: &str) -> Result<&'a str, Ran> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .ok_or(Ran::Malformed)
}

fn source(kind: MediaKind, fields: &Map<String, Value>) -> Result<Option<String>, Ran> {
    let base = text(fields, "base")?;
    let src = text(fields, "src")?;
    if kind != MediaKind::Image {
        return urljoin(base, src).map(Some).map_err(|_| Ran::Malformed);
    }
    let srcsets = fields
        .get("srcsets")
        .and_then(Value::as_array)
        .ok_or(Ran::Malformed)?
        .iter()
        .map(|srcset| srcset.as_str().ok_or(Ran::Malformed))
        .collect::<Result<Vec<_>, _>>()?;
    let layout_width = fields
        .get("layoutWidth")
        .and_then(Value::as_f64)
        .and_then(FiniteF64::new)
        .ok_or(Ran::Malformed)?;
    largest_source(
        base,
        src,
        text(fields, "currentSrc")?,
        &srcsets,
        layout_width,
    )
    .map_err(|_| Ran::Malformed)
}

async fn described<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
    found: &Value,
) -> Result<Media, Ran> {
    let Some(fields) = found.as_object() else {
        return Err(Refusal::NotFound(NO_MEDIA).into());
    };
    let kind = media_kind(text(fields, "kind")?).ok_or(Ran::Malformed)?;
    match kind {
        MediaKind::Canvas => {
            let drawn = runner
                .run(target.frame, scripts::CANVAS_PNG, Value::Null, Some(target))
                .await?;
            if drawn.get("tainted") == Some(&Value::Bool(true)) {
                return Err(Refusal::NotFound(CANVAS_TAINTED).into());
            }
            let Some(url) = drawn.as_str() else {
                return Err(Refusal::NotFound(CANVAS_GONE).into());
            };
            let png = data_url_body(url).ok_or(Ran::Malformed)?;
            if png.content.is_empty() {
                return Err(Refusal::NotFound(CANVAS_EMPTY).into());
            }
            Ok(Media {
                kind,
                url: None,
                body: Some(body(png.content, PNG)),
            })
        }
        MediaKind::Svg => Ok(Media {
            kind,
            url: None,
            body: Some(body(text(fields, "markup")?.as_bytes().to_vec(), SVG)),
        }),
        MediaKind::Image | MediaKind::Background | MediaKind::Poster => {
            let url = source(kind, fields)?.ok_or(Refusal::NotFound(NO_IMAGE_SOURCE))?;
            let inline = data_url_body(&url).map(|inline| MediaBody {
                content: Bytes::from(inline.content),
                declared_type: inline.declared_type,
            });
            Ok(Media {
                kind,
                url: Some(url),
                body: inline,
            })
        }
    }
}

pub(crate) async fn find_media<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::FindMedia,
) -> Result<Media, Refusal> {
    let target = scoped(&call.target)?;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let found = runner
        .run(target.frame, scripts::MEDIA, Value::Null, Some(&target))
        .await;
    let media = match found {
        Ok(found) => described(&runner, &target, &found).await,
        Err(ran) => Err(ran),
    };
    match media {
        Ok(media) => Ok(media),
        Err(ran) => Err(element_failure(&runner, ran, Some(&target), MEDIA_FAILURE).await),
    }
}

pub(crate) async fn received_media<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::ReceivedMedia,
) -> Result<Option<MediaBody>, Refusal> {
    let page = core.page(&call.tab_id)?;
    Ok(core
        .backend
        .received_media(page, &call.url, MEDIA_WAIT)
        .await?)
}

pub(crate) async fn request_media<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::RequestMedia,
) -> Result<MediaBody, Refusal> {
    let page = core.page(&call.tab_id)?;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let expected = core.backend.expect_media(page, &call.url).await?;
    let drawn = match runner
        .run(TOP_FRAME, scripts::LOAD_MEDIA, json!(call.url), None)
        .await
    {
        Ok(drawn) => drawn == Value::Bool(true),
        Err(ran) => return Err(element_failure(&runner, ran, None, LOAD_FAILURE).await),
    };
    match core
        .backend
        .media_arrival(page, expected, drawn, MEDIA_WAIT)
        .await?
    {
        MediaArrival::Body(body) => Ok(body),
        MediaArrival::Revalidated => Err(Refusal::NotFound(REVALIDATED)),
        MediaArrival::MemoryCached => Err(Refusal::NotFound(MEMORY_CACHED)),
        MediaArrival::Unloaded => Err(Refusal::NotFound(UNLOADED)),
    }
}
