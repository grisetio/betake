use std::fmt;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Integer(Integer),
    Float(FiniteF64),
    String(JsonString),
    Array(Vec<Value>),
    Object(Object),
}

impl Value {
    pub(crate) fn python_type(&self) -> &'static str {
        match self {
            Self::Null => "NoneType",
            Self::Bool(_) => "bool",
            Self::Integer(_) => "int",
            Self::Float(_) => "float",
            Self::String(_) => "str",
            Self::Array(_) => "list",
            Self::Object(_) => "dict",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Integer(String);

impl Integer {
    pub(crate) fn from_literal(negative: bool, digits: &str) -> Self {
        if negative && digits != "0" {
            Self(format!("-{digits}"))
        } else {
            Self(digits.to_owned())
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let (negative, digits) = match text.strip_prefix('-') {
            Some(digits) => (true, digits),
            None => (false, text),
        };
        let canonical = digits == "0"
            || digits
                .strip_prefix(|first: char| matches!(first, '1'..='9'))
                .is_some_and(|rest| rest.bytes().all(|digit| digit.is_ascii_digit()));
        canonical.then(|| Self::from_literal(negative, digits))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn as_i64(&self) -> Option<i64> {
        self.0.parse().ok()
    }
}

impl From<i64> for Integer {
    fn from(value: i64) -> Self {
        Self(value.to_string())
    }
}

impl From<u64> for Integer {
    fn from(value: u64) -> Self {
        Self(value.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FiniteF64(f64);

impl FiniteF64 {
    pub fn new(value: f64) -> Option<Self> {
        value.is_finite().then_some(Self(value))
    }

    pub fn get(self) -> f64 {
        self.0
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct JsonString(Arc<[u16]>);

impl JsonString {
    pub fn from_units(units: Vec<u16>) -> Self {
        Self(units.into())
    }

    pub fn units(&self) -> &[u16] {
        &self.0
    }

    pub fn to_utf8(&self) -> Option<String> {
        String::from_utf16(&self.0).ok()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn code_points(&self) -> impl Iterator<Item = u32> + '_ {
        char::decode_utf16(self.0.iter().copied()).map(|decoded| {
            decoded.map_or_else(|lone| u32::from(lone.unpaired_surrogate()), u32::from)
        })
    }

    pub(crate) fn is(&self, text: &str) -> bool {
        self.0.iter().copied().eq(text.encode_utf16())
    }
}

impl From<String> for JsonString {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<&str> for JsonString {
    fn from(text: &str) -> Self {
        Self(text.encode_utf16().collect())
    }
}

impl fmt::Display for JsonString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&String::from_utf16_lossy(&self.0))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NonEmptyText(JsonString);

impl NonEmptyText {
    pub fn new(text: impl Into<JsonString>) -> Option<Self> {
        let text = text.into();
        (!text.is_empty()).then_some(Self(text))
    }

    pub(crate) fn wire(text: &'static str) -> Self {
        debug_assert!(!text.is_empty());
        Self(JsonString::from(text))
    }

    pub fn text(&self) -> &JsonString {
        &self.0
    }

    pub(crate) fn from_value(value: Option<&Value>) -> Option<Self> {
        match value {
            Some(Value::String(text)) => Self::new(text.clone()),
            Some(
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::Array(_)
                | Value::Object(_),
            )
            | None => None,
        }
    }
}

impl fmt::Display for NonEmptyText {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl From<&NonEmptyText> for Value {
    fn from(text: &NonEmptyText) -> Self {
        Self::String(text.0.clone())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Object(Vec<(JsonString, Value)>);

impl Object {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn from_unique_pairs(pairs: Vec<(JsonString, Value)>) -> Self {
        Self(pairs)
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0
            .iter()
            .find_map(|(name, value)| name.is(key).then_some(value))
    }

    pub(crate) fn string(&self, key: &str) -> Option<&JsonString> {
        if let Some(Value::String(text)) = self.get(key) {
            Some(text)
        } else {
            None
        }
    }

    pub(crate) fn integer(&self, key: &str) -> Option<&Integer> {
        if let Some(Value::Integer(integer)) = self.get(key) {
            Some(integer)
        } else {
            None
        }
    }

    pub(crate) fn object(&self, key: &str) -> Option<&Object> {
        if let Some(Value::Object(object)) = self.get(key) {
            Some(object)
        } else {
            None
        }
    }

    pub(crate) fn present(&self, key: &str) -> Option<&Value> {
        self.get(key).filter(|value| **value != Value::Null)
    }

    pub(crate) fn without(&self, keys: &[&str]) -> Self {
        Self(
            self.0
                .iter()
                .filter(|(name, _)| !keys.iter().any(|key| name.is(key)))
                .cloned()
                .collect(),
        )
    }

    pub(crate) fn extend(&mut self, other: &Self) {
        for (key, value) in other.iter() {
            self.insert(key.clone(), value.clone());
        }
    }

    pub fn insert(&mut self, key: impl Into<JsonString>, value: Value) -> Option<Value> {
        let key = key.into();
        match self.0.iter_mut().find(|(name, _)| *name == key) {
            Some((_, existing)) => Some(std::mem::replace(existing, value)),
            None => {
                self.0.push((key, value));
                None
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&JsonString, &Value)> {
        self.0.iter().map(|(name, value)| (name, value))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl PartialEq for Object {
    fn eq(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self.0.iter().all(|(name, value)| {
                other
                    .0
                    .iter()
                    .any(|(other_name, other_value)| name == other_name && value == other_value)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Integer, JsonString, Object, Value};

    #[test]
    fn objects_compare_like_python_dicts_regardless_of_order() {
        let mut first = Object::new();
        first.insert("a", Value::Null);
        first.insert("b", Value::Bool(true));
        let mut second = Object::new();
        second.insert("b", Value::Bool(true));
        second.insert("a", Value::Null);
        assert_eq!(first, second);
    }

    #[test]
    fn insert_replaces_a_key_in_place() {
        let mut object = Object::new();
        object.insert("a", Value::Null);
        object.insert("b", Value::Null);
        assert_eq!(Some(Value::Null), object.insert("a", Value::Bool(false)));
        let keys: Vec<String> = object.iter().map(|(key, _)| key.to_string()).collect();
        assert_eq!(vec!["a", "b"], keys);
    }

    #[test]
    fn negative_zero_integer_is_zero() {
        assert_eq!(Integer::from(0_i64), Integer::from_literal(true, "0"));
    }

    #[test]
    fn an_integer_read_from_text_keeps_every_digit_of_a_json_integer_and_nothing_else() {
        let read = [
            "99999999999999999999",
            "-0",
            "-12",
            "0",
            "01",
            "1.0",
            "",
            "-",
            "+1",
        ]
        .map(|text| Integer::parse(text).map(|integer| integer.as_str().to_owned()));
        assert_eq!(
            [
                Some("99999999999999999999".to_owned()),
                Some("0".to_owned()),
                Some("-12".to_owned()),
                Some("0".to_owned()),
                None,
                None,
                None,
                None,
                None
            ],
            read
        );
    }

    #[test]
    fn an_integer_above_the_signed_range_keeps_its_digits() {
        assert_eq!("18446744073709551615", Integer::from(u64::MAX).as_str());
    }

    #[test]
    fn a_lone_surrogate_has_no_utf8_form() {
        assert_eq!(None, JsonString::from_units(vec![0xd83d]).to_utf8());
        assert_eq!(Some("é".to_owned()), JsonString::from("é").to_utf8());
    }
}
