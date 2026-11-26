use betake_adapter_protocol::FiniteF64;
use betake_adapter_protocol::types::{Bounds, Placement, Point};

use super::fault::{Fault, Step, refused};
use super::reply::{list, number, numbers};
use crate::wire::json::Json;
use betake_adapter_protocol::types::ErrorCode;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Offset {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub(crate) const PAGE_ORIGIN: Offset = Offset { x: 0.0, y: 0.0 };
pub(crate) const VIEWPORT_ORIGIN: Area = Area {
    x: 0.0,
    y: 0.0,
    width: 0.0,
    height: 0.0,
};

pub(crate) struct Measured {
    pub area: Area,
    pub view: Offset,
    pub within: Offset,
    pub shown: bool,
}

fn python_max(first: f64, second: f64) -> f64 {
    if second > first { second } else { first }
}

fn python_min(first: f64, second: f64) -> f64 {
    if second < first { second } else { first }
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

    pub(crate) fn bounds(self) -> Step<Bounds> {
        Ok(Bounds {
            x: finite(self.x)?,
            y: finite(self.y)?,
            width: finite(self.width)?,
            height: finite(self.height)?,
        })
    }
}

impl Offset {
    pub(crate) fn point(self) -> Step<Point> {
        Ok(Point {
            x: finite(self.x)?,
            y: finite(self.y)?,
        })
    }
}

pub(crate) fn finite(value: f64) -> Step<FiniteF64> {
    FiniteF64::new(value).ok_or(Fault::Malformed)
}

pub(crate) fn element_box(value: &Json) -> Option<Area> {
    list(value).and_then(area_of)
}

pub(crate) fn area_of(sides: &[Json]) -> Option<Area> {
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

pub(crate) fn intersect(area: Option<Area>, within: Area) -> Option<Area> {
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

pub(crate) fn pixel_aligned(within: Area, region: Area) -> Area {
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

pub(crate) fn scroll_point(value: &Json) -> Step<Offset> {
    let [x, y] = numbers::<2>(value).ok_or_else(|| {
        refused(
            ErrorCode::ObservationFailed,
            "the browser returned an invalid scroll position",
        )
    })?;
    Ok(Offset { x, y })
}

pub(crate) fn viewport_box(value: &Json) -> Step<Area> {
    let positive = |item: &Json| {
        item.as_number()
            .and_then(|number| number.as_f64())
            .filter(|number| *number > 0.0)
    };
    match list(value) {
        Some([width, height]) => match (positive(width), positive(height)) {
            (Some(width), Some(height)) => Ok(Area {
                x: 0.0,
                y: 0.0,
                width,
                height,
            }),
            (_, _) => Err(invalid_viewport()),
        },
        Some(_) | None => Err(invalid_viewport()),
    }
}

fn invalid_viewport() -> Fault {
    refused(
        ErrorCode::ObservationFailed,
        "the browser returned an invalid viewport",
    )
}

pub(crate) fn measured(value: &Json) -> Option<Measured> {
    let items = list(value)?;
    if !matches!(items.len(), 8 | 9) {
        return None;
    }
    let mut found = Vec::with_capacity(items.len());
    for item in items {
        found.push(number(item)?);
    }
    let [x, y, width, height, view_x, view_y, within_x, within_y, ..] = found.as_slice() else {
        return None;
    };
    Some(Measured {
        area: Area {
            x: *x,
            y: *y,
            width: *width,
            height: *height,
        },
        view: Offset {
            x: *view_x,
            y: *view_y,
        },
        within: Offset {
            x: *within_x,
            y: *within_y,
        },
        shown: found.get(8).is_none_or(|flag| *flag == 1.0),
    })
}

impl Measured {
    pub(crate) fn placement(&self) -> Step<Placement> {
        Ok(Placement {
            r#box: self.area.bounds()?,
            view: self.view.point()?,
            scrolled_within: self.within.point()?,
            shown: self.shown,
        })
    }
}
