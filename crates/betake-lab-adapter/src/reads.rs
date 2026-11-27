use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use betake_adapter_protocol::types::{
    AttributeInspection, AttributeMissing, Bounds, ChildFrame, ControlMark, ElementInspection,
    ElementInspectionKind, ElementWaitState, Geometry, Inertness, ModalCover, Placement, Point,
    RenderedPart, RenderedText, ShownDocument, ShownFile, TextChunk, TextInspection,
    ValueInspection,
};
use betake_adapter_protocol::{ElementTarget, FiniteF64, Json, JsonObject, ops};
use serde_json::{Map, Number, Value, json};
use tokio::time::{Instant, sleep};

use crate::backend::Backend;
use crate::lifecycle::deadline_in;
use crate::page::{Ran, Runner, number, pair};
use crate::refusal::Refusal;
use crate::scripts;
use crate::server::Shared;
use crate::target::{TOP_FRAME, Target};
use crate::text::{glob_matches, page_text};
use crate::values::{FRAME_READY, INERT_SCAN_LIMIT, ROW_TEXT_SCAN_CHARS, WAIT_POLL};

const PAGE_TEXT_FAILURE: &str = "rendered page text could not be read";
const DIALOGS_FAILURE: &str = "the page's dialogs could not be read";
const INVALID_DIALOGS: &str = "the browser returned invalid dialogs";
const INVALID_INSPECTION: &str = "the browser returned an invalid element inspection";

pub(crate) fn scoped(token: &ElementTarget) -> Result<Target, Refusal> {
    Target::parse(token).ok_or(Refusal::Detached)
}

fn all_scoped(tokens: &[ElementTarget]) -> Result<Vec<Target>, Refusal> {
    tokens.iter().map(scoped).collect()
}

pub(crate) async fn element_failure<B: Backend>(
    runner: &Runner<'_, B>,
    ran: Ran,
    target: Option<&Target>,
    detail: &'static str,
) -> Refusal {
    match (ran, target) {
        (Ran::Refused(refusal), _) => refusal,
        (Ran::Stale, Some(_)) => Refusal::Detached,
        (Ran::Gone | Ran::Thrown | Ran::Malformed, Some(target)) => {
            match runner.connected(target).await {
                Ok(false) => Refusal::Detached,
                Err(Ran::Refused(refusal)) => refusal,
                Ok(true) | Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) => {
                    Refusal::Page(detail)
                }
            }
        }
        (Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed, None) => Refusal::Page(detail),
    }
}

async fn wait_until<F, Fut>(
    timeout_ms: i64,
    description: &'static str,
    mut condition: F,
) -> Result<(), Refusal>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<bool, Refusal>>,
{
    let deadline = deadline_in(timeout_ms);
    loop {
        if condition().await? {
            return Ok(());
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err(Refusal::WaitTimedOut(description));
        }
        sleep(WAIT_POLL).await;
    }
}

pub(crate) async fn wait_for_element<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::WaitForElement,
) -> Result<(), Refusal> {
    let element = scoped(&call.target)?;
    let visible =
        || async {
            let runner = Runner::open(&core, &call.tab_id).await?;
            let shown = match runner
                .run(
                    element.frame,
                    scripts::VISIBILITY,
                    Value::Null,
                    Some(&element),
                )
                .await
            {
                Ok(shown) => shown,
                Err(ran) => {
                    let detail = "element state could not be read";
                    return Err(element_failure(&runner, ran, Some(&element), detail).await);
                }
            };
            match (shown.as_bool(), call.state) {
                (Some(true), ElementWaitState::Visible)
                | (Some(false), ElementWaitState::Hidden) => Ok(true),
                (Some(true), ElementWaitState::Hidden)
                | (Some(false), ElementWaitState::Visible) => Ok(false),
                (None, _) => Err(Refusal::InvalidReply(
                    "the browser returned an invalid element state",
                )),
            }
        };
    wait_until(call.timeout_ms, "element", visible).await
}

pub(crate) async fn wait_for_url<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::WaitForUrl,
) -> Result<(), Refusal> {
    let matches = || async {
        Ok(glob_matches(
            &call.url_glob,
            &core.tabs().get(&call.tab_id)?.url,
        ))
    };
    wait_until(call.timeout_ms, "URL", matches).await
}

