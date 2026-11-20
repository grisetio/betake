use betake_protocol::{JsonString, Object, Value};

use crate::inputs::{Geometry, LOOK_MAX_EDGE, Placement, Point};
use crate::python::number::{
    RoundError, Unhashable, hashable, python_eq, python_max, round_half_even,
};
use crate::python::repr::{PythonText, python_display};
use crate::python::text::{char_len, join_words, json_string, prefix, rstrip};

pub const ROW_TEXT_CHARS: usize = 40;
const ELLIPSIS: &str = "…";
const LINE_KEYS: [&str; 4] = ["role", "name", "text", "url"];

pub type LookBox = [i64; 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MatchListError {
    #[error("broker returned an invalid match list result")]
    Invalid,
}

pub fn clip_words(text: &str, limit: usize) -> String {
    let words = join_words(text);
    if char_len(&words) <= limit {
        return words;
    }
    let cut = prefix(&words, limit.saturating_sub(1));
    let kept = match cut.rfind(' ') {
        Some(space) if space > 0 => cut.get(..space).unwrap_or(cut),
        Some(_) | None => cut,
    };
    format!("{}{ELLIPSIS}", rstrip(kept))
}

pub fn page_look_scale(viewport: Option<Point>) -> f64 {
    viewport.map_or(1.0, |viewport| {
        python_max(1.0, python_max(viewport.x, viewport.y) / LOOK_MAX_EDGE)
    })
}

fn look_box(placement: &Placement, scale: f64, origin: Point) -> Result<LookBox, RoundError> {
    Ok([
        round_half_even((placement.view.x - origin.x) / scale)?,
        round_half_even((placement.view.y - origin.y) / scale)?,
        round_half_even(placement.page_box.width / scale)?,
        round_half_even(placement.page_box.height / scale)?,
    ])
}

const NULL: Value = Value::Null;

fn line(row: &Object) -> [&Value; 4] {
    LINE_KEYS.map(|key| row.get(key).unwrap_or(&NULL))
}

fn same_line(first: &Object, second: &Object) -> bool {
    line(first)
        .iter()
        .zip(line(second))
        .all(|(first, second)| python_eq(first, second))
}

pub fn ref_key(row: &Object) -> String {
    python_display(row.get("ref").unwrap_or(&NULL)).to_string_lossy()
}

pub fn repeated(
    matches: &[Object],
    has_ref: impl Fn(&str) -> bool,
) -> Result<Vec<usize>, Unhashable> {
    for row in matches {
        for value in line(row) {
            hashable(value)?;
        }
    }
    Ok(matches
        .iter()
        .enumerate()
        .filter(|&(_, row)| {
            matches.iter().filter(|other| same_line(row, other)).count() > 1
                && has_ref(&ref_key(row))
        })
        .map(|(index, _)| index)
        .collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a repeated row has no ref")]
pub struct MissingRef;

pub fn targets(matches: &[Object], indexes: &[usize]) -> Result<Vec<String>, MissingRef> {
    indexes
        .iter()
        .map(|&index| {
            let row = matches.get(index).ok_or(MissingRef)?;
            row.get("ref").ok_or(MissingRef)?;
            Ok(ref_key(row))
        })
        .collect()
}

pub fn within(
    matches: &[Object],
    repeated: &[usize],
    texts: Option<&[Option<String>]>,
) -> Vec<(usize, String)> {
    let Some(texts) = texts else {
        return Vec::new();
    };
    let clipped: Vec<(usize, String)> = repeated
        .iter()
        .zip(texts)
        .filter_map(|(&index, text)| {
            text.as_deref()
                .filter(|text| !text.is_empty())
                .map(|text| (index, clip_words(text, ROW_TEXT_CHARS)))
        })
        .collect();
    let row = |index: usize| matches.get(index);
    clipped
        .iter()
        .filter(|(index, text)| {
            clipped
                .iter()
                .filter(|(other, other_text)| {
                    other_text == text
                        && row(*index)
                            .zip(row(*other))
                            .is_some_and(|(first, second)| same_line(first, second))
                })
                .count()
                == 1
        })
        .cloned()
        .collect()
}

pub fn unplaced(repeated: &[usize], within: &[(usize, String)]) -> Vec<usize> {
    repeated
        .iter()
        .copied()
        .filter(|index| within.iter().all(|(placed, _)| placed != index))
        .collect()
}

pub fn look_scale(scale: Option<f64>, geometry: &Geometry) -> f64 {
    scale
        .filter(|&scale| scale != 0.0)
        .unwrap_or_else(|| page_look_scale(geometry.viewport))
}

pub fn boxes(
    unplaced: &[usize],
    geometry: Option<&Geometry>,
    scale: Option<f64>,
    origin: Point,
) -> Result<Vec<(usize, LookBox)>, RoundError> {
    let Some(geometry) = geometry else {
        return Ok(Vec::new());
    };
    let scale = look_scale(scale, geometry);
    unplaced
        .iter()
        .zip(&geometry.placements)
        .filter_map(|(&index, placement)| {
            placement
                .as_ref()
                .map(|placement| look_box(placement, scale, origin).map(|found| (index, found)))
        })
        .collect()
}

pub fn told_rows(
    matches: &[Object],
    within: &[(usize, String)],
    boxes: &[(usize, LookBox)],
) -> Vec<Object> {
    matches
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let mut told = row.clone();
            if let Some((_, text)) = within.iter().find(|(placed, _)| *placed == index) {
                told.insert("within", Value::String(JsonString::from(text.as_str())));
            } else if let Some((_, found)) = boxes.iter().find(|(placed, _)| *placed == index) {
                told.insert(
                    "box",
                    Value::Array(
                        found
                            .iter()
                            .map(|&side| Value::Integer(side.into()))
                            .collect(),
                    ),
                );
            }
            told
        })
        .collect()
}

pub fn told_apart_suffix(row: &Object) -> Result<String, MatchListError> {
    match (row.get("within"), row.get("box")) {
        (Some(Value::Null) | None, Some(Value::Null) | None) => Ok(String::new()),
        (Some(Value::String(within)), _) => Ok(format!(
            "\tin {}",
            json_string(&PythonText::from_json(within).to_string_lossy())
        )),
        (Some(Value::Null) | None, Some(Value::Array(sides))) => match sides.as_slice() {
            [
                Value::Integer(x),
                Value::Integer(y),
                Value::Integer(width),
                Value::Integer(height),
            ] => Ok(format!(
                "\tat {},{} size {}x{}",
                x.as_str(),
                y.as_str(),
                width.as_str(),
                height.as_str()
            )),
            _ => Err(MatchListError::Invalid),
        },
        (Some(_), _) | (None, Some(_)) => Err(MatchListError::Invalid),
    }
}
