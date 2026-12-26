use std::collections::HashMap;
use std::rc::Rc;

use betake_adapter_protocol::{Bytes, ops, types};
use betake_core::actions::{ImageBox, ImageOffset, ImagePoint, Imaging};
use betake_core::{SessionId, TabId};
use betake_image::{
    CropArea, ImageError, LookImage, LookPlan, LookScope, LooseMatch, Match, PixelBox,
    ROUND_CLEAR_LEAD, ViewBox, change_across, change_of_pixels, distinct_picks, loose_matches,
    matches_in, round_part,
};
use betake_observation::{ElementTarget, Ref};
use betake_protocol::{JsonString, Object, Value};

use crate::action_changes::{PagePoint, float, python_round};
use crate::broker::Broker;
use crate::convert::{engine_tab, engine_target};
use crate::credentials::BlindRefusal;
use crate::engine::EngineFailure;
use crate::failure::RequestFailure;
use crate::input::InputRefusal;
use crate::json::{integer, rounded, text};
use crate::modals::{Dismissal, ModalCheck, Spot};
use crate::workspace::TabLoad;

const LOOK_FRAME_LIMIT: usize = 64;
const MATCH_LIMIT: usize = 3;
const LOOK_HISTORY_LIMIT: usize = 6;
const EDGE_TOLERANCE: f64 = 1.0;
const SCROLL_TOLERANCE: f64 = 1.0;
const MEASURE_MIN_SIDE: i64 = 8;
const SCROLLED_SINCE_LOOK: &str = "the page scrolled since look; run look again";

pub type TabKey = (SessionId, TabId);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookKey {
    Page,
    Ref(Ref),
}

#[derive(Debug, Clone)]
pub struct LookFrame {
    pub target: Option<ElementTarget>,
    pub origin: PagePoint,
    pub scale: f64,
    pub scroll: PagePoint,
    pub width: i64,
    pub height: i64,
    pub scrolled: bool,
    pub base: Option<Rc<LookFrame>>,
    pub png: Bytes,
}

#[derive(Debug, Default)]
struct TabLooks {
    frames: Vec<(LookKey, Rc<LookFrame>)>,
    history: Vec<Rc<LookFrame>>,
}

#[derive(Debug)]
struct UncheckedHold {
    refs: Vec<Value>,
    look: Option<Rc<LookFrame>>,
}

#[derive(Debug, Default)]
pub struct LookFrames {
    tabs: HashMap<TabKey, TabLooks>,
    unchecked: HashMap<TabKey, UncheckedHold>,
}

impl LookFrames {
    pub fn forget(&mut self, matches: impl Fn(&TabKey) -> bool) {
        self.tabs.retain(|key, _| !matches(key));
        self.unchecked.retain(|key, _| !matches(key));
    }

    fn frame(&self, key: TabKey, look: LookKey) -> Option<Rc<LookFrame>> {
        self.tabs
            .get(&key)?
            .frames
            .iter()
            .find_map(|(kept, frame)| (*kept == look).then(|| Rc::clone(frame)))
    }

    pub fn latest(&self, key: TabKey) -> Option<Rc<LookFrame>> {
        self.tabs
            .get(&key)?
            .frames
            .last()
            .map(|(_, frame)| Rc::clone(frame))
    }

    fn remember(&mut self, key: TabKey, look: LookKey, frame: LookFrame) {
        let frame = Rc::new(frame);
        let looks = self.tabs.entry(key).or_default();
        looks.frames.retain(|(kept, _)| *kept != look);
        looks.frames.push((look, Rc::clone(&frame)));
        while looks.frames.len() > LOOK_FRAME_LIMIT {
            looks.frames.remove(0);
        }
        if look == LookKey::Page {
            looks.history.push(frame);
            let excess = looks.history.len().saturating_sub(LOOK_HISTORY_LIMIT);
            looks.history.drain(..excess);
        }
    }

    pub fn page_scrolled(&mut self, key: TabKey) {
        let Some(looks) = self.tabs.get_mut(&key) else {
            return;
        };
        for (look, frame) in &mut looks.frames {
            if *look == LookKey::Page {
                let mut scrolled = LookFrame::clone(frame);
                scrolled.scrolled = true;
                *frame = Rc::new(scrolled);
            }
        }
    }
}

fn box_list(area: PixelBox) -> Value {
    Value::Array(
        [area.x, area.y, area.width, area.height]
            .into_iter()
            .map(integer)
            .collect(),
    )
}