pub(crate) async fn wait_for_text<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::WaitForText,
) -> Result<(), Refusal> {
    let present = || async {
        let runner = Runner::open(&core, &call.tab_id).await?;
        match rendered(&runner, TOP_FRAME, None, &[], &[]).await {
            Ok(Some(rendered)) => Ok(page_text(&rendered).contains(&call.text)),
            Ok(None) | Err(Ran::Stale | Ran::Gone) => Ok(false),
            Err(ran @ (Ran::Thrown | Ran::Malformed | Ran::Refused(_))) => {
                Err(element_failure(&runner, ran, None, PAGE_TEXT_FAILURE).await)
            }
        }
    };
    wait_until(call.timeout_ms, "text", present).await
}

type Rendering<'r> = Pin<Box<dyn Future<Output = Result<Option<RenderedText>, Ran>> + Send + 'r>>;

fn text_field(part: &Map<String, Value>, key: &str) -> Result<Option<String>, Ran> {
    match part.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_)) => {
            Err(Ran::Malformed)
        }
    }
}

fn index(value: &Value) -> Option<usize> {
    match value {
        Value::Number(number) => usize::try_from(number.as_i64()?).ok(),
        Value::Null | Value::Bool(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            None
        }
    }
}

fn integral(value: &Value) -> bool {
    matches!(value, Value::Number(number) if number.is_i64() || number.is_u64())
}

fn rendered<'r, B: Backend>(
    runner: &'r Runner<'r, B>,
    frame: u32,
    root: Option<&'r Target>,
    controls: &'r [Target],
    media: &'r [Target],
) -> Rendering<'r> {
    Box::pin(async move {
        let within = |targets: &[Target]| -> Vec<Target> {
            targets
                .iter()
                .filter(|target| target.frame == frame)
                .cloned()
                .collect()
        };
        let mut scoped_controls = within(controls);
        let mut scoped_media = within(media);
        let source = if root.is_some() {
            scripts::RENDERED_ELEMENT
        } else {
            scripts::RENDERED_BODY
        };
        let lists = |controls: &[Target], media: &[Target]| {
            json!({
                "controls": controls.iter().map(Target::marker).collect::<Vec<_>>(),
                "media": media.iter().map(Target::marker).collect::<Vec<_>>(),
            })
        };
        let first = runner
            .run(frame, source, lists(&scoped_controls, &scoped_media), root)
            .await;
        let found = match first {
            Ok(found) => found,
            Err(Ran::Stale) => {
                if let Some(root) = root
                    && !runner.connected(root).await?
                {
                    return Err(Ran::Stale);
                }
                for marked in [&mut scoped_controls, &mut scoped_media] {
                    let mut alive = runner.live(frame, marked).await?.into_iter();
                    marked.retain(|_| alive.next() == Some(true));
                }
                runner
                    .run(frame, source, lists(&scoped_controls, &scoped_media), root)
                    .await?
            }
            Err(other @ (Ran::Gone | Ran::Thrown | Ran::Malformed | Ran::Refused(_))) => {
                return Err(other);
            }
        };
        let payload = match found {
            Value::Null => return Ok(None),
            Value::Object(payload) => payload,
            Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
                return Err(Ran::Malformed);
            }
        };
        let (Some(Value::Array(frames)), Some(Value::Array(raw_parts))) =
            (payload.get("frames"), payload.get("parts"))
        else {
            return Err(Ran::Malformed);
        };
        let marked: Vec<&Target> = scoped_controls.iter().chain(&scoped_media).collect();
        let mut parts = Vec::new();
        for raw in raw_parts {
            let Value::Object(part) = raw else {
                return Err(Ran::Malformed);
            };
            if let Some(Value::String(text)) = part.get("text") {
                parts.push(RenderedPart::Text(TextChunk { text: text.clone() }));
                continue;
            }
            if let Some(control) = part.get("control").filter(|control| !control.is_null()) {
                let target = index(control)
                    .and_then(|control| marked.get(control))
                    .and_then(|target| target.token())
                    .ok_or(Ran::Malformed)?;
                parts.push(RenderedPart::Control(ControlMark {
                    target,
                    value: text_field(part, "value")?,
                    placeholder: text_field(part, "placeholder")?,
                    shown_text: text_field(part, "shown")?,
                }));
                continue;
            }
            let holder = part.get("frame").filter(|frame| integral(frame));
            let child = holder
                .ok_or(Ran::Malformed)
                .map(|holder| index(holder).and_then(|holder| frames.get(holder)))?
                .filter(|child| integral(child))
                .and_then(|child| u32::try_from(child.as_i64()?).ok());
            let document = match child {
                Some(child) => rendered_child(runner, child, controls, media).await?,
                None => None,
            };
            parts.push(RenderedPart::Frame(ChildFrame { document }));
        }
        Ok(Some(RenderedText { parts }))
    })
}

