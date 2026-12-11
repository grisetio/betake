use std::collections::HashSet;

use betake_adapter_protocol::types::{AdapterError, Bounds, Clickable, ErrorCode, View};
use betake_adapter_protocol::{Bytes, ElementTarget};
use betake_core::python::base64::{Alphabet, b64decode_strict};
use betake_page::region_zoom;

use super::area::{
    Area, Offset, PAGE_ORIGIN, VIEWPORT_ORIGIN, area_of, element_box, intersect, pixel_aligned,
    scroll_point, viewport_box,
};
use super::fault::{Fault, Step, detached, refused};
use super::rendered::scoped_all;
use super::reply::{field, int, is_true, list, mapping, number, object, target, text};
use super::run::by_frame;
use super::target::{TOP_FRAME, Target, Tokens, markers, optional_marker, scoped};
use super::viewer::viewer_frame;
use super::{Host, Page};
use crate::scripts::{
    BOX_SOURCE, CLICKABLES_SOURCE, FRAME_BOXES_SOURCE, LOOK_SETTLE_SCRIPT, SAME_ELEMENT_SCRIPT,
    SAVEABLE_MEDIA_SCRIPT, SCALE_SOURCE, SCROLL_SCRIPT, UNCOVERED_SCRIPT, VIEWPORT_SCRIPT,
};
use crate::wire::command::{Command, Rect};
use crate::wire::json::{Finite, Json, Object};

pub const CSS_PIXEL_SCALE: f64 = 1.0;
pub const LOOK_CLICKABLE_LIMIT: usize = 60;
pub const LOOK_FRAME_LIMIT: usize = 16;
pub const CLICKABLE_SCAN_BUDGET: u64 = 20000;
pub const MIN_MARK_SIDE: f64 = 4.0;
pub const LOOK_SETTLE_MS: u64 = 1500;
pub const LOOK_QUIET_MS: u64 = 120;

fn no_visible_area(what: &str) -> Fault {
    refused(
        ErrorCode::NotFound,
        &format!("the {what} has no visible area"),
    )
}

fn rounded_side(side: f64) -> i64 {
    (side.round_ties_even() as i64).max(1)
}

fn wire_finite(value: f64) -> Step<Finite> {
    Finite::new(value).ok_or(Fault::Malformed)
}

struct Clickables {
    found: Vec<Clickable>,
    absorbed: Vec<i64>,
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

impl<H: Host> Page<'_, H> {
    async fn device_scale(&mut self) -> Step<f64> {
        let scale = self.run(TOP_FRAME, SCALE_SOURCE, Json::Null, None).await?;
        number(&scale)
            .filter(|scale| *scale > 0.0)
            .ok_or(Fault::Malformed)
    }

    pub(crate) async fn image(&mut self, area: Area, scale: Option<f64>) -> Step<Bytes> {
        let scale = match scale {
            Some(scale) => scale,
            None => self.device_scale().await?,
        };
        let captured = self
            .call(Command::PageImage {
                tab: self.tab.clone(),
                rect: Rect {
                    x: wire_finite(area.x)?,
                    y: wire_finite(area.y)?,
                    width: wire_finite(area.width)?,
                    height: wire_finite(area.height)?,
                },
                scale: wire_finite(scale)?,
            })
            .await?;
        let png = object(&captured)
            .and_then(|captured| text(field(captured, "png")))
            .ok_or(Fault::Malformed)?;
        b64decode_strict(png, Alphabet::Standard)
            .map(Bytes::from)
            .ok_or(Fault::Malformed)
    }

    async fn region_scale(&mut self, area: Area) -> Step<f64> {
        let device = self.device_scale().await?;
        let zoom = region_zoom(area.width, area.height);
        Ok(if zoom > device { zoom } else { device })
    }

    async fn uncovered_box(&mut self, target: &Target, area: Area) -> Step<Option<Area>> {
        let found = match self.uncovered_area(target, area).await {
            Ok(found) => found,
            Err(fault) if fault.passes() => return Err(fault),
            Err(_) => return Ok(None),
        };
        Ok(found
            .filter(|found| found.width.min(found.height) >= MIN_MARK_SIDE)
            .map(|found| found.within(area)))
    }

    async fn redaction_box(&mut self, target: &Target, area: Area) -> Step<Option<Area>> {
        let whole = Some(area.within(area));
        let found = match self
            .run(target.frame(), BOX_SOURCE, Json::Null, Some(target))
            .await
        {
            Ok(found) => found,
            Err(Fault::Stale | Fault::Gone) => return Ok(None),
            Err(fault) if fault.passes() => return Err(fault),
            Err(_) => return Ok(whole),
        };
        if found.is_null() {
            return Ok(None);
        }
        let Some(local) = element_box(&found) else {
            return Ok(whole);
        };
        Ok(match self.frame_offset(target.frame()).await {
            Ok(Some(offset)) => {
                intersect(Some(local.shifted(offset)), area).map(|found| found.within(area))
            }
            Ok(None) => whole,
            Err(fault) if fault.passes() => return Err(fault),
            Err(_) => whole,
        })
    }

