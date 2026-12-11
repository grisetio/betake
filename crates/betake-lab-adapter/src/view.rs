use std::collections::HashSet;
use std::sync::Arc;

use betake_adapter_protocol::types::{Bounds, Clickable, Point, View};
use betake_adapter_protocol::{Bytes, ElementTarget, FiniteF64, ops};
use betake_page::region_zoom;
use serde_json::{Value, json};

use crate::backend::{Backend, ScreenshotClip};
use crate::input;
use crate::page::{Ran, Runner, number};
use crate::reads::element_failure;
use crate::refusal::Refusal;
use crate::scripts;
use crate::server::Shared;
use crate::target::{TOP_FRAME, Target};
use crate::values::{
    CLICKABLE_SCAN_BUDGET, LOOK_CLICKABLE_LIMIT, LOOK_FRAME_LIMIT, LOOK_QUIET_MS, LOOK_SETTLE_MS,
    MIN_MARK_SIDE,
};

const CSS_PIXEL_SCALE: f64 = 1.0;
const CAPTURE_FAILURE: &str = "the page image could not be captured";

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Offset {
    pub(crate) x: f64,
    pub(crate) y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Area {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

pub(crate) const PAGE_ORIGIN: Offset = Offset { x: 0.0, y: 0.0 };
const VIEWPORT_ORIGIN: Area = Area {
    x: 0.0,
    y: 0.0,
    width: 0.0,
    height: 0.0,
};

fn python_max(first: f64, second: f64) -> f64 {
    if second > first { second } else { first }
}

fn python_min(first: f64, second: f64) -> f64 {
    if second < first { second } else { first }
}

fn rounded_side(side: f64) -> i64 {
    (side.round_ties_even() as i64).max(1)
}

fn finite(value: f64) -> Result<FiniteF64, Refusal> {
    FiniteF64::new(value).ok_or(Refusal::InvalidReply(
        "the browser returned a non-finite number",
    ))
}

impl Area {
    pub(crate) fn shifted(self, offset: Offset) -> Self {
        Self {
            x: self.x + offset.x,
            y: self.y + offset.y,
            ..self
        }
    }

    pub(crate) fn within(self, area: Self) -> Self {
        Self {
            x: self.x - area.x,
            y: self.y - area.y,
            ..self
        }
    }

    pub(crate) fn from_bounds(bounds: &Bounds) -> Self {
        Self {
            x: bounds.x.get(),
            y: bounds.y.get(),
            width: bounds.width.get(),
            height: bounds.height.get(),
        }
    }

    pub(crate) fn bounds(self) -> Result<Bounds, Refusal> {
        Ok(Bounds {
            x: finite(self.x)?,
            y: finite(self.y)?,
            width: finite(self.width)?,
            height: finite(self.height)?,
        })
    }
}

impl Offset {
    pub(crate) fn point(self) -> Result<Point, Refusal> {
        Ok(Point {
            x: finite(self.x)?,
            y: finite(self.y)?,
        })
    }
}

fn area_of(sides: &[Value]) -> Option<Area> {
    let [x, y, width, height] = sides else {
        return None;
    };
    Some(Area {
        x: number(x)?,
        y: number(y)?,
        width: number(width)?,
        height: number(height)?,
    })
}

fn intersect(area: Option<Area>, within: Area) -> Option<Area> {
    let area = area?;
    let left = python_max(area.x, within.x);
    let top = python_max(area.y, within.y);
    let right = python_min(area.x + area.width, within.x + within.width);
    let bottom = python_min(area.y + area.height, within.y + within.height);
    if right - left < 1.0 || bottom - top < 1.0 {
        return None;
    }
    Some(Area {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

fn pixel_aligned(within: Area, region: Area) -> Area {
    let left = (within.x + region.x).floor();
    let top = (within.y + region.y).floor();
    let right = (within.x + region.x + region.width).ceil();
    let bottom = (within.y + region.y + region.height).ceil();
    Area {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    }
}

fn viewport_box(value: &Value) -> Result<Area, Refusal> {
    let positive = |item: &Value| number(item).filter(|value| *value > 0.0);
    match value.as_array().map(Vec::as_slice) {
        Some([width, height]) => match (positive(width), positive(height)) {
            (Some(width), Some(height)) => Ok(Area {
                x: 0.0,
                y: 0.0,
                width,
                height,
            }),
            (_, _) => Err(Refusal::InvalidReply(
                "the browser returned an invalid viewport",
            )),
        },
        Some(_) | None => Err(Refusal::InvalidReply(
            "the browser returned an invalid viewport",
        )),
    }
}

fn scroll_point(value: &Value) -> Result<Offset, Refusal> {
    match value.as_array().map(Vec::as_slice) {
        Some([x, y]) => match (number(x), number(y)) {
            (Some(x), Some(y)) => Ok(Offset { x, y }),
            (_, _) => Err(Refusal::InvalidReply(
                "the browser returned an invalid scroll position",
            )),
        },
        Some(_) | None => Err(Refusal::InvalidReply(
            "the browser returned an invalid scroll position",
        )),
    }
}

fn scoped(token: &ElementTarget) -> Result<Target, Refusal> {
    Target::parse(token).ok_or(Refusal::Detached)
}

fn all_scoped(tokens: &[ElementTarget]) -> Result<Vec<Target>, Refusal> {
    tokens.iter().map(scoped).collect()
}

fn target_from_wire(value: &Value, frame: u32) -> Option<Target> {
    let object = value.as_object()?;
    if object.len() != 2 {
        return None;
    }
    let handle = object.get("$element")?.as_str()?;
    let document = object.get("$document")?.as_str()?;
    Target::new(frame, document, handle)
}

fn candidate_index(candidates: &[usize], index: i64) -> Option<usize> {
    let length = i64::try_from(candidates.len()).ok()?;
    if index >= length {
        return None;
    }
    let position = if index < 0 { length + index } else { index };
    usize::try_from(position)
        .ok()
        .and_then(|position| candidates.get(position).copied())
}

struct Clickables {
    found: Vec<Clickable>,
    absorbed: Vec<i64>,
}

async fn device_scale<B: Backend>(runner: &Runner<'_, B>) -> Result<f64, Ran> {
    let scale = runner
        .run(TOP_FRAME, scripts::SCALE, Value::Null, None)
        .await?;
    number(&scale)
        .filter(|scale| *scale > 0.0)
        .ok_or(Ran::Malformed)
}

async fn bounding_box<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
) -> Result<Option<Area>, Ran> {
    let raw = runner
        .run(target.frame, scripts::BOX, Value::Null, Some(target))
        .await?;
    if raw.is_null() {
        return Ok(None);
    }
    let local = raw
        .as_array()
        .and_then(|sides| area_of(sides))
        .ok_or(Ran::Malformed)?;
    if target.frame == TOP_FRAME {
        return Ok(Some(local));
    }
    let Some((x, y)) = runner.frame_offset(target.frame).await else {
        return Ok(None);
    };
    Ok(Some(local.shifted(Offset { x, y })))
}

async fn uncovered_box<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
    area: Area,
) -> Result<Option<Area>, Refusal> {
    let uncovered = match runner
        .run(target.frame, scripts::UNCOVERED, Value::Null, Some(target))
        .await
    {
        Ok(value) => value == Value::Bool(true),
        Err(Ran::Refused(refusal)) => return Err(refusal),
        Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) => return Ok(None),
    };
    if !uncovered {
        return Ok(None);
    }
    let measured = match bounding_box(runner, target).await {
        Ok(found) => found,
        Err(Ran::Refused(refusal)) => return Err(refusal),
        Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) => return Ok(None),
    };
    Ok(intersect(measured, area)
        .filter(|found| found.width.min(found.height) >= MIN_MARK_SIDE)
        .map(|found| found.within(area)))
}

async fn redaction_box<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
    area: Area,
) -> Result<Option<Area>, Refusal> {
    let whole = Some(area.within(area));
    let raw = match runner
        .run(target.frame, scripts::BOX, Value::Null, Some(target))
        .await
    {
        Ok(raw) => raw,
        Err(Ran::Refused(refusal)) => return Err(refusal),
        Err(Ran::Stale | Ran::Gone) => return Ok(None),
        Err(Ran::Thrown | Ran::Malformed) => return Ok(whole),
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(local) = raw.as_array().and_then(|sides| area_of(sides)) else {
        return Ok(whole);
    };
    let placed = if target.frame == TOP_FRAME {
        Some(local)
    } else {
        runner
            .frame_offset(target.frame)
            .await
            .map(|(x, y)| local.shifted(Offset { x, y }))
    };
    Ok(match placed {
        Some(placed) => intersect(Some(placed), area).map(|found| found.within(area)),
        None => whole,
    })
}

async fn clickables_in<B: Backend>(
    runner: &Runner<'_, B>,
    frame: u32,
    area: Area,
    marks: &[&Target],
    root: Option<&Target>,
    limit: usize,
) -> Result<Clickables, Refusal> {
    let arg = json!({
        "marks": marks.iter().map(|mark| mark.marker()).collect::<Vec<_>>(),
        "limit": u64::try_from(limit).unwrap_or(u64::MAX),
        "budget": CLICKABLE_SCAN_BUDGET,
        "root": root.map(Target::marker),
    });
    let found = match runner.run(frame, scripts::CLICKABLES, arg, None).await {
        Ok(found) => found,
        Err(ran) => return Err(element_failure(runner, ran, root, CAPTURE_FAILURE).await),
    };
    let invalid = || Refusal::InvalidReply("the browser returned invalid clickable elements");
    let payload = found.as_object().ok_or_else(invalid)?;
    let elements = payload
        .get("found")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    let described = payload
        .get("described")
        .and_then(Value::as_object)
        .ok_or_else(invalid)?;
    let details = described
        .get("details")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    let absorbed_raw = described
        .get("absorbed")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    if details.len() != elements.len() {
        return Err(invalid());
    }
    let absorbed = absorbed_raw
        .iter()
        .map(Value::as_i64)
        .collect::<Option<Vec<_>>>()
        .ok_or_else(invalid)?;
    let offset = if frame == TOP_FRAME {
        PAGE_ORIGIN
    } else {
        let Some((x, y)) = runner.frame_offset(frame).await else {
            return Ok(Clickables {
                found: Vec::new(),
                absorbed: Vec::new(),
            });
        };
        Offset { x, y }
    };
    let mut clickables = Vec::new();
    for (element, detail) in elements.iter().zip(details) {
        let Some(element) = target_from_wire(element, frame) else {
            continue;
        };
        let Some(fields) = detail.as_array().filter(|fields| fields.len() == 5) else {
            continue;
        };
        let Some(local) = fields.get(..4).and_then(area_of) else {
            continue;
        };
        let Some(shown) = intersect(Some(local.shifted(offset)), area) else {
            continue;
        };
        let Some(token) = element.token() else {
            continue;
        };
        let name = fields
            .get(4)
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        clickables.push(Clickable {
            target: token,
            r#box: shown.within(area).bounds()?,
            name,
        });
    }
    Ok(Clickables {
        found: clickables,
        absorbed,
    })
}

async fn frames_within<B: Backend>(
    runner: &Runner<'_, B>,
    area: Area,
) -> Result<Vec<u32>, Refusal> {
    let mut frames = Vec::new();
    let mut pending = vec![(TOP_FRAME, PAGE_ORIGIN)];
    while !pending.is_empty() && frames.len() < LOOK_FRAME_LIMIT {
        let (frame, offset) = pending.remove(0);
        let holders = match runner
            .run(frame, scripts::FRAME_BOXES, Value::Null, None)
            .await
        {
            Ok(holders) => holders,
            Err(Ran::Refused(refusal)) => return Err(refusal),
            Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) => continue,
        };
        let Some(list) = holders.as_array() else {
            continue;
        };
        for holder in list {
            if frames.len() >= LOOK_FRAME_LIMIT {
                break;
            }
            let Some(fields) = holder.as_array().filter(|fields| fields.len() == 5) else {
                continue;
            };
            let Some(child) = fields
                .first()
                .and_then(Value::as_i64)
                .and_then(|id| u32::try_from(id).ok())
            else {
                continue;
            };
            let Some(local) = fields.get(1..5).and_then(area_of) else {
                continue;
            };
            if intersect(Some(local.shifted(offset)), area).is_none() {
                continue;
            }
            let Some((x, y)) = runner.frame_offset(child).await else {
                continue;
            };
            frames.push(child);
            pending.push((child, Offset { x, y }));
        }
    }
    Ok(frames)
}

