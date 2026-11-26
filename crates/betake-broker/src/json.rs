use betake_journal::{Cell, Value as Stored};
use betake_protocol::{FiniteF64, Integer, JsonString, Object, Value, encode_frame};

const FRAME_PREFIX_BYTES: usize = 4;
const LIST_WRAPPER_BYTES: usize = "{\"\":}".len();

pub fn text(value: impl Into<JsonString>) -> Value {
    Value::String(value.into())
}

pub fn integer(value: i64) -> Value {
    Value::Integer(Integer::from(value))
}

pub fn optional_integer(value: Option<i64>) -> Value {
    value.map_or(Value::Null, integer)
}

pub fn stored(value: Stored) -> Value {
    match value {
        Stored::Integer(number) => integer(number),
        Stored::Text(words) => text(words),
    }
}

pub fn cell(value: &Cell) -> Value {
    match value {
        Cell::Null | Cell::Blob(_) => Value::Null,
        Cell::Integer(number) => integer(*number),
        Cell::Real(number) => FiniteF64::new(*number).map_or(Value::Null, Value::Float),
        Cell::Text(words) => text(words.as_str()),
    }
}

pub fn compact(object: &Object) -> Option<Vec<u8>> {
    let frame = encode_frame(object).ok()?;
    frame.get(FRAME_PREFIX_BYTES..).map(<[u8]>::to_vec)
}

pub fn list_bytes(items: &[Value]) -> Option<usize> {
    let mut wrapper = Object::new();
    wrapper.insert("", Value::Array(items.to_vec()));
    compact(&wrapper).map(|payload| payload.len().saturating_sub(LIST_WRAPPER_BYTES))
}

pub fn rounded(value: f64, digits: usize) -> f64 {
    format!("{value:.digits$}").parse().unwrap_or(value)
}

#[cfg(test)]
mod tests {
    use betake_protocol::Value;

    use super::{integer, list_bytes, rounded, text};

    #[test]
    fn a_list_is_measured_as_python_dumps_it_compactly() {
        assert_eq!(Some(2), list_bytes(&[]));
        assert_eq!(Some(9), list_bytes(&[integer(12), text("ab")]));
        assert_eq!(Some(6), list_bytes(&[Value::Null]));
    }

    #[test]
    fn a_rate_rounds_as_python_rounds_a_float() {
        assert_eq!(0.0312, rounded(1.0 / 32.0, 4));
        assert_eq!(0.6667, rounded(2.0 / 3.0, 4));
        assert_eq!(0.5, rounded(0.5, 4));
    }
}