    async fn uncovered_area(&mut self, target: &Target, area: Area) -> Step<Option<Area>> {
        let uncovered = self
            .run(target.frame(), UNCOVERED_SCRIPT, Json::Null, Some(target))
            .await?;
        if !is_true(&uncovered) {
            return Ok(None);
        }
        Ok(intersect(self.bounding_box(target).await?, area))
    }

    async fn clickables(
        &mut self,
        frame: i64,
        area: Area,
        marks: &[&Target],
        root: Option<&Target>,
        limit: usize,
        tokens: &mut Tokens,
    ) -> Step<Clickables> {
        let arg: Json = Object::new()
            .with("marks", markers(marks.iter().copied()))
            .with("limit", u64::try_from(limit).unwrap_or(u64::MAX))
            .with("budget", CLICKABLE_SCAN_BUDGET)
            .with("root", optional_marker(root))
            .into();
        let found = self.run(frame, CLICKABLES_SOURCE, arg, None).await?;
        let invalid = || {
            refused(
                ErrorCode::ObservationFailed,
                "the browser returned invalid clickable elements",
            )
        };
        let payload = mapping(&found);
        let elements = payload.and_then(|payload| list(field(payload, "found")));
        let described = payload.and_then(|payload| mapping(field(payload, "described")));
        let details = described.and_then(|described| list(field(described, "details")));
        let absorbed = described.and_then(|described| list(field(described, "absorbed")));
        let (Some(elements), Some(details), Some(absorbed)) = (elements, details, absorbed) else {
            return Err(invalid());
        };
        if details.len() != elements.len() {
            return Err(invalid());
        }
        let absorbed = absorbed
            .iter()
            .map(int)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(invalid)?;
        let offset = if frame == TOP_FRAME {
            PAGE_ORIGIN
        } else {
            match self.frame_offset(frame).await? {
                Some(offset) => offset,
                None => {
                    return Ok(Clickables {
                        found: Vec::new(),
                        absorbed: Vec::new(),
                    });
                }
            }
        };
        let mut clickables = Vec::new();
        for (element, detail) in elements.iter().zip(details) {
            let Some(element) = target(element, frame) else {
                continue;
            };
            let Some(fields) = list(detail).filter(|fields| fields.len() == 5) else {
                continue;
            };
            let Some(local) = fields.get(..4).and_then(area_of) else {
                continue;
            };
            let Some(shown) = intersect(Some(local.shifted(offset)), area) else {
                continue;
            };
            let name = fields
                .get(4)
                .and_then(text)
                .filter(|name| !name.is_empty())
                .map(str::to_owned);
            clickables.push(Clickable {
                target: tokens.token(&element)?,
                r#box: shown.within(area).bounds()?,
                name,
            });
        }
        Ok(Clickables {
            found: clickables,
            absorbed,
        })
    }

    async fn frames_within(&mut self, area: Area) -> Step<Vec<i64>> {
        let mut frames = Vec::new();
        let mut pending: Vec<(i64, Offset)> = vec![(TOP_FRAME, PAGE_ORIGIN)];
        while !pending.is_empty() && frames.len() < LOOK_FRAME_LIMIT {
            let (frame, offset) = pending.remove(0);
            let holders = match self.run(frame, FRAME_BOXES_SOURCE, Json::Null, None).await {
                Ok(holders) => holders,
                Err(fault) if fault.passes() => return Err(fault),
                Err(_) => continue,
            };
            for holder in list(&holders).unwrap_or_default() {
                if frames.len() >= LOOK_FRAME_LIMIT {
                    break;
                }
                let Some([child, sides @ ..]) = list(holder).filter(|holder| holder.len() == 5)
                else {
                    continue;
                };
                let (Some(child), Some(local)) = (int(child), area_of(sides)) else {
                    continue;
                };
                if intersect(Some(local.shifted(offset)), area).is_none() {
                    continue;
                }
                let Some(child_offset) = self.frame_offset(child).await? else {
                    continue;
                };
                frames.push(child);
                pending.push((child, child_offset));
            }
        }
        Ok(frames)
    }