fn pixel_area(area: ImageBox) -> PixelBox {
    PixelBox {
        x: area.x,
        y: area.y,
        width: area.width,
        height: area.height,
    }
}

fn region_box(
    base: &LookFrame,
    origin: PagePoint,
    scale: f64,
    width: i64,
    height: i64,
) -> [i64; 4] {
    [
        python_round((origin.x - base.origin.x) / base.scale),
        python_round((origin.y - base.origin.y) / base.scale),
        python_round(width as f64 * scale / base.scale),
        python_round(height as f64 * scale / base.scale),
    ]
}

fn latest_image(frame: &LookFrame) -> String {
    let image = format!("the latest look image, {}x{}", frame.width, frame.height);
    let Some(base) = &frame.base else {
        return image;
    };
    let [x, y, width, height] =
        region_box(base, frame.origin, frame.scale, frame.width, frame.height);
    format!(
        "{image}, which shows region {x},{y},{width},{height} of the plain look; use that image's pixels, or look without --region for plain-look pixels"
    )
}

fn refused(detail: impl Into<String>) -> RequestFailure {
    InputRefusal::Look(detail.into()).into()
}

pub fn image_point(frame: &LookFrame, point: ImagePoint) -> Result<PagePoint, RequestFailure> {
    if frame.target.is_none() && (point.x >= frame.width || point.y >= frame.height) {
        return Err(refused(format!(
            "point {},{} must lie inside {}",
            point.x,
            point.y,
            latest_image(frame)
        )));
    }
    Ok(PagePoint {
        x: frame.origin.x + point.x as f64 * frame.scale,
        y: frame.origin.y + point.y as f64 * frame.scale,
    })
}

fn image_region(frame: &LookFrame, region: ImageBox) -> Result<types::Bounds, RequestFailure> {
    if region.x + region.width > frame.width || region.y + region.height > frame.height {
        return Err(refused(format!(
            "--region must lie inside the plain look image, {}x{}",
            frame.width, frame.height
        )));
    }
    bounds(
        frame.origin.x + region.x as f64 * frame.scale,
        frame.origin.y + region.y as f64 * frame.scale,
        region.width as f64 * frame.scale,
        region.height as f64 * frame.scale,
    )
}

