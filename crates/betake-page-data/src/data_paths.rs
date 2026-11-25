use crate::json::{DumpOptions, JsonError, JsonValue, dumps, loads_text};
use crate::text::PyStr;
use crate::unicode::{is_word, strip};

pub const WIRE_INTEGER_LIMIT: u64 = (1 << 53) - 1;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Index(String);

impl Index {
    pub fn new(position: usize) -> Self {
        Self(position.to_string())
    }

    fn from_digits(digits: &str) -> Result<Self, PathError> {
        let value = match digits.trim_start_matches('0') {
            "" => "0",
            value => value,
        };
        if !value
            .parse::<u64>()
            .is_ok_and(|number| number <= WIRE_INTEGER_LIMIT)
        {
            return Err(PathError::IndexAboveMaximum);
        }
        if value != digits {
            return Err(PathError::IndexLeadingZeros {
                digits: digits.to_owned(),
                value: value.to_owned(),
            });
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn position(&self) -> Option<usize> {
        self.0.parse().ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Step {
    Key(PyStr),
    Index(Index),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("PATH must look like $.items[0].name or $[\"a key\"], not {repr}")]
    Shape { repr: String },
    #[error("PATH index must be at most {WIRE_INTEGER_LIMIT}")]
    IndexAboveMaximum,
    #[error("PATH index [{digits}] has leading zeros; write [{value}]")]
    IndexLeadingZeros { digits: String, value: String },
    #[error(transparent)]
    Step(#[from] JsonError),
}

fn is_identifier_start(point: u32) -> bool {
    char::from_u32(point)
        .is_some_and(|character| character.is_ascii_alphabetic() || "_$".contains(character))
}

fn is_identifier_char(point: u32) -> bool {
    point == u32::from(b'$') || is_word(point)
}

fn identifier_end(points: &[u32], start: usize) -> Option<usize> {
    let first = *points.get(start)?;
    if !is_identifier_start(first) {
        return None;
    }
    let tail = points.get(start + 1..).unwrap_or(&[]);
    let length = tail
        .iter()
        .position(|&point| !is_identifier_char(point))
        .unwrap_or(tail.len());
    Some(start + 1 + length)
}

fn is(points: &[u32], at: usize, expected: u8) -> bool {
    points.get(at) == Some(&u32::from(expected))
}

fn quoted_end(points: &[u32], start: usize) -> Option<usize> {
    if !is(points, start, b'"') {
        return None;
    }
    let mut at = start + 1;
    loop {
        match points.get(at).copied() {
            Some(point) if point == u32::from(b'"') => return Some(at + 1),
            Some(point) if point == u32::from(b'\\') => match points.get(at + 1) {
                Some(&escaped) if escaped != u32::from(b'\n') => at += 2,
                Some(_) | None => return None,
            },
            Some(_) => at += 1,
            None => return None,
        }
    }
}

fn parse_step(rest: &[u32], at: usize) -> Result<Option<(Step, usize)>, PathError> {
    if is(rest, at, b'.') {
        return Ok(identifier_end(rest, at + 1).map(|end| {
            let key = PyStr::from_code_points(rest.get(at + 1..end).unwrap_or(&[]).iter().copied());
            (Step::Key(key), end)
        }));
    }
    if !is(rest, at, b'[') {
        return Ok(None);
    }
    let digits = rest
        .get(at + 1..)
        .unwrap_or(&[])
        .iter()
        .position(|&point| !(u32::from(b'0')..=u32::from(b'9')).contains(&point))
        .unwrap_or(rest.len() - at - 1);
    if digits > 0 && is(rest, at + 1 + digits, b']') {
        let index = Index::from_digits(
            &rest
                .get(at + 1..at + 1 + digits)
                .unwrap_or(&[])
                .iter()
                .copied()
                .filter_map(char::from_u32)
                .collect::<String>(),
        )?;
        return Ok(Some((Step::Index(index), at + 2 + digits)));
    }
    let Some(end) = quoted_end(rest, at + 1).filter(|&end| is(rest, end, b']')) else {
        return Ok(None);
    };
    let key = match loads_text(rest.get(at + 1..end).unwrap_or(&[]))? {
        JsonValue::String(key) => key,
        JsonValue::Null
        | JsonValue::Bool(_)
        | JsonValue::Integer(_)
        | JsonValue::Float(_)
        | JsonValue::Array(_)
        | JsonValue::Object(_) => return Ok(None),
    };
    Ok(Some((Step::Key(key), end + 1)))
}

pub fn parse_path(text: &str) -> Result<Vec<Step>, PathError> {
    let points: Vec<u32> = text.chars().map(u32::from).collect();
    let stripped = strip(&points);
    let rest: Vec<u32> = match stripped.first().copied() {
        Some(point) if point == u32::from(b'$') => stripped.get(1..).unwrap_or(&[]).to_vec(),
        Some(point) if point == u32::from(b'.') || point == u32::from(b'[') => stripped.to_vec(),
        Some(_) => std::iter::once(u32::from(b'.'))
            .chain(stripped.iter().copied())
            .collect(),
        None => Vec::new(),
    };
    let mut steps = Vec::new();
    let mut at = 0;
    while at < rest.len() {
        let Some((step, end)) = parse_step(&rest, at)? else {
            return Err(PathError::Shape {
                repr: PyStr::from(text).repr().to_string_lossy(),
            });
        };
        steps.push(step);
        at = end;
    }
    Ok(steps)
}

pub(crate) fn push_path(out: &mut PyStr, steps: &[Step]) {
    out.push(u32::from(b'$'));
    for step in steps {
        match step {
            Step::Index(index) => {
                out.push(u32::from(b'['));
                out.push_str(index.as_str());
                out.push(u32::from(b']'));
            }
            Step::Key(key) => {
                let points = key.to_code_points();
                if identifier_end(&points, 0) == Some(points.len()) {
                    out.push(u32::from(b'.'));
                    out.push_py(key);
                } else {
                    out.push(u32::from(b'['));
                    let quoted = dumps(&JsonValue::String(key.clone()), DumpOptions::COMPACT);
                    out.push_py(&quoted.unwrap_or_default());
                    out.push(u32::from(b']'));
                }
            }
        }
    }
}

pub fn format_path(steps: &[Step]) -> PyStr {
    let mut out = PyStr::new();
    push_path(&mut out, steps);
    out
}