async fn rendered_child<'r, B: Backend>(
    runner: &'r Runner<'r, B>,
    frame: u32,
    controls: &'r [Target],
    media: &'r [Target],
) -> Result<Option<RenderedText>, Ran> {
    let started = Instant::now();
    loop {
        match rendered(runner, frame, None, controls, media).await {
            Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) => return Ok(None),
            Err(refused @ Ran::Refused(_)) => return Err(refused),
            Ok(Some(rendered)) => return Ok(Some(rendered)),
            Ok(None) if started.elapsed() >= FRAME_READY => return Ok(None),
            Ok(None) => sleep(WAIT_POLL).await,
        }
    }
}

pub(crate) async fn read_rendered_text<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::ReadRenderedText,
) -> Result<RenderedText, Refusal> {
    let controls = all_scoped(&call.controls)?;
    let media = all_scoped(&call.media)?;
    if let Some(token) = &call.target {
        let root = scoped(token)?;
        let runner = Runner::open(&core, &call.tab_id).await?;
        let read = rendered(&runner, root.frame, Some(&root), &controls, &media)
            .await
            .and_then(|rendered| rendered.ok_or(Ran::Malformed));
        return match read {
            Ok(rendered) => Ok(rendered),
            Err(ran) => {
                let detail = "rendered element text could not be read";
                Err(element_failure(&runner, ran, Some(&root), detail).await)
            }
        };
    }
    loop {
        let runner = Runner::open(&core, &call.tab_id).await?;
        match rendered(&runner, TOP_FRAME, None, &controls, &media).await {
            Ok(Some(rendered)) => return Ok(rendered),
            Ok(None) => sleep(WAIT_POLL).await,
            Err(ran) => return Err(element_failure(&runner, ran, None, PAGE_TEXT_FAILURE).await),
        }
    }
}

fn input_type(value: Option<&Value>) -> Result<Option<String>, Refusal> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(kind)) => Ok(Some(kind.clone())),
        Some(Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_)) => {
            Err(Refusal::InvalidReply(INVALID_INSPECTION))
        }
    }
}

fn inspection(value: &Value) -> Result<(Option<String>, Option<String>), Refusal> {
    let Value::Object(payload) = value else {
        return Err(Refusal::InvalidReply(INVALID_INSPECTION));
    };
    let value = payload.get("value").and_then(Value::as_str);
    Ok((input_type(payload.get("type"))?, value.map(str::to_owned)))
}

pub(crate) async fn inspect_element<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::InspectElement,
) -> Result<ElementInspection, Refusal> {
    let element = scoped(&call.target)?;
    let (source, argument) = match (call.kind, &call.attribute_name) {
        (ElementInspectionKind::Text, _) => (scripts::INPUT_TYPE, Value::Null),
        (ElementInspectionKind::Value, _) => (scripts::VALUE, Value::Null),
        (ElementInspectionKind::Attribute, Some(name)) => (scripts::ATTRIBUTE, json!(name)),
        (ElementInspectionKind::Attribute, None) => {
            return Err(Refusal::Unexpected("attribute inspection requires a name"));
        }
    };
    let runner = Runner::open(&core, &call.tab_id).await?;
    let detail = "element inspection failed";
    let read = match runner
        .run(element.frame, source, argument, Some(&element))
        .await
    {
        Ok(read) => read,
        Err(ran) => return Err(element_failure(&runner, ran, Some(&element), detail).await),
    };
    match call.kind {
        ElementInspectionKind::Text => {
            let input_type = input_type(Some(&read))?;
            let text = rendered(&runner, element.frame, Some(&element), &[], &[])
                .await
                .and_then(|rendered| rendered.ok_or(Ran::Malformed));
            match text {
                Ok(rendered_text) => Ok(ElementInspection::Text(TextInspection {
                    input_type,
                    rendered_text,
                })),
                Err(ran) => Err(element_failure(&runner, ran, Some(&element), detail).await),
            }
        }
        ElementInspectionKind::Value => {
            let (input_type, value) = inspection(&read)?;
            let value = value.ok_or(Refusal::NotFound(
                "the observed element has no current value",
            ))?;
            Ok(ElementInspection::Value(ValueInspection {
                input_type,
                value,
            }))
        }
        ElementInspectionKind::Attribute => Ok(match inspection(&read)? {
            (input_type, Some(value)) => {
                ElementInspection::Attribute(AttributeInspection { input_type, value })
            }
            (input_type, None) => {
                ElementInspection::AttributeMissing(AttributeMissing { input_type })
            }
        }),
    }
}