fn pixel_box(frame: &LookFrame, area: ImageBox, name: &str) -> Result<PixelBox, RequestFailure> {
    if area.x + area.width > frame.width || area.y + area.height > frame.height {
        return Err(refused(format!(
            "{name} must lie inside {}",
            latest_image(frame)
        )));
    }
    if area.width.min(area.height) < MEASURE_MIN_SIDE {
        return Err(refused(format!(
            "{name} must be at least {MEASURE_MIN_SIDE} pixels on each side"
        )));
    }
    Ok(pixel_area(area))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageArea {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl PageArea {
    pub fn bounds(self) -> Result<types::Bounds, RequestFailure> {
        bounds(self.x, self.y, self.width, self.height)
    }
}

pub fn bounds(x: f64, y: f64, width: f64, height: f64) -> Result<types::Bounds, RequestFailure> {
    let finite = |value: f64| {
        betake_protocol::FiniteF64::new(value)
            .ok_or(RequestFailure::from(EngineFailure::Unexpected))
    };
    Ok(types::Bounds {
        x: finite(x)?,
        y: finite(y)?,
        width: finite(width)?,
        height: finite(height)?,
    })
}

pub fn engine_point(point: PagePoint) -> Result<types::Point, RequestFailure> {
    let finite = |value: f64| {
        betake_protocol::FiniteF64::new(value)
            .ok_or(RequestFailure::from(EngineFailure::Unexpected))
    };
    Ok(types::Point {
        x: finite(point.x)?,
        y: finite(point.y)?,
    })
}

fn page_area(frame: &LookFrame, area: PixelBox) -> PageArea {
    PageArea {
        x: frame.origin.x + area.x as f64 * frame.scale,
        y: frame.origin.y + area.y as f64 * frame.scale,
        width: area.width as f64 * frame.scale,
        height: area.height as f64 * frame.scale,
    }
}

fn shown_area(frame: &LookFrame, area: PageArea) -> Option<CropArea> {
    let x = (area.x - frame.origin.x) / frame.scale;
    let y = (area.y - frame.origin.y) / frame.scale;
    let (width, height) = (area.width / frame.scale, area.height / frame.scale);
    if x < -EDGE_TOLERANCE
        || y < -EDGE_TOLERANCE
        || x + width > frame.width as f64 + EDGE_TOLERANCE
        || y + height > frame.height as f64 + EDGE_TOLERANCE
    {
        return None;
    }
    Some(CropArea {
        left: x,
        top: y,
        width,
        height,
    })
}

pub fn page_offset(scale: f64, by: ImageOffset) -> (PagePoint, bool) {
    let whole = |step: i64| {
        if step == 0 {
            return 0.0;
        }
        let size = python_round((step as f64 * scale).abs()).max(1) as f64;
        size.copysign(step as f64)
    };
    let nudged = [by.x, by.y]
        .into_iter()
        .any(|step| step != 0 && (step as f64 * scale).abs() < 1.0);
    (
        PagePoint {
            x: whole(by.x),
            y: whole(by.y),
        },
        nudged,
    )
}

pub fn whole(point: PagePoint) -> PagePoint {
    PagePoint {
        x: point.x.round_ties_even(),
        y: point.y.round_ties_even(),
    }
}

pub fn change_fields(change: &betake_image::Change, page_pixels_per_pixel: f64) -> Object {
    let mut fields = Object::new();
    fields.insert(
        "moved",
        Value::Array(vec![
            float(rounded(change.dx / page_pixels_per_pixel, 1)),
            float(rounded(change.dy / page_pixels_per_pixel, 1)),
        ]),
    );
    fields.insert("move_score", float(rounded(change.shift_score, 2)));
    fields.insert("turned", float(rounded(change.degrees, 1)));
    fields.insert("turn_score", float(rounded(change.turn_score, 2)));
    fields
}

fn match_fields(found: &Match) -> Object {
    let mut fields = Object::new();
    fields.insert("box", box_list(found.bounds));
    fields.insert("score", float(rounded(found.score, 2)));
    fields
}

fn loose_fields(found: &LooseMatch) -> Object {
    let mut fields = Object::new();
    fields.insert("box", box_list(found.bounds));
    fields.insert("score", float(rounded(found.score, 2)));
    fields.insert("standout", float(rounded(found.standout, 1)));
    fields.insert("turned", integer(python_round(found.degrees)));
    fields.insert("scale", float(rounded(found.scale, 2)));
    fields
}

fn image_failure(_: ImageError) -> RequestFailure {
    EngineFailure::Unexpected.into()
}

fn view_box(found: &types::Bounds) -> ViewBox {
    ViewBox {
        x: found.x.get(),
        y: found.y.get(),
        width: found.width.get(),
        height: found.height.get(),
    }
}

fn blacked_out(mut view: types::View) -> Result<types::View, RequestFailure> {
    let filled: Vec<ViewBox> = view.redactions.iter().map(view_box).collect();
    if filled.is_empty() {
        return Ok(view);
    }
    let malformed = || RequestFailure::from(EngineFailure::Unexpected);
    let width = u32::try_from(view.width).map_err(|_| malformed())?;
    let height = u32::try_from(view.height).map_err(|_| malformed())?;
    let covered =
        betake_image::black_out(&view.png, width, height, &filled).map_err(image_failure)?;
    view.png = Bytes::from(covered);
    Ok(view)
}

fn engine_view(view: types::View) -> Result<betake_image::View, RequestFailure> {
    let malformed = || RequestFailure::from(EngineFailure::Unexpected);
    let clickables = view
        .clickables
        .iter()
        .map(|clickable| {
            crate::convert::observed_target(clickable.target.clone()).map(|target| {
                betake_image::Clickable {
                    target,
                    bounds: view_box(&clickable.r#box),
                    name: clickable.name.clone(),
                }
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(malformed)?;
    Ok(betake_image::View {
        image: view.png.to_vec(),
        width: u32::try_from(view.width).map_err(|_| malformed())?,
        height: u32::try_from(view.height).map_err(|_| malformed())?,
        marks: view
            .marks
            .iter()
            .map(|mark| mark.as_ref().map(view_box))
            .collect(),
        clickables,
        origin: betake_image::Point {
            x: view.origin.x.get(),
            y: view.origin.y.get(),
        },
        scroll: betake_image::Point {
            x: view.scroll.x.get(),
            y: view.scroll.y.get(),
        },
        media: view
            .media
            .iter()
            .map(|mark| mark.as_ref().map(view_box))
            .collect(),
    })
}

fn frame_of(
    image: &LookImage,
    target: Option<ElementTarget>,
    page: bool,
    base: Option<Rc<LookFrame>>,
) -> LookFrame {
    LookFrame {
        target,
        origin: PagePoint {
            x: image.origin.x,
            y: image.origin.y,
        },
        scale: image.page_pixels_per_pixel,
        scroll: PagePoint {
            x: image.scroll.x,
            y: image.scroll.y,
        },
        width: i64::from(image.width),
        height: i64::from(image.height),
        scrolled: false,
        base,
        png: if page {
            Bytes::from(image.png.clone())
        } else {
            Bytes::new()
        },
    }
}

struct Region {
    asked: Option<ImageBox>,
    from: Option<Rc<LookFrame>>,
}

impl Broker {
    pub fn page_look_scrolled(&self, key: TabKey) {
        self.look_frames.borrow_mut().page_scrolled(key);
    }

    pub fn latest_look_scale(&self, key: TabKey) -> f64 {
        self.look_frames
            .borrow()
            .latest(key)
            .map_or(1.0, |frame| frame.scale)
    }

    pub fn page_look_place(&self, key: TabKey) -> (Option<f64>, betake_core::inputs::Point) {
        match self.look_frames.borrow().frame(key, LookKey::Page) {
            Some(frame) => (Some(frame.scale), frame.origin),
            None => (None, PagePoint { x: 0.0, y: 0.0 }),
        }
    }

    pub fn look_frame(
        &self,
        key: TabKey,
        reference: Option<Ref>,
        target: Option<&ElementTarget>,
    ) -> Result<Rc<LookFrame>, RequestFailure> {
        let look = reference.map_or(LookKey::Page, LookKey::Ref);
        let frame = self.look_frames.borrow().frame(key, look);
        if let Some(frame) = frame
            && frame.target.as_ref() == target
        {
            if frame.scrolled {
                return Err(refused(SCROLLED_SINCE_LOOK));
            }
            return Ok(frame);
        }
        Err(refused(match reference {
            None => {
                "points without a ref are in pixels of the page's look; run look first".to_owned()
            }
            Some(reference) => format!(
                "points for {reference} are in pixels of its look; run look {reference} first"
            ),
        }))
    }

    pub fn offset_frame(
        &self,
        key: TabKey,
        reference: Ref,
        target: &ElementTarget,
    ) -> Result<Rc<LookFrame>, RequestFailure> {
        let frames = self.look_frames.borrow();
        let latest = frames.tabs.get(&key).and_then(|looks| {
            looks.frames.iter().rev().find_map(|(look, frame)| {
                (*look == LookKey::Page
                    || (*look == LookKey::Ref(reference) && frame.target.as_ref() == Some(target)))
                .then(|| Rc::clone(frame))
            })
        });
        latest.ok_or_else(|| {
            refused(format!(
                "--by for {reference} is in pixels of the latest look of the page or {reference}; run look first"
            ))
        })
    }

    pub fn with_unchecked_release(
        &self,
        key: TabKey,
        held: bool,
        report: Object,
        releasing: bool,
    ) -> Object {
        let mut frames = self.look_frames.borrow_mut();
        let unchecked = frames.unchecked.remove(&key);
        let lagged: Vec<Value> = match report.get("out_of_step") {
            Some(Value::Array(rows)) => rows
                .iter()
                .filter_map(|row| match row {
                    Value::Object(row) => row.get("ref").cloned(),
                    Value::Null
                    | Value::Bool(_)
                    | Value::Integer(_)
                    | Value::Float(_)
                    | Value::String(_)
                    | Value::Array(_) => None,
                })
                .collect(),
            Some(_) | None => Vec::new(),
        };
        if !lagged.is_empty() && held {
            let look = frames.latest(key);
            frames
                .unchecked
                .insert(key, UncheckedHold { refs: lagged, look });
        } else if releasing
            && let Some(unchecked) = unchecked
            && match (&unchecked.look, frames.latest(key)) {
                (Some(kept), Some(latest)) => Rc::ptr_eq(kept, &latest),
                (None, None) => true,
                (Some(_), None) | (None, Some(_)) => false,
            }
        {
            let mut report = report;
            report.insert("released_out_of_step", Value::Array(unchecked.refs));
            return report;
        }
        report
    }

    pub async fn capture_pixels(
        &self,
        spot: Spot<'_>,
        area: types::Bounds,
    ) -> Result<Option<Bytes>, RequestFailure> {
        Ok(self
            .spot_call(
                spot,
                ops::CapturePixels {
                    tab_id: engine_tab(spot.tab),
                    r#box: area,
                },
            )
            .await?)
    }

    pub async fn measuring(
        &self,
        spot: Spot<'_>,
        measure: Option<ImageBox>,
    ) -> Result<Option<(types::Bounds, f64, Bytes)>, RequestFailure> {
        let Some(measure) = measure else {
            return Ok(None);
        };
        let frame = self.look_frame((spot.session, spot.tab), None, None)?;
        let area = page_area(&frame, pixel_box(&frame, measure, "--measure")?).bounds()?;
        let before = self.capture_pixels(spot, area.clone()).await?;
        Ok(before.map(|before| (area, frame.scale, before)))
    }

    pub async fn measured(
        &self,
        spot: Spot<'_>,
        measure: ImageBox,
        (area, scale, before): (types::Bounds, f64, Bytes),
    ) -> Result<Option<Object>, RequestFailure> {
        let Some(after) = self.capture_pixels(spot, area).await? else {
            return Ok(None);
        };
        let change = self
            .clock
            .off_reactor(move || change_of_pixels(&before, &after))
            .await
            .ok_or(EngineFailure::Unexpected)?
            .map_err(image_failure)?;
        let Some(change) = change else {
            return Ok(None);
        };
        let mut measured = Object::new();
        measured.insert("box", measure.to_value());
        for (key, value) in change_fields(&change, scale).iter() {
            measured.insert(key.clone(), value.clone());
        }
        Ok(Some(measured))
    }

    async fn look_at(
        &self,
        spot: Spot<'_>,
        target: Option<&ElementTarget>,
        target_ref: Option<Ref>,
        region: Option<types::Bounds>,
    ) -> Result<LookImage, RequestFailure> {
        let survey = match self.spot_survey(spot, target).await {
            Ok(survey) => Some(survey),
            Err(RequestFailure::Observation(_)) => None,
            Err(failure) => return Err(failure),
        };
        let plan = LookPlan::from_survey(survey.as_ref().map(|survey| survey.page()));
        let marks = crate::convert::engine_targets(&plan.mark_targets())
            .ok_or(EngineFailure::Unexpected)?;
        let redact_targets = self.secrets.borrow().filled_in(spot.tab);
        let media = crate::convert::engine_targets(&plan.media_targets())
            .ok_or(EngineFailure::Unexpected)?;
        let engine = match target {
            Some(target) => Some(engine_target(target).ok_or(EngineFailure::Unexpected)?),
            None => None,
        };
        let scope = match (target.is_some(), region.is_some()) {
            (false, false) => LookScope::Page,
            (false, true) => LookScope::Region,
            (true, false) => LookScope::Element { target_ref },
            (true, true) => LookScope::ElementRegion { target_ref },
        };
        let view = self
            .spot_call(
                spot,
                ops::CaptureView {
                    tab_id: engine_tab(spot.tab),
                    target: engine,
                    marks,
                    media,
                    region,
                    redact_targets,
                },
            )
            .await?;
        let captured = plan
            .after_capture(engine_view(blacked_out(view)?)?, scope)
            .map_err(image_failure)?;
        let refs = match &survey {
            Some(survey) if captured.needs_attach() => {
                let acting = self.acting(spot.session);
                let at = self.at_now(spot.session, spot.link, &acting);
                let held = self
                    .held(at, survey.document(), &captured.attach_targets())
                    .await?;
                self.with_refs(spot.session, |refs| {
                    refs.attach(
                        survey,
                        captured.attach_elements(),
                        &held,
                        captured.supersede(),
                    )
                })
                .map_err(|_| EngineFailure::Unexpected)?
            }
            Some(_) | None => Vec::new(),
        };
        let requested = match (target, target_ref) {
            (Some(_), Some(reference)) => self.with_refs(spot.session, |refs| {
                refs.descriptor(spot.tab, reference)
                    .cloned()
                    .map(|descriptor| (reference, descriptor))
            }),
            (Some(_) | None, None) | (None, Some(_)) => None,
        };
        self.clock
            .off_reactor(move || captured.finish(&refs, requested))
            .await
            .ok_or(EngineFailure::Unexpected)?
            .map_err(image_failure)
    }

    fn region_in(
        &self,
        key: TabKey,
        region: &mut Region,
        reference: Option<Ref>,
        target: Option<&ElementTarget>,
    ) -> Result<Option<types::Bounds>, RequestFailure> {
        let Some(asked) = region.asked else {
            return Ok(None);
        };
        let from = match &region.from {
            Some(from) => Rc::clone(from),
            None => {
                let latest = self.look_frame(key, reference, target)?;
                let from = latest.base.clone().unwrap_or(latest);
                region.from = Some(Rc::clone(&from));
                from
            }
        };
        image_region(&from, asked).map(Some)
    }

    async fn look_once(
        &self,
        spot: Spot<'_>,
        reference: Option<&JsonString>,
        region: &mut Region,
    ) -> Result<(LookImage, Option<Ref>), RequestFailure> {
        let key = (spot.session, spot.tab);
        let acting = self.acting(spot.session);
        let at = self.at_now(spot.session, spot.link, &acting);
        let Some(reference) = reference else {
            let asked = self.region_in(key, region, None, None)?;
            let image = self.look_at(spot, None, None, asked).await?;
            if let Some(from) = &region.from
                && ((image.scroll.x - from.scroll.x).abs() > SCROLL_TOLERANCE
                    || (image.scroll.y - from.scroll.y).abs() > SCROLL_TOLERANCE)
            {
                return Err(refused(SCROLLED_SINCE_LOOK));
            }
            let frame = frame_of(&image, None, true, region.from.clone());
            self.look_frames
                .borrow_mut()
                .remember(key, LookKey::Page, frame);
            return Ok((image, None));
        };
        let parsed = reference.to_utf8().and_then(|text| Ref::parse(&text).ok());
        let region_cell = std::cell::RefCell::new(std::mem::replace(
            region,
            Region {
                asked: None,
                from: None,
            },
        ));
        let looked = self
            .run_scoped_ref(at, spot.tab, reference, |target| {
                let region_cell = &region_cell;
                async move {
                    let asked = {
                        let mut region = region_cell.borrow_mut();
                        self.region_in(key, &mut region, parsed, Some(&target))?
                    };
                    let image = self.look_at(spot, Some(&target), parsed, asked).await?;
                    if let Some(parsed) = parsed {
                        let base = region_cell.borrow().from.clone();
                        let frame = frame_of(&image, Some(target), false, base);
                        self.look_frames
                            .borrow_mut()
                            .remember(key, LookKey::Ref(parsed), frame);
                    }
                    Ok(image)
                }
            })
            .await;
        *region = region_cell.into_inner();
        looked.map(|image| (image, parsed))
    }

    fn store_look(
        &self,
        session: SessionId,
        image: &LookImage,
        reference: Option<&JsonString>,
        region_of: Option<&LookFrame>,
    ) -> Result<Object, RequestFailure> {
        let now = self.store_wall();
        let mut stores = self.stores.borrow_mut();
        let Some(kept) = stores.looks.as_mut() else {
            return Err(InputRefusal::ImageStorage.into());
        };
        let id = match kept.write(session, &image.png, crate::capture::random_ids(), (), now) {
            Ok(id) => id,
            Err(_) => {
                stores.looks = None;
                return Err(InputRefusal::ImageStorage.into());
            }
        };
        let path = kept.path_of(session, &id, &()).display().to_string();
        drop(stores);
        self.artifacts_stored();
        let mut result = Object::new();
        result.insert("path", text(path));
        result.insert("width", integer(i64::from(image.width)));
        result.insert("height", integer(i64::from(image.height)));
        result.insert("zoom", float(rounded(1.0 / image.page_pixels_per_pixel, 2)));
        if let Some(reference) = reference {
            result.insert("ref", Value::String(reference.clone()));
        }
        if let Some(base) = region_of {
            let origin = PagePoint {
                x: image.origin.x,
                y: image.origin.y,
            };
            let area = region_box(
                base,
                origin,
                image.page_pixels_per_pixel,
                i64::from(image.width),
                i64::from(image.height),
            );
            result.insert(
                "region",
                Value::Array(area.into_iter().map(integer).collect()),
            );
            result.insert(
                "enlarged",
                float(rounded(base.scale / image.page_pixels_per_pixel, 2)),
            );
        }
        result.insert(
            "refs",
            Value::Array(
                image
                    .refs
                    .iter()
                    .map(|listed| {
                        let mut entry = Object::new();
                        entry.insert("ref", text(listed.reference.to_string()));
                        entry.insert("role", text(listed.role.as_str()));
                        entry.insert("name", listed.name.as_deref().map_or(Value::Null, text));
                        entry.insert(
                            "box",
                            Value::Array(
                                [
                                    listed.bounds.x,
                                    listed.bounds.y,
                                    listed.bounds.width,
                                    listed.bounds.height,
                                ]
                                .into_iter()
                                .map(|side| integer(python_round(side)))
                                .collect(),
                            ),
                        );
                        Value::Object(entry)
                    })
                    .collect(),
            ),
        );
        Ok(result)
    }

    pub async fn page_image(
        self: &Rc<Self>,
        session: SessionId,
        tab: Option<&JsonString>,
        imaging: &Imaging,
        link: &crate::adapter_client::EngineLink,
    ) -> Result<Object, RequestFailure> {
        let deadline = self.current_deadline(session);
        let shown = self
            .resolve(session, tab, TabLoad::Restored, link, deadline.as_ref())
            .await?;
        if self.secrets.borrow().is_pixel_redacted(shown.id) {
            return Err(BlindRefusal::RevealedPixels.into());
        }
        let spot = Spot {
            session,
            tab: shown.id,
            link,
        };
        let key = (session, shown.id);
        match imaging {
            Imaging::Look { reference, region } => {
                self.page_look(spot, reference.as_ref(), *region).await
            }
            Imaging::Match {
                boxes,
                within,
                loose,
            } => self.page_match(key, boxes, *within, *loose).await,
            Imaging::Orient { area } => self.page_orient(key, *area).await,
            Imaging::Measure { area } => self.page_measure(key, *area).await,
        }
    }

    async fn page_look(
        &self,
        spot: Spot<'_>,
        reference: Option<&JsonString>,
        region: Option<ImageBox>,
    ) -> Result<Object, RequestFailure> {
        let mut modals = self.check_modals(spot, Dismissal::Dismiss, None).await?;
        let mut region = Region {
            asked: region,
            from: None,
        };
        let (mut image, _) = self.look_once(spot, reference, &mut region).await?;
        if modals.open.is_none() {
            let late = self.check_modals(spot, Dismissal::Dismiss, None).await?;
            if !late.dismissed.is_empty() {
                (image, _) = self.look_once(spot, reference, &mut region).await?;
            }
            let mut dismissed = std::mem::take(&mut modals.dismissed);
            dismissed.extend(late.dismissed);
            modals = ModalCheck {
                open: late.open,
                dismissed,
                holding: None,
            };
        }
        let mut result =
            self.store_look(spot.session, &image, reference, region.from.as_deref())?;
        for (key, value) in self.modal_notice(spot, &modals).await?.iter() {
            result.insert(key.clone(), value.clone());
        }
        Ok(result)
    }

    async fn page_match(
        &self,
        key: TabKey,
        boxes: &[ImageBox],
        within: Option<ImageBox>,
        loose: bool,
    ) -> Result<Object, RequestFailure> {
        let frame = self.look_frame(key, None, None)?;
        let templates = boxes
            .iter()
            .map(|area| pixel_box(&frame, *area, "each box"))
            .collect::<Result<Vec<_>, _>>()?;
        let area = match within {
            None => PixelBox {
                x: 0,
                y: 0,
                width: frame.width,
                height: frame.height,
            },
            Some(within) => pixel_box(&frame, within, "--in")?,
        };
        if !loose
            && templates
                .iter()
                .any(|template| area.width < template.width || area.height < template.height)
        {
            return Err(refused("--in must be at least as large as each box"));
        }
        let png = frame.png.clone();
        let kept = templates.clone();
        let rows: Vec<(PixelBox, Vec<Object>)>;
        let picks: Option<Vec<usize>>;
        if loose {
            let ranked = self
                .clock
                .off_reactor(move || loose_matches(&png, &kept, area, MATCH_LIMIT))
                .await
                .ok_or(EngineFailure::Unexpected)?
                .map_err(image_failure)?;
            picks = (templates.len() > 1)
                .then(|| distinct_picks(&ranked))
                .flatten();
            rows = templates
                .iter()
                .zip(&ranked)
                .map(|(template, matches)| (*template, matches.iter().map(loose_fields).collect()))
                .collect();
        } else {
            let mut ranked: Vec<Vec<Match>> = Vec::with_capacity(templates.len());
            for template in &templates {
                let png = png.clone();
                let template = *template;
                ranked.push(
                    self.clock
                        .off_reactor(move || matches_in(&png, template, area, MATCH_LIMIT))
                        .await
                        .ok_or(EngineFailure::Unexpected)?
                        .map_err(image_failure)?,
                );
            }
            picks = (templates.len() > 1)
                .then(|| distinct_picks(&ranked))
                .flatten();
            rows = templates
                .iter()
                .zip(&ranked)
                .map(|(template, matches)| (*template, matches.iter().map(match_fields).collect()))
                .collect();
        }
        let mut result = Object::new();
        result.insert(
            "templates",
            Value::Array(
                rows.into_iter()
                    .map(|(template, matches)| {
                        let mut entry = Object::new();
                        entry.insert("box", box_list(template));
                        entry.insert(
                            "matches",
                            Value::Array(matches.into_iter().map(Value::Object).collect()),
                        );
                        Value::Object(entry)
                    })
                    .collect(),
            ),
        );
        if let Some(picks) = picks {
            result.insert(
                "picks",
                Value::Array(
                    picks
                        .into_iter()
                        .map(|pick| integer(i64::try_from(pick).unwrap_or(i64::MAX)))
                        .collect(),
                ),
            );
        }
        Ok(result)
    }

    async fn page_orient(&self, key: TabKey, area: ImageBox) -> Result<Object, RequestFailure> {
        let frame = self.look_frame(key, None, None)?;
        let area = pixel_box(&frame, area, "the box")?;
        let png = frame.png.clone();
        let part = self
            .clock
            .off_reactor(move || round_part(&png, area, MATCH_LIMIT))
            .await
            .ok_or(EngineFailure::Unexpected)?
            .map_err(image_failure)?;
        let mut result = Object::new();
        result.insert(
            "centre",
            Value::Array(vec![
                integer(python_round(part.x)),
                integer(python_round(part.y)),
            ]),
        );
        result.insert("radius", integer(python_round(part.radius)));
        result.insert(
            "turns",
            Value::Array(
                part.turns
                    .iter()
                    .map(|turn| {
                        let mut entry = Object::new();
                        entry.insert("turned", integer(python_round(turn.degrees)));
                        entry.insert("score", float(rounded(turn.score, 2)));
                        Value::Object(entry)
                    })
                    .collect(),
            ),
        );
        if !part.turns.is_empty() {
            result.insert("lead", float(rounded(part.lead, 2)));
            result.insert("stands_out", Value::Bool(part.lead >= ROUND_CLEAR_LEAD));
        }
        Ok(result)
    }

    async fn page_measure(&self, key: TabKey, area: ImageBox) -> Result<Object, RequestFailure> {
        let latest = self.look_frame(key, None, None)?;
        let area = pixel_box(&latest, area, "the box")?;
        let (earlier, shown) = self.earlier_look(key, &latest, page_area(&latest, area))?;
        let (before, after) = (earlier.png.clone(), latest.png.clone());
        let size = (
            u32::try_from(area.width).map_err(|_| EngineFailure::Unexpected)?,
            u32::try_from(area.height).map_err(|_| EngineFailure::Unexpected)?,
        );
        let crop = CropArea {
            left: area.x as f64,
            top: area.y as f64,
            width: area.width as f64,
            height: area.height as f64,
        };
        let change = self
            .clock
            .off_reactor(move || change_across((&before, shown), (&after, crop), size))
            .await
            .ok_or(EngineFailure::Unexpected)?
            .map_err(image_failure)?;
        let mut result = Object::new();
        result.insert("box", box_list(area));
        for (key, value) in change_fields(&change, 1.0).iter() {
            result.insert(key.clone(), value.clone());
        }
        Ok(result)
    }

    fn earlier_look(
        &self,
        key: TabKey,
        latest: &Rc<LookFrame>,
        area: PageArea,
    ) -> Result<(Rc<LookFrame>, CropArea), RequestFailure> {
        let frames = self.look_frames.borrow();
        let history = frames
            .tabs
            .get(&key)
            .map_or(&[][..], |looks| &looks.history[..]);
        for frame in history.iter().rev() {
            if Rc::ptr_eq(frame, latest) || frame.png.is_empty() {
                continue;
            }
            if let Some(shown) = shown_area(frame, area)
                && (frame.scroll.x - latest.scroll.x).abs() <= SCROLL_TOLERANCE
                && (frame.scroll.y - latest.scroll.y).abs() <= SCROLL_TOLERANCE
            {
                return Ok((Rc::clone(frame), shown));
            }
        }
        Err(refused(
            "measure compares the latest look with an earlier look of the page that shows the whole box; look before and after the change",
        ))
    }
}
