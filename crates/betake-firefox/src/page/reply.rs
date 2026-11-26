use super::target::{Target, element};
use crate::wire::json::{Json, Object};

static NULL: Json = Json::Null;

pub(crate) fn field<'reply>(object: &'reply Object, key: &str) -> &'reply Json {
    object.get(key).unwrap_or(&NULL)
}

pub(crate) fn int(value: &Json) -> Option<i64> {
    value.as_number().and_then(|number| number.as_i64())
}

pub(crate) fn number(value: &Json) -> Option<f64> {
    value
        .as_number()
        .and_then(|number| number.as_f64())
        .filter(|number| number.is_finite())
}

pub(crate) fn text(value: &Json) -> Option<&str> {
    value.as_str()
}

pub(crate) fn optional_text(value: &Json) -> Result<Option<&str>, ()> {
    match value {
        Json::Null => Ok(None),
        Json::String(text) => Ok(Some(text)),
        Json::Bool(_) | Json::Number(_) | Json::Array(_) | Json::Object(_) => Err(()),
    }
}

pub(crate) fn list(value: &Json) -> Option<&[Json]> {
    value.as_array()
}

pub(crate) fn object(value: &Json) -> Option<&Object> {
    value.as_object()
}

pub(crate) fn mapping(value: &Json) -> Option<&Object> {
    value
        .as_object()
        .filter(|object| element(object, 0).is_none())
}

pub(crate) fn target(value: &Json, frame: i64) -> Option<Target> {
    value.as_object().and_then(|object| element(object, frame))
}

pub(crate) fn is_true(value: &Json) -> bool {
    value.as_bool() == Some(true)
}

pub(crate) fn numbers<const COUNT: usize>(value: &Json) -> Option<[f64; COUNT]> {
    let items = list(value)?;
    if items.len() != COUNT {
        return None;
    }
    let mut found = [0.0; COUNT];
    for (slot, item) in found.iter_mut().zip(items) {
        *slot = number(item)?;
    }
    Some(found)
}
