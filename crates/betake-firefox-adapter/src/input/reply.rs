use betake_firefox::keys::{Segment, SegmentError, SegmentFacts, SegmentFault, SegmentedKind};
use betake_firefox::plan::{LeadingSegment, Point, Rect, View, WheelSpot};
use betake_firefox::wire::json::{Json, Number, Object};

use super::details::{LAYOUT_DETAIL, refused_input};
use crate::failure::Failure;

pub(super) fn number(value: &Json) -> Option<f64> {
    value.as_number().and_then(Number::as_f64)
}

pub(super) fn whole(value: Option<&Json>) -> Option<i64> {
    value
        .and_then(Json::as_number)
        .filter(|number| number.is_integer())
        .and_then(Number::as_i64)
}

fn numbers<const N: usize>(value: Option<&Json>) -> Option<[f64; N]> {
    let items = value?.as_array()?;
    let mut found = [0.0; N];
    if items.len() != N {
        return None;
    }
    for (slot, item) in found.iter_mut().zip(items) {
        *slot = number(item)?;
    }
    Some(found)
}

pub(super) fn rect(value: Option<&Json>) -> Result<Rect, Failure> {
    let [x, y, width, height] = numbers(value).ok_or(Failure::Detached)?;
    Ok(Rect::new(x, y, width, height))
}

fn field(fields: &Object, name: &str) -> Result<f64, Failure> {
    let value = fields.get(name).ok_or(Failure::Unexpected("KeyError"))?;
    number(value).ok_or(Failure::Unexpected("TypeError"))
}

pub(super) fn view(value: Option<&Json>) -> Result<View, Failure> {
    let fields = value.and_then(Json::as_object).ok_or(Failure::Detached)?;
    Ok(View {
        width: field(fields, "clientWidth")?,
        height: field(fields, "clientHeight")?,
        scroll: Point::new(field(fields, "scrollX")?, field(fields, "scrollY")?),
        screen: Point::new(field(fields, "screenX")?, field(fields, "screenY")?),
    })
}

pub(super) fn wheel_spot(value: Option<&Json>) -> Result<Option<WheelSpot>, Failure> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let fields = value.as_object().ok_or(Failure::Detached)?;
    let [x, y] = numbers(fields.get("point")).ok_or(Failure::Unexpected("KeyError"))?;
    let truthy = |name: &str| {
        fields
            .get(name)
            .map(Json::is_truthy)
            .ok_or(Failure::Unexpected("KeyError"))
    };
    Ok(Some(WheelSpot {
        point: Point::new(x, y),
        still: truthy("still")?,
        same: truthy("same")?,
    }))
}

pub(super) fn scroll_state(value: &Json) -> Result<(f64, f64, f64), Failure> {
    let [position, limit, size] = numbers(Some(value)).ok_or(Failure::Detached)?;
    Ok((position, limit, size))
}

pub(super) fn content_value(reply: Json) -> Result<Json, Failure> {
    let Some(mut fields) = reply.into_object() else {
        return Err(Failure::Detached);
    };
    if fields.get("stale").is_some_and(Json::is_truthy) {
        return Err(Failure::Detached);
    }
    match fields.take("value") {
        Some(value) => Ok(value),
        None => Err(Failure::InvalidTarget(refused_input(&python_text(
            fields.get("thrown"),
        )))),
    }
}

pub(super) fn python_text(value: Option<&Json>) -> String {
    match value {
        None | Some(Json::Null) => "None".to_owned(),
        Some(Json::Bool(true)) => "True".to_owned(),
        Some(Json::Bool(false)) => "False".to_owned(),
        Some(Json::String(text)) => text.clone(),
        Some(other @ (Json::Number(_) | Json::Array(_) | Json::Object(_))) => other.to_text(),
    }
}

pub(super) fn choice_area(value: &Json) -> Result<(Rect, Vec<Rect>), Failure> {
    let fields = value.as_object().ok_or(Failure::Detached)?;
    let avoid = fields
        .get("avoid")
        .and_then(Json::as_array)
        .ok_or(Failure::Detached)?;
    let area = rect(fields.get("box"))?;
    let avoid = avoid
        .iter()
        .map(|item| rect(Some(item)))
        .collect::<Result<_, _>>()?;
    Ok((area, avoid))
}

pub(super) fn leading_segment(value: &Json) -> Result<LeadingSegment, Failure> {
    let fields = value.as_object().ok_or(Failure::Detached)?;
    let [left, top, right, bottom] = numbers(fields.get("insets")).ok_or(Failure::Detached)?;
    let width = fields
        .get("lead")
        .and_then(number)
        .ok_or(Failure::Detached)?;
    Ok(LeadingSegment {
        left,
        top,
        right,
        bottom,
        width,
        rtl: fields.get("rtl").and_then(Json::as_bool) == Some(true),
    })
}

fn optional_text(value: Option<&Json>) -> Result<Option<String>, Failure> {
    match value {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(text)) => Ok(Some(text.clone())),
        Some(Json::Bool(_) | Json::Number(_) | Json::Array(_) | Json::Object(_)) => Err(layout()),
    }
}

fn order(value: Option<&Json>) -> Result<Vec<Segment>, Failure> {
    let parts = value.and_then(Json::as_array).ok_or_else(layout)?;
    let names = parts
        .iter()
        .map(|part| part.as_str().ok_or_else(layout))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(names.into_iter().filter_map(Segment::laid_out).collect())
}

fn layout() -> Failure {
    Failure::InvalidTarget(LAYOUT_DETAIL.to_owned())
}

pub(super) fn segment_facts(value: &Json) -> Result<Option<SegmentFacts>, Failure> {
    if value.is_null() {
        return Ok(None);
    }
    let fields = value.as_object().ok_or_else(layout)?;
    let kind = fields
        .text("type")
        .and_then(SegmentedKind::named)
        .ok_or_else(layout)?;
    let current = fields.text("value").ok_or_else(layout)?;
    Ok(Some(SegmentFacts {
        kind,
        value: current.to_owned(),
        minimum: optional_text(fields.get("min"))?,
        default: optional_text(fields.get("defaultValue"))?,
        step: optional_text(fields.get("step"))?,
        minutes: order(fields.get("minutes"))?,
        seconds: order(fields.get("seconds"))?,
    }))
}

pub(super) fn segment_failure(error: SegmentError) -> Failure {
    match error {
        SegmentError::Fault(fault) => Failure::Unexpected(match fault {
            SegmentFault::HourMissing => "KeyError",
            SegmentFault::SecondMissing => "ValueError",
            SegmentFault::StepQuotient => "InvalidOperation",
            SegmentFault::StepOverflow => "Overflow",
        }),
        SegmentError::Malformed(_)
        | SegmentError::OutOfRange { .. }
        | SegmentError::NoField { .. }
        | SegmentError::Layout => Failure::InvalidTarget(error.to_string()),
    }
}