async fn saveable_media<B: Backend>(
    runner: &Runner<'_, B>,
    media: &[Target],
    controls: &[Target],
    root: Option<&Target>,
) -> Result<Vec<bool>, Refusal> {
    let mut saveable = vec![false; media.len()];
    let mut by_frame: Vec<(u32, Vec<usize>)> = Vec::new();
    for (index, item) in media.iter().enumerate() {
        match by_frame.iter_mut().find(|(frame, _)| *frame == item.frame) {
            Some((_, indices)) => indices.push(index),
            None => by_frame.push((item.frame, vec![index])),
        }
    }
    for (frame, indices) in by_frame {
        let arg = json!({
            "media": indices
                .iter()
                .filter_map(|index| media.get(*index).map(Target::marker))
                .collect::<Vec<_>>(),
            "controls": controls
                .iter()
                .filter(|control| control.frame == frame)
                .map(Target::marker)
                .collect::<Vec<_>>(),
            "root": root.filter(|root| root.frame == frame).map(Target::marker),
        });
        let found = match runner.run(frame, scripts::SAVEABLE_MEDIA, arg, None).await {
            Ok(found) => found,
            Err(Ran::Refused(refusal)) => return Err(refusal),
            Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) => continue,
        };
        let Some(list) = found.as_array().filter(|list| list.len() == indices.len()) else {
            continue;
        };
        for (index, shown) in indices.iter().zip(list) {
            if let Some(slot) = saveable.get_mut(*index) {
                *slot = *shown == Value::Bool(true);
            }
        }
    }
    Ok(saveable)
}