fn top_markers(targets: &[Target]) -> Vec<Value> {
    targets
        .iter()
        .map(|target| {
            if target.frame == TOP_FRAME {
                target.marker()
            } else {
                Value::Null
            }
        })
        .collect()
}

fn count(value: Option<&Value>) -> Option<i64> {
    value.filter(|value| integral(value))?.as_i64()
}

fn cover(value: &Value) -> Option<Option<ModalCover>> {
    match value {
        Value::Null => Some(None),
        Value::Object(cover) => Some(Some(ModalCover {
            inert_controls: count(cover.get("inert"))?,
            escapable: cover.get("escapable")?.as_bool()?,
        })),
        Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => None,
    }
}

fn inert(value: &Value, dialogs: Option<usize>) -> Option<Inertness> {
    let covers = value.get("dialogs")?.as_array()?;
    if dialogs.is_some_and(|dialogs| dialogs != covers.len()) {
        return None;
    }
    Some(Inertness {
        dialogs: covers.iter().map(cover).collect::<Option<_>>()?,
        inert_controls: count(value.get("inert"))?,
    })
}

pub(crate) async fn inertness<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Inertness,
) -> Result<Inertness, Refusal> {
    let targets = all_scoped(&call.dialogs)?;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let argument = json!({
        "dialogs": top_markers(&targets),
        "explicit": !targets.is_empty(),
        "limit": INERT_SCAN_LIMIT,
    });
    let read = match runner
        .run(TOP_FRAME, scripts::INERTNESS, argument, None)
        .await
    {
        Ok(read) => read,
        Err(ran) => return Err(element_failure(&runner, ran, None, DIALOGS_FAILURE).await),
    };
    inert(&read, (!targets.is_empty()).then_some(targets.len()))
        .ok_or(Refusal::InvalidReply(INVALID_DIALOGS))
}

pub(crate) async fn consent_handler_busy<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::ConsentHandlerBusy,
) -> Result<bool, Refusal> {
    core.page(&call.tab_id)?;
    Ok(false)
}

pub(crate) async fn behind_dialog<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::BehindDialog,
) -> Result<Vec<bool>, Refusal> {
    let dialog = scoped(&call.dialog)?;
    let targets = all_scoped(&call.targets)?;
    if dialog.frame != TOP_FRAME {
        return Ok(vec![false; targets.len()]);
    }
    let runner = Runner::open(&core, &call.tab_id).await?;
    let argument = json!({"dialog": dialog.marker(), "targets": top_markers(&targets)});
    let read = match runner
        .run(TOP_FRAME, scripts::BEHIND_DIALOG, argument, None)
        .await
    {
        Ok(read) => read,
        Err(ran) => return Err(element_failure(&runner, ran, None, DIALOGS_FAILURE).await),
    };
    read.as_array()
        .filter(|behind| behind.len() == targets.len())
        .and_then(|behind| behind.iter().map(Value::as_bool).collect())
        .ok_or(Refusal::InvalidReply(INVALID_DIALOGS))
}

fn by_frame(tokens: &[ElementTarget]) -> Vec<(u32, Vec<(usize, Target)>)> {
    let mut frames: Vec<(u32, Vec<(usize, Target)>)> = Vec::new();
    for (position, token) in tokens.iter().enumerate() {
        let Some(target) = Target::parse(token) else {
            continue;
        };
        match frames.iter_mut().find(|(frame, _)| *frame == target.frame) {
            Some((_, found)) => found.push((position, target)),
            None => frames.push((target.frame, vec![(position, target)])),
        }
    }
    frames
}

fn targets(indexed: &[(usize, Target)]) -> Vec<Target> {
    indexed.iter().map(|(_, target)| target.clone()).collect()
}

fn kept(indexed: &[(usize, Target)], kept: Option<&Vec<usize>>) -> Vec<usize> {
    kept.into_iter()
        .flatten()
        .filter_map(|index| indexed.get(*index).map(|(position, _)| *position))
        .collect()
}

