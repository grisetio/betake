use betake_protocol::{FiniteF64, JsonString, Object, Value, encode_frame};

use super::text::{is_printable, is_space, json_string};

const FLOAT_FRAME_START: &str = "{\"a\":";

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct PythonText(Vec<u32>);

fn is_space_point(point: u32) -> bool {
    char::from_u32(point).is_some_and(is_space)
}

impl PythonText {
    pub fn from_json(text: &JsonString) -> Self {
        Self(
            char::decode_utf16(text.units().iter().copied())
                .map(|decoded| match decoded {
                    Ok(character) => u32::from(character),
                    Err(error) => u32::from(error.unpaired_surrogate()),
                })
                .collect(),
        )
    }

    pub fn to_json(&self) -> JsonString {
        let mut units = Vec::with_capacity(self.0.len());
        for &point in &self.0 {
            match char::from_u32(point) {
                Some(character) => {
                    let mut buffer = [0; 2];
                    units.extend_from_slice(character.encode_utf16(&mut buffer));
                }
                None => units.extend(u16::try_from(point).ok()),
            }
        }
        JsonString::from_units(units)
    }

    pub fn to_string_lossy(&self) -> String {
        self.0
            .iter()
            .map(|&point| char::from_u32(point).unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn push_str(&mut self, text: &str) {
        self.0.extend(text.chars().map(u32::from));
    }

    fn push_point(&mut self, point: u32) {
        self.0.push(point);
    }

    pub fn joined_words(&self) -> Self {
        let mut joined = Self::default();
        for word in self
            .0
            .split(|&point| is_space_point(point))
            .filter(|word| !word.is_empty())
        {
            if !joined.is_empty() {
                joined.push_point(u32::from(' '));
            }
            joined.0.extend_from_slice(word);
        }
        joined
    }

    pub fn prefix(&self, count: usize) -> Self {
        Self(self.0.iter().copied().take(count).collect())
    }

    pub fn rstripped(&self) -> Self {
        let end = self
            .0
            .iter()
            .rposition(|&point| !is_space_point(point))
            .map_or(0, |last| last + 1);
        Self(self.0.iter().copied().take(end).collect())
    }
}

fn is_falsy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::Bool(true) => false,
        Value::Integer(integer) => integer.as_str() == "0",
        Value::Float(float) => float.get() == 0.0,
        Value::String(text) => text.units().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(object) => object.is_empty(),
    }
}

fn float_repr(float: FiniteF64) -> String {
    let mut message = Object::new();
    message.insert("a", Value::Float(float));
    let frame = encode_frame(&message).unwrap_or_default();
    let payload = String::from_utf8_lossy(frame.get(4..).unwrap_or_default()).into_owned();
    payload
        .strip_prefix(FLOAT_FRAME_START)
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or_default()
        .to_owned()
}

fn push_string_repr(text: &PythonText, out: &mut PythonText) {
    let has = |wanted: char| text.0.contains(&u32::from(wanted));
    let quote = if has('\'') && !has('"') { '"' } else { '\'' };
    out.push_point(u32::from(quote));
    for &point in &text.0 {
        match char::from_u32(point) {
            Some(character) if character == quote || character == '\\' => {
                out.push_point(u32::from('\\'));
                out.push_point(point);
            }
            Some('\t') => out.push_str("\\t"),
            Some('\n') => out.push_str("\\n"),
            Some('\r') => out.push_str("\\r"),
            _ if point < 0x20 || point == 0x7f => out.push_str(&format!("\\x{point:02x}")),
            _ if point < 0x7f || is_printable(point) => out.push_point(point),
            _ if point <= 0xff => out.push_str(&format!("\\x{point:02x}")),
            _ if point <= 0xffff => out.push_str(&format!("\\u{point:04x}")),
            _ => out.push_str(&format!("\\U{point:08x}")),
        }
    }
    out.push_point(u32::from(quote));
}

fn push_repr(value: &Value, out: &mut PythonText) {
    match value {
        Value::Null => out.push_str("None"),
        Value::Bool(true) => out.push_str("True"),
        Value::Bool(false) => out.push_str("False"),
        Value::Integer(integer) => out.push_str(integer.as_str()),
        Value::Float(float) => out.push_str(&float_repr(*float)),
        Value::String(text) => push_string_repr(&PythonText::from_json(text), out),
        Value::Array(items) => {
            out.push_str("[");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                push_repr(item, out);
            }
            out.push_str("]");
        }
        Value::Object(object) => {
            out.push_str("{");
            for (index, (key, item)) in object.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                push_string_repr(&PythonText::from_json(key), out);
                out.push_str(": ");
                push_repr(item, out);
            }
            out.push_str("}");
        }
    }
}

pub fn python_display(value: &Value) -> PythonText {
    match value {
        Value::String(text) => PythonText::from_json(text),
        Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::Array(_)
        | Value::Object(_) => {
            let mut out = PythonText::default();
            push_repr(value, &mut out);
            out
        }
    }
}

pub fn python_str(value: &Value) -> PythonText {
    if is_falsy(value) {
        PythonText::default()
    } else {
        python_display(value)
    }
}

pub fn json_text(text: &PythonText) -> PythonText {
    let mut out = PythonText::default();
    out.push_str("\"");
    for &point in &text.0 {
        match char::from_u32(point) {
            Some(character) => {
                let encoded = json_string(character.encode_utf8(&mut [0; 4]));
                out.push_str(
                    encoded
                        .strip_prefix('"')
                        .and_then(|inner| inner.strip_suffix('"'))
                        .unwrap_or_default(),
                );
            }
            None => out.push_point(point),
        }
    }
    out.push_str("\"");
    out
}

impl PythonText {
    pub fn append(&mut self, other: &Self) {
        self.0.extend_from_slice(&other.0);
    }
}
