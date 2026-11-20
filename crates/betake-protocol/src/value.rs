use std::fmt;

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
pub struct JsonString(Vec<u16>);

impl JsonString {
    pub(crate) fn from_units(units: Vec<u16>) -> Self {
        Self(units)
    }

    pub fn units(&self) -> &[u16] {
        &self.0
    }

    pub fn to_utf8(&self) -> Option<String> {
        String::from_utf16(&self.0).ok()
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
        let key = JsonString::from(key);
        self.0
            .iter()
            .find_map(|(name, value)| (*name == key).then_some(value))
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
    fn an_integer_above_the_signed_range_keeps_its_digits() {
        assert_eq!("18446744073709551615", Integer::from(u64::MAX).as_str());
    }

    #[test]
    fn a_lone_surrogate_has_no_utf8_form() {
        assert_eq!(None, JsonString::from_units(vec![0xd83d]).to_utf8());
        assert_eq!(Some("é".to_owned()), JsonString::from("é").to_utf8());
    }
}
