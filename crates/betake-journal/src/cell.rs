use rusqlite::types::{Value as SqlValue, ValueRef};

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Value {
    Integer(i64),
    Text(String),
}

#[derive(Debug)]
pub(crate) struct Undecodable;

impl Cell {
    pub(crate) fn read(value: ValueRef<'_>) -> Result<Cell, Undecodable> {
        Ok(match value {
            ValueRef::Null => Cell::Null,
            ValueRef::Integer(integer) => Cell::Integer(integer),
            ValueRef::Real(real) => Cell::Real(real),
            ValueRef::Text(text) => {
                Cell::Text(String::from_utf8(text.to_vec()).map_err(|_| Undecodable)?)
            }
            ValueRef::Blob(blob) => Cell::Blob(blob.to_vec()),
        })
    }

    pub(crate) fn text(&self) -> Option<&str> {
        match self {
            Cell::Text(text) => Some(text),
            Cell::Null | Cell::Integer(_) | Cell::Real(_) | Cell::Blob(_) => None,
        }
    }

    pub(crate) fn integer(&self) -> Option<i64> {
        match self {
            Cell::Integer(integer) => Some(*integer),
            Cell::Null | Cell::Real(_) | Cell::Text(_) | Cell::Blob(_) => None,
        }
    }

    pub(crate) fn is_null(&self) -> bool {
        matches!(self, Cell::Null)
    }

    pub(crate) fn is_truthy(&self) -> bool {
        match self {
            Cell::Null => false,
            Cell::Integer(integer) => *integer != 0,
            Cell::Real(real) => *real != 0.0,
            Cell::Text(text) => !text.is_empty(),
            Cell::Blob(blob) => !blob.is_empty(),
        }
    }

    pub(crate) fn equals_integer(&self, expected: i64) -> bool {
        match self {
            Cell::Integer(integer) => *integer == expected,
            Cell::Real(real) => {
                real.fract() == 0.0
                    && (i64::MIN as f64..i64::MAX as f64).contains(real)
                    && *real as i64 == expected
            }
            Cell::Null | Cell::Text(_) | Cell::Blob(_) => false,
        }
    }

    pub(crate) fn matches(&self, expected: Option<&Value>) -> bool {
        match expected {
            None => self.is_null(),
            Some(Value::Integer(integer)) => self.equals_integer(*integer),
            Some(Value::Text(expected)) => self.text() == Some(expected.as_str()),
        }
    }
}

impl Value {
    pub(crate) fn sql(value: Option<&Value>) -> SqlValue {
        match value {
            None => SqlValue::Null,
            Some(Value::Integer(integer)) => SqlValue::Integer(*integer),
            Some(Value::Text(text)) => SqlValue::Text(text.clone()),
        }
    }
}