    async fn saveable_media(
        &mut self,
        media: &[Target],
        controls: &[Target],
        root: Option<&Target>,
    ) -> Step<Vec<bool>> {
        let mut saveable = vec![false; media.len()];
        let listed: Vec<Option<Target>> = media.iter().cloned().map(Some).collect();
        for (frame, indices) in by_frame(&listed) {
            let arg: Json = Object::new()
                .with(
                    "media",
                    markers(indices.iter().filter_map(|index| media.get(*index))),
                )
                .with(
                    "controls",
                    markers(controls.iter().filter(|control| control.frame() == frame)),
                )
                .with(
                    "root",
                    optional_marker(root.filter(|root| root.frame() == frame)),
                )
                .into();
            let found = match self.run(frame, SAVEABLE_MEDIA_SCRIPT, arg, None).await {
                Ok(found) => found,
                Err(fault) if fault.passes() => return Err(fault),
                Err(_) => continue,
            };
            let Some(found) = list(&found).filter(|found| found.len() == indices.len()) else {
                continue;
            };
            for (index, shown) in indices.iter().zip(found) {
                if let Some(slot) = saveable.get_mut(*index) {
                    *slot = is_true(shown);
                }
            }
        }
        Ok(saveable)
    }

    async fn viewer_view(
        &mut self,
        region: Option<Area>,
        marks: usize,
        media: usize,
    ) -> Step<View> {
        let reply = self
            .call(Command::ViewerView {
                tab: self.tab.clone(),
            })
            .await?;
        let frame = viewer_frame(&reply)?;
        let mut area = frame.viewport;
        let mut scale = frame.scale;
        if let Some(region) = region {
            area = intersect(Some(pixel_aligned(frame.viewport, region)), frame.viewport)
                .ok_or_else(|| no_visible_area("region"))?;
            let zoom = region_zoom(area.width, area.height);
            if zoom > scale {
                scale = zoom;
            }
        }
        Ok(View {
            png: self.image(area, Some(scale)).await?,
            width: rounded_side(area.width),
            height: rounded_side(area.height),
            marks: vec![None; marks],
            clickables: Vec::new(),
            origin: Offset {
                x: area.x - frame.viewport.x,
                y: area.y - frame.viewport.y,
            }
            .point()?,
            scroll: frame.scroll.point()?,
            media: vec![None; media],
            redactions: Vec::new(),
        })
    }

    pub async fn capture_view(
        &mut self,
        target: Option<&ElementTarget>,
        marks: &[ElementTarget],
        media: &[ElementTarget],
        region: Option<&Bounds>,
        redact: &[ElementTarget],
    ) -> Result<View, AdapterError> {
        let scoped_target = match target {
            Some(token) => Some(
                scoped(token)
                    .ok_or_else(detached)
                    .map_err(Fault::into_error)?,
            ),
            None => None,
        };
        let marks = scoped_all(marks).map_err(Fault::into_error)?;
        let media = scoped_all(media).map_err(Fault::into_error)?;
        let redact = scoped_all(redact).map_err(Fault::into_error)?;
        let region = region.map(Area::from_bounds);
        match self
            .viewed(scoped_target.as_ref(), &marks, &media, &redact, region)
            .await
        {
            Ok(view) => Ok(view),
            Err(Fault::Viewer) if scoped_target.is_none() => self
                .viewer_view(region, marks.len(), media.len())
                .await
                .map_err(Fault::into_error),
            Err(fault) if fault.passes() => Err(fault.into_error()),
            Err(fault) => Err(self
                .element_failure(
                    fault,
                    scoped_target.as_ref(),
                    "the page image could not be captured",
                )
                .await
                .into_error()),
        }
    }

