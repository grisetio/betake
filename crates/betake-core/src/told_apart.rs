use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use betake_protocol::{JsonString, Object, Value};

use crate::inputs::{Geometry, LOOK_MAX_EDGE, Placement, Point};
use crate::python::number::{
    PythonKey, RoundError, Unhashable, python_key, python_max, round_half_even,
};
use crate::python::repr::{PythonText, json_text, python_display};
use crate::python::text::{char_len, join_words, prefix, rstrip};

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

type Line = Vec<PythonKey>;

fn line(row: &Object) -> Result<Line, Unhashable> {
    LINE_KEYS
        .iter()
        .map(|key| python_key(row.get(key).unwrap_or(&NULL)))
        .collect()
}

fn counts<K: Hash + Eq>(keys: impl IntoIterator<Item = K>) -> HashMap<K, usize> {
    let mut counts = HashMap::new();
    for key in keys {
        *counts.entry(key).or_default() += 1;
    }
    counts
}

pub fn ref_key(row: &Object) -> String {
    python_display(row.get("ref").unwrap_or(&NULL)).to_string_lossy()
}

pub fn repeated(
    matches: &[Object],
    has_ref: impl Fn(&str) -> bool,
) -> Result<Vec<usize>, Unhashable> {
    let lines = matches.iter().map(line).collect::<Result<Vec<_>, _>>()?;
    let counts = counts(&lines);
    Ok(matches
        .iter()
        .zip(&lines)
        .enumerate()
        .filter(|&(_, (row, line))| {
            counts.get(line).is_some_and(|&count| count > 1) && has_ref(&ref_key(row))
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
    let clipped: Vec<(usize, (Line, String))> = repeated
        .iter()
        .zip(texts)
        .filter_map(|(&index, text)| {
            let text = text.as_deref().filter(|text| !text.is_empty())?;
            let line = line(matches.get(index)?).ok()?;
            Some((index, (line, clip_words(text, ROW_TEXT_CHARS))))
        })
        .collect();
    let shared = counts(clipped.iter().map(|(_, key)| key));
    clipped
        .iter()
        .filter(|(_, key)| shared.get(key) == Some(&1))
        .map(|(index, (_, text))| (*index, text.clone()))
        .collect()
}

pub fn unplaced(repeated: &[usize], within: &[(usize, String)]) -> Vec<usize> {
    let placed: HashSet<usize> = within.iter().map(|&(index, _)| index).collect();
    repeated
        .iter()
        .copied()
        .filter(|index| !placed.contains(index))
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
    let mut placed_within = HashMap::new();
    for (index, text) in within {
        placed_within.entry(*index).or_insert(text);
    }
    let mut placed_boxes = HashMap::new();
    for (index, found) in boxes {
        placed_boxes.entry(*index).or_insert(found);
    }
    matches
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let mut told = row.clone();
            if let Some(text) = placed_within.get(&index) {
                told.insert("within", Value::String(JsonString::from(text.as_str())));
            } else if let Some(found) = placed_boxes.get(&index) {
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

pub fn told_apart_suffix(row: &Object) -> Result<PythonText, MatchListError> {
    let mut suffix = PythonText::default();
    match (row.get("within"), row.get("box")) {
        (Some(Value::Null) | None, Some(Value::Null) | None) => Ok(suffix),
        (Some(Value::String(within)), _) => {
            suffix.push_str("\tin ");
            suffix.append(&json_text(&PythonText::from_json(within)));
            Ok(suffix)
        }
        (Some(Value::Null) | None, Some(Value::Array(sides))) => match sides.as_slice() {
            [
                Value::Integer(x),
                Value::Integer(y),
                Value::Integer(width),
                Value::Integer(height),
            ] => {
                suffix.push_str(&format!(
                    "\tat {},{} size {}x{}",
                    x.as_str(),
                    y.as_str(),
                    width.as_str(),
                    height.as_str()
                ));
                Ok(suffix)
            }
            _ => Err(MatchListError::Invalid),
        },
        (Some(_), _) | (None, Some(_)) => Err(MatchListError::Invalid),
    }
}

#[cfg(test)]
mod tests {
    use betake_protocol::{JsonString, Object, Value};

    use super::{repeated, within};

    const ROWS: usize = 4_000;

    fn row(index: usize) -> Object {
        let mut row = Object::new();
        row.insert("role", Value::String(JsonString::from("link")));
        row.insert(
            "name",
            Value::String(JsonString::from(format!("Row {}", index / 2).as_str())),
        );
        row.insert(
            "ref",
            Value::String(JsonString::from(format!("@e{index}").as_str())),
        );
        row
    }

    #[test]
    fn thousands_of_rows_in_pairs_are_each_told_apart_by_their_own_text() {
        let matches: Vec<Object> = (0..ROWS).map(row).collect();
        let found = repeated(&matches, |_| true).unwrap();
        assert_eq!((0..ROWS).collect::<Vec<_>>(), found);
        let texts: Vec<Option<String>> = (0..ROWS)
            .map(|index| Some(format!("Row text {index}")))
            .collect();
        let placed = within(&matches, &found, Some(&texts));
        assert_eq!(
            (0..ROWS)
                .map(|index| (index, format!("Row text {index}")))
                .collect::<Vec<_>>(),
            placed
        );
    }
}