pub(crate) async fn same_elements<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::SameElements,
) -> Result<Vec<Option<i64>>, Refusal> {
    let mut matches = vec![None; call.found.len()];
    let known_frames = by_frame(&call.known);
    let runner = Runner::open(&core, &call.tab_id).await?;
    for (frame, found) in by_frame(&call.found) {
        let Some((_, known)) = known_frames.iter().find(|(known, _)| *known == frame) else {
            continue;
        };
        let lists = [("known", targets(known)), ("found", targets(&found))];
        let (positions, live) = match runner
            .run_live(frame, scripts::SAME_ELEMENTS, &lists, &Map::new())
            .await
        {
            Ok(ran) => ran,
            Err(Ran::Refused(refusal)) => return Err(refusal),
            Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) => continue,
        };
        let live_known = kept(known, live.get("known"));
        let live_found = kept(&found, live.get("found"));
        let Some(positions) = positions
            .as_array()
            .filter(|positions| positions.len() == live_found.len())
        else {
            continue;
        };
        for (position, same) in live_found.into_iter().zip(positions) {
            let same = index(same)
                .and_then(|same| live_known.get(same))
                .and_then(|same| i64::try_from(*same).ok());
            if let (Some(same), Some(matched)) = (same, matches.get_mut(position)) {
                *matched = Some(same);
            }
        }
    }
    Ok(matches)
}

pub(crate) async fn row_texts<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::RowTexts,
) -> Result<Vec<Option<String>>, Refusal> {
    let mut texts = vec![None; call.targets.len()];
    let runner = Runner::open(&core, &call.tab_id).await?;
    let mut options = Map::new();
    options.insert("limit".to_owned(), json!(ROW_TEXT_SCAN_CHARS));
    for (frame, elements) in by_frame(&call.targets) {
        let lists = [("elements", targets(&elements))];
        let (found, live) = match runner
            .run_live(frame, scripts::ROW_TEXT, &lists, &options)
            .await
        {
            Ok(ran) => ran,
            Err(Ran::Refused(refusal)) => return Err(refusal),
            Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) => continue,
        };
        let live = kept(&elements, live.get("elements"));
        let Some(found) = found.as_array().filter(|found| found.len() == live.len()) else {
            continue;
        };
        for (position, text) in live.into_iter().zip(found) {
            if let (Some(text), Some(row)) = (text.as_str(), texts.get_mut(position)) {
                *row = Some(text.to_owned());
            }
        }
    }
    Ok(texts)
}

fn point(x: f64, y: f64) -> Option<Point> {
    Some(Point {
        x: FiniteF64::new(x)?,
        y: FiniteF64::new(y)?,
    })
}

fn scroll_point(value: &Value) -> Result<Point, Refusal> {
    pair(value)
        .and_then(|(x, y)| point(x, y))
        .ok_or(Refusal::InvalidReply(
            "the browser returned an invalid scroll position",
        ))
}

fn placement(value: &Value, offset: Option<(f64, f64)>) -> Option<Placement> {
    let numbers: Vec<f64> = value
        .as_array()?
        .iter()
        .map(number)
        .collect::<Option<_>>()?;
    let (offset_x, offset_y) = offset?;
    match numbers.as_slice() {
        [
            x,
            y,
            width,
            height,
            view_x,
            view_y,
            within_x,
            within_y,
            shown @ ..,
        ] if shown.len() <= 1 => Some(Placement {
            r#box: Bounds {
                x: FiniteF64::new(*x)?,
                y: FiniteF64::new(*y)?,
                width: FiniteF64::new(*width)?,
                height: FiniteF64::new(*height)?,
            },
            view: point(view_x + offset_x, view_y + offset_y)?,
            scrolled_within: point(*within_x, *within_y)?,
            shown: shown.first().is_none_or(|shown| *shown == 1.0),
        }),
        _ => None,
    }
}