    async fn viewed(
        &mut self,
        target: Option<&Target>,
        marks: &[Target],
        media: &[Target],
        redact: &[Target],
        region: Option<Area>,
    ) -> Step<View> {
        let settle: Json = Object::new()
            .with("quietMs", LOOK_QUIET_MS)
            .with("maxMs", LOOK_SETTLE_MS)
            .into();
        self.run(TOP_FRAME, LOOK_SETTLE_SCRIPT, settle, None)
            .await?;
        let viewport = viewport_box(
            &self
                .run(TOP_FRAME, VIEWPORT_SCRIPT, Json::Null, None)
                .await?,
        )?;
        let mut area = viewport;
        let mut target_box = viewport;
        let mut scroll = PAGE_ORIGIN;
        match target {
            None => {
                scroll =
                    scroll_point(&self.run(TOP_FRAME, SCROLL_SCRIPT, Json::Null, None).await?)?;
            }
            Some(target) => {
                self.host.reveal(target).await.map_err(Fault::from)?;
                let measured = self.bounding_box(target).await?;
                let (Some(visible), Some(measured)) = (intersect(measured, viewport), measured)
                else {
                    return Err(no_visible_area("ref"));
                };
                area = visible;
                target_box = measured;
            }
        }
        if let Some(region) = region {
            area = intersect(Some(pixel_aligned(target_box, region)), area)
                .ok_or_else(|| no_visible_area("region"))?;
        }
        let mut redactions = Vec::with_capacity(redact.len());
        for item in redact {
            redactions.extend(self.redaction_box(item, area).await?);
        }
        let mut boxes = Vec::with_capacity(marks.len());
        for mark in marks {
            boxes.push(self.uncovered_box(mark, area).await?);
        }
        let candidates: Vec<usize> = marks
            .iter()
            .zip(&boxes)
            .enumerate()
            .filter_map(|(index, (mark, found))| {
                (found.is_some() && mark.in_top_frame()).then_some(index)
            })
            .collect();
        let candidate_marks: Vec<&Target> = candidates
            .iter()
            .filter_map(|index| marks.get(*index))
            .collect();
        let root = target.filter(|target| target.in_top_frame());
        let mut itself = Vec::new();
        if let Some(root) = root {
            let arg: Json = Object::new()
                .with("target", root.wire())
                .with("marks", markers(candidate_marks.iter().copied()))
                .into();
            let same = self.run(TOP_FRAME, SAME_ELEMENT_SCRIPT, arg, None).await?;
            itself.extend(list(&same).unwrap_or_default().iter().filter_map(int));
        }
        let mut tokens = Tokens::output();
        let top = self
            .clickables(
                TOP_FRAME,
                area,
                &candidate_marks,
                root,
                LOOK_CLICKABLE_LIMIT,
                &mut tokens,
            )
            .await?;
        let mut clickables = top.found;
        let mut hidden = HashSet::new();
        for index in top.absorbed.iter().chain(&itself) {
            if *index >= i64::try_from(candidates.len()).unwrap_or(i64::MAX) {
                continue;
            }
            hidden.insert(candidate_index(&candidates, *index).ok_or(Fault::Malformed)?);
        }
        if target.is_none() {
            for frame in self.frames_within(area).await? {
                if clickables.len() >= LOOK_CLICKABLE_LIMIT {
                    break;
                }
                let framed: Vec<usize> = marks
                    .iter()
                    .zip(&boxes)
                    .enumerate()
                    .filter_map(|(index, (mark, found))| {
                        (found.is_some() && mark.frame() == frame).then_some(index)
                    })
                    .collect();
                let framed_marks: Vec<&Target> = framed
                    .iter()
                    .filter_map(|index| marks.get(*index))
                    .collect();
                let found = match self
                    .clickables(
                        frame,
                        area,
                        &framed_marks,
                        None,
                        LOOK_CLICKABLE_LIMIT - clickables.len(),
                        &mut tokens,
                    )
                    .await
                {
                    Ok(found) => found,
                    Err(fault) if fault.passes() => return Err(fault),
                    Err(_) => continue,
                };
                clickables.extend(found.found);
                for index in found.absorbed {
                    if index >= i64::try_from(framed.len()).unwrap_or(i64::MAX) {
                        continue;
                    }
                    hidden.insert(candidate_index(&framed, index).ok_or(Fault::Malformed)?);
                }
            }
        }
        for (index, found) in boxes.iter_mut().enumerate() {
            if hidden.contains(&index) {
                *found = None;
            }
        }
        let saveable = self.saveable_media(media, marks, target).await?;
        let mut media_boxes = Vec::with_capacity(media.len());
        for (item, shown) in media.iter().zip(&saveable) {
            media_boxes.push(if *shown {
                self.uncovered_box(item, area).await?
            } else {
                None
            });
        }
        let scale = match region {
            Some(_) => Some(self.region_scale(area).await?),
            None => None,
        };
        let png = self.image(area, scale).await?;
        Ok(View {
            png,
            width: rounded_side(area.width),
            height: rounded_side(area.height),
            marks: boxes
                .into_iter()
                .map(|found| found.map(Area::bounds).transpose())
                .collect::<Step<_>>()?,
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
                .collect::<Step<_>>()?,
            redactions: redactions
                .into_iter()
                .map(Area::bounds)
                .collect::<Step<_>>()?,
        })
    }

    pub async fn capture_pixels(&mut self, area: &Bounds) -> Result<Option<Bytes>, AdapterError> {
        match self.pixels(Area::from_bounds(area)).await {
            Ok(found) => Ok(found),
            Err(fault) if fault.is_deadline() || fault.is_cancelled() => Err(fault.into_error()),
            Err(_) => Ok(None),
        }
    }

    async fn pixels(&mut self, region: Area) -> Step<Option<Bytes>> {
        let viewport = viewport_box(
            &self
                .run(TOP_FRAME, VIEWPORT_SCRIPT, Json::Null, None)
                .await?,
        )?;
        let Some(area) = intersect(Some(pixel_aligned(VIEWPORT_ORIGIN, region)), viewport) else {
            return Ok(None);
        };
        Ok(Some(self.image(area, Some(CSS_PIXEL_SCALE)).await?))
    }
}