pub(crate) async fn capture_view<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::CaptureView,
) -> Result<View, Refusal> {
    let target = call.target.as_ref().map(scoped).transpose()?;
    let marks = all_scoped(&call.marks)?;
    let media = all_scoped(&call.media)?;
    let redact = all_scoped(&call.redact_targets)?;
    let region = call.region.as_ref().map(Area::from_bounds);
    let page = core.page(&call.tab_id)?;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let settle = json!({ "quietMs": LOOK_QUIET_MS, "maxMs": LOOK_SETTLE_MS });
    if let Err(ran) = runner
        .run(TOP_FRAME, scripts::LOOK_SETTLE, settle, None)
        .await
    {
        return Err(element_failure(&runner, ran, target.as_ref(), CAPTURE_FAILURE).await);
    }
    let viewport_raw = match runner
        .run(TOP_FRAME, scripts::VIEWPORT, Value::Null, None)
        .await
    {
        Ok(value) => value,
        Err(ran) => {
            return Err(element_failure(&runner, ran, target.as_ref(), CAPTURE_FAILURE).await);
        }
    };
    let viewport = viewport_box(&viewport_raw)?;
    let mut area = viewport;
    let mut target_box = viewport;
    let mut scroll = PAGE_ORIGIN;
    match &target {
        None => {
            let scroll_raw = match runner
                .run(TOP_FRAME, scripts::SCROLL, Value::Null, None)
                .await
            {
                Ok(value) => value,
                Err(ran) => return Err(element_failure(&runner, ran, None, CAPTURE_FAILURE).await),
            };
            scroll = scroll_point(&scroll_raw)?;
        }
        Some(target) => {
            let serial = core.input.lock().await;
            input::reveal(&runner, target).await?;
            let measured = match bounding_box(&runner, target).await {
                Ok(measured) => measured,
                Err(ran) => {
                    return Err(element_failure(&runner, ran, Some(target), CAPTURE_FAILURE).await);
                }
            };
            drop(serial);
            let (Some(visible), Some(measured)) = (intersect(measured, viewport), measured) else {
                return Err(Refusal::NotFound("the ref has no visible area"));
            };
            area = visible;
            target_box = measured;
        }
    }
    if let Some(region) = region {
        area = intersect(Some(pixel_aligned(target_box, region)), area)
            .ok_or(Refusal::NotFound("the region has no visible area"))?;
    }
    let mut redactions = Vec::with_capacity(redact.len());
    for item in &redact {
        redactions.extend(redaction_box(&runner, item, area).await?);
    }
    let mut boxes = Vec::with_capacity(marks.len());
    for mark in &marks {
        boxes.push(uncovered_box(&runner, mark, area).await?);
    }
    let candidates: Vec<usize> = marks
        .iter()
        .zip(&boxes)
        .enumerate()
        .filter_map(|(index, (mark, found))| {
            (found.is_some() && mark.frame == TOP_FRAME).then_some(index)
        })
        .collect();
    let candidate_marks: Vec<&Target> = candidates
        .iter()
        .filter_map(|index| marks.get(*index))
        .collect();
    let root = target.as_ref().filter(|target| target.frame == TOP_FRAME);
    let mut itself = Vec::new();
    if let Some(root) = root {
        let arg = json!({
            "target": root.marker(),
            "marks": candidate_marks.iter().map(|mark| mark.marker()).collect::<Vec<_>>(),
        });
        let same = match runner
            .run(TOP_FRAME, scripts::SAME_ELEMENT, arg, None)
            .await
        {
            Ok(same) => same,
            Err(ran) => {
                return Err(element_failure(&runner, ran, Some(root), CAPTURE_FAILURE).await);
            }
        };
        if let Some(list) = same.as_array() {
            itself.extend(list.iter().filter_map(Value::as_i64));
        }
    }
    let top = clickables_in(
        &runner,
        TOP_FRAME,
        area,
        &candidate_marks,
        root,
        LOOK_CLICKABLE_LIMIT,
    )
    .await?;
    let mut clickables = top.found;
    let mut hidden = HashSet::new();
    for index in top.absorbed.iter().chain(&itself) {
        if *index >= i64::try_from(candidates.len()).unwrap_or(i64::MAX) {
            continue;
        }
        let position = candidate_index(&candidates, *index).ok_or(Refusal::InvalidReply(
            "the browser returned invalid clickable elements",
        ))?;
        hidden.insert(position);
    }
    if target.is_none() {
        for frame in frames_within(&runner, area).await? {
            if clickables.len() >= LOOK_CLICKABLE_LIMIT {
                break;
            }
            let framed: Vec<usize> = marks
                .iter()
                .zip(&boxes)
                .enumerate()
                .filter_map(|(index, (mark, found))| {
                    (found.is_some() && mark.frame == frame).then_some(index)
                })
                .collect();
            let framed_marks: Vec<&Target> = framed
                .iter()
                .filter_map(|index| marks.get(*index))
                .collect();
            let found = match clickables_in(
                &runner,
                frame,
                area,
                &framed_marks,
                None,
                LOOK_CLICKABLE_LIMIT - clickables.len(),
            )
            .await
            {
                Ok(found) => found,
                Err(refusal @ (Refusal::Stopped | Refusal::TabClosed | Refusal::Engine)) => {
                    return Err(refusal);
                }
                Err(_) => continue,
            };
            clickables.extend(found.found);
            for index in found.absorbed {
                if index >= i64::try_from(framed.len()).unwrap_or(i64::MAX) {
                    continue;
                }
                let position = candidate_index(&framed, index).ok_or(Refusal::InvalidReply(
                    "the browser returned invalid clickable elements",
                ))?;
                hidden.insert(position);
            }
        }
    }
    for (index, found) in boxes.iter_mut().enumerate() {
        if hidden.contains(&index) {
            *found = None;
        }
    }
    let saveable = saveable_media(&runner, &media, &marks, target.as_ref()).await?;
    let mut media_boxes = Vec::with_capacity(media.len());
    for (item, shown) in media.iter().zip(&saveable) {
        media_boxes.push(if *shown {
            uncovered_box(&runner, item, area).await?
        } else {
            None
        });
    }
    let device = match device_scale(&runner).await {
        Ok(scale) => scale,
        Err(ran) => {
            return Err(element_failure(&runner, ran, target.as_ref(), CAPTURE_FAILURE).await);
        }
    };
    let scale = match region {
        Some(_) => {
            let zoom = region_zoom(area.width, area.height);
            if zoom > device { zoom } else { device }
        }
        None => device,
    };
    let png = core
        .backend
        .capture_screenshot(
            page,
            ScreenshotClip {
                x: area.x,
                y: area.y,
                width: area.width,
                height: area.height,
                scale,
            },
        )
        .await?;
    Ok(View {
        png,
        width: rounded_side(area.width),
        height: rounded_side(area.height),
        marks: boxes
            .into_iter()
            .map(|found| found.map(Area::bounds).transpose())
            .collect::<Result<_, _>>()?,
        clickables,
        origin: Offset {
            x: area.x - target_box.x,
            y: area.y - target_box.y,
        }
        .point()?,
        scroll: scroll.point()?,
        media: media_boxes
            .into_iter()
            .map(|found| found.map(Area::bounds).transpose())
            .collect::<Result<_, _>>()?,
        redactions: redactions
            .into_iter()
            .map(Area::bounds)
            .collect::<Result<_, _>>()?,
    })
}

pub(crate) async fn capture_pixels<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::CapturePixels,
) -> Result<Option<Bytes>, Refusal> {
    Ok(capture_pixels_box(&core, &call.tab_id, &call.r#box).await)
}

pub(crate) async fn capture_pixels_box<B: Backend>(
    core: &Shared<B>,
    tab_id: &betake_adapter_protocol::TabId,
    bounds: &Bounds,
) -> Option<Bytes> {
    let page = core.page(tab_id).ok()?;
    let runner = Runner::open(core, tab_id).await.ok()?;
    let viewport_raw = runner
        .run(TOP_FRAME, scripts::VIEWPORT, Value::Null, None)
        .await
        .ok()?;
    let viewport = viewport_box(&viewport_raw).ok()?;
    let region = Area::from_bounds(bounds);
    let area = intersect(Some(pixel_aligned(VIEWPORT_ORIGIN, region)), viewport)?;
    core.backend
        .capture_screenshot(
            page,
            ScreenshotClip {
                x: area.x,
                y: area.y,
                width: area.width,
                height: area.height,
                scale: CSS_PIXEL_SCALE,
            },
        )
        .await
        .ok()
}