pub(crate) async fn geometry<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Geometry,
) -> Result<Geometry, Refusal> {
    let mut placements = vec![None; call.targets.len()];
    let mut frames = by_frame(&call.targets);
    let top = match frames.iter().position(|(frame, _)| *frame == TOP_FRAME) {
        Some(top) => frames.remove(top),
        None => (TOP_FRAME, Vec::new()),
    };
    frames.insert(0, top);
    let runner = Runner::open(&core, &call.tab_id).await?;
    let mut page = None;
    for (frame, elements) in frames {
        let framed = frame != TOP_FRAME;
        let mut options = Map::new();
        options.insert("framed".to_owned(), json!(framed));
        options.insert("shown".to_owned(), json!(call.shown));
        let lists = [("elements", targets(&elements))];
        let (value, live) = match runner
            .run_live(frame, scripts::GEOMETRY, &lists, &options)
            .await
        {
            Ok(ran) => ran,
            Err(Ran::Refused(refusal)) => return Err(refusal),
            Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) if framed => continue,
            Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) => {
                return Err(Refusal::InvalidReply(
                    "the page's geometry could not be read",
                ));
            }
        };
        let live = kept(&elements, live.get("elements"));
        let valid = value
            .as_array()
            .and_then(|geometry| match geometry.as_slice() {
                [scroll, Value::Array(measured), viewport] if measured.len() == live.len() => {
                    Some((scroll, measured, viewport))
                }
                _ => None,
            });
        let Some((scroll, measured, viewport)) = valid else {
            if framed {
                continue;
            }
            return Err(Refusal::InvalidReply(
                "the browser returned invalid geometry",
            ));
        };
        if !framed {
            page = Some((scroll_point(scroll)?, scroll_point(viewport)?));
        }
        let offset = if framed {
            runner.frame_offset(frame).await
        } else {
            Some((0.0, 0.0))
        };
        for (position, measured) in live.into_iter().zip(measured) {
            if let Some(placed) = placements.get_mut(position) {
                *placed = placement(measured, offset);
            }
        }
    }
    let (scroll, viewport) = page.ok_or(Refusal::InvalidReply(
        "the page's geometry could not be read",
    ))?;
    Ok(Geometry {
        scroll,
        placements,
        viewport: Some(viewport),
    })
}

pub(crate) async fn finish_animations<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::FinishAnimations,
) -> Result<bool, Refusal> {
    let Some(around) = Target::parse(&call.around) else {
        return Ok(false);
    };
    let runner = Runner::open(&core, &call.tab_id).await?;
    let argument = json!({
        "around": around.marker(),
        "margin": call.margin_px,
        "maxMs": call.timeout_ms,
    });
    match runner
        .run(around.frame, scripts::NEAR_ANIMATIONS, argument, None)
        .await
    {
        Ok(finished) => Ok(finished == Value::Bool(true)),
        Err(Ran::Refused(refusal)) => Err(refusal),
        Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) => Ok(false),
    }
}

pub(crate) async fn shown_document<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::ShownDocument,
) -> Result<ShownDocument, Refusal> {
    let page = core.page(&call.tab_id)?;
    Ok(core.backend.shown_document(page).await?)
}

pub(crate) async fn shown_file<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::ShownFile,
) -> Result<Option<ShownFile>, Refusal> {
    let page = core.page(&call.tab_id)?;
    Ok(core.backend.shown_file(page).await?)
}

fn to_page(json: &Json) -> Value {
    match json {
        Json::Null => Value::Null,
        Json::Bool(flag) => Value::Bool(*flag),
        Json::Int(int) => Value::Number(Number::from(*int)),
        Json::Float(float) => Number::from_f64(float.get()).map_or(Value::Null, Value::Number),
        Json::String(text) => Value::String(text.clone()),
        Json::Array(items) => Value::Array(items.iter().map(to_page).collect()),
        Json::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, item)| (key.to_owned(), to_page(item)))
                .collect(),
        ),
    }
}

fn from_page(value: &Value) -> Option<Json> {
    Some(match value {
        Value::Null => Json::Null,
        Value::Bool(flag) => Json::Bool(*flag),
        Value::Number(number) => match number.as_i64() {
            Some(int) => Json::Int(int),
            None => Json::Float(FiniteF64::new(number.as_f64()?)?),
        },
        Value::String(text) => Json::String(text.clone()),
        Value::Array(items) => Json::Array(items.iter().map(from_page).collect::<Option<_>>()?),
        Value::Object(object) => {
            let mut converted = JsonObject::new();
            for (key, item) in object {
                converted.insert(key.clone(), from_page(item)?);
            }
            Json::Object(converted)
        }
    })
}

pub(crate) async fn run_page_script<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::RunPageScript,
) -> Result<Json, Refusal> {
    let runner = Runner::open(&core, &call.tab_id).await?;
    let detail = "the page script could not run";
    let ran = runner
        .run(TOP_FRAME, &call.script, to_page(&call.argument), None)
        .await
        .and_then(|value| from_page(&value).ok_or(Ran::Malformed));
    match ran {
        Ok(value) => Ok(value),
        Err(ran) => Err(element_failure(&runner, ran, None, detail).await),
    }
}
