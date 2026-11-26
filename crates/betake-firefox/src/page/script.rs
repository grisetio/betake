use std::{slice, vec};

use betake_adapter_protocol::types::AdapterError;
use betake_adapter_protocol::{FiniteF64, Json as PageJson, JsonArray, JsonObject};

use super::fault::{Fault, Step};
use super::target::TOP_FRAME;
use super::{Host, Page};
use crate::wire::json::{Finite, Json, Number, Object};

enum OpenWire<'a> {
    Array(slice::Iter<'a, Json>, Vec<PageJson>),
    Object(vec::IntoIter<(&'a str, &'a Json)>, JsonObject, &'a str),
}

pub(crate) fn page_json(value: &Json) -> Step<PageJson> {
    let mut stack: Vec<OpenWire<'_>> = Vec::new();
    let mut descend = Some(value);
    loop {
        let done = match descend.take() {
            Some(Json::Array(items)) => {
                stack.push(OpenWire::Array(items.iter(), Vec::new()));
                None
            }
            Some(Json::Object(fields)) => {
                let fields: Vec<(&str, &Json)> = fields.iter().collect();
                stack.push(OpenWire::Object(fields.into_iter(), JsonObject::new(), ""));
                None
            }
            Some(Json::Null) => Some(PageJson::Null),
            Some(Json::Bool(flag)) => Some(PageJson::Bool(*flag)),
            Some(Json::String(text)) => Some(PageJson::String(text.clone())),
            Some(Json::Number(number)) => Some(match number.as_i64() {
                Some(integer) => PageJson::Int(integer),
                None if number.is_integer() => return Err(Fault::Malformed),
                None => PageJson::Float(
                    number
                        .as_f64()
                        .and_then(FiniteF64::new)
                        .ok_or(Fault::Malformed)?,
                ),
            }),
            None => match stack.pop() {
                Some(OpenWire::Array(_, built)) => Some(PageJson::Array(JsonArray::from(built))),
                Some(OpenWire::Object(_, built, _)) => Some(PageJson::Object(built)),
                None => return Ok(PageJson::Null),
            },
        };
        if let Some(done) = done {
            match stack.last_mut() {
                None => return Ok(done),
                Some(OpenWire::Array(_, built)) => built.push(done),
                Some(OpenWire::Object(_, built, key)) => {
                    built.insert(*key, done);
                }
            }
        }
        descend = match stack.last_mut() {
            None => return Ok(PageJson::Null),
            Some(OpenWire::Array(items, _)) => items.next(),
            Some(OpenWire::Object(fields, _, key)) => fields.next().map(|(name, item)| {
                *key = name;
                item
            }),
        };
    }
}

enum OpenPage<'a> {
    Array(slice::Iter<'a, PageJson>, Vec<Json>),
    Object(
        vec::IntoIter<(&'a str, &'a PageJson)>,
        Vec<(String, Json)>,
        &'a str,
    ),
}

pub(crate) fn wire_json(value: &PageJson) -> Json {
    let mut stack: Vec<OpenPage<'_>> = Vec::new();
    let mut descend = Some(value);
    loop {
        let done = match descend.take() {
            Some(PageJson::Array(items)) => {
                stack.push(OpenPage::Array(items.iter(), Vec::new()));
                None
            }
            Some(PageJson::Object(fields)) => {
                let fields: Vec<(&str, &PageJson)> = fields.iter().collect();
                stack.push(OpenPage::Object(fields.into_iter(), Vec::new(), ""));
                None
            }
            Some(PageJson::Null) => Some(Json::Null),
            Some(PageJson::Bool(flag)) => Some(Json::Bool(*flag)),
            Some(PageJson::Int(integer)) => Some(Json::Number(Number::from(*integer))),
            Some(PageJson::Float(float)) => {
                Some(Finite::new(float.get()).map_or(Json::Null, Json::from))
            }
            Some(PageJson::String(text)) => Some(Json::String(text.clone())),
            None => match stack.pop() {
                Some(OpenPage::Array(_, built)) => Some(Json::Array(built)),
                Some(OpenPage::Object(_, built, _)) => {
                    Some(Json::Object(Object::from_entries(built)))
                }
                None => return Json::Null,
            },
        };
        if let Some(done) = done {
            match stack.last_mut() {
                None => return done,
                Some(OpenPage::Array(_, built)) => built.push(done),
                Some(OpenPage::Object(_, built, key)) => built.push(((*key).to_owned(), done)),
            }
        }
        descend = match stack.last_mut() {
            None => return Json::Null,
            Some(OpenPage::Array(items, _)) => items.next(),
            Some(OpenPage::Object(fields, _, key)) => fields.next().map(|(name, item)| {
                *key = name;
                item
            }),
        };
    }
}

impl<H: Host> Page<'_, H> {
    pub async fn run_page_script(
        &mut self,
        script: &str,
        argument: &PageJson,
    ) -> Result<PageJson, AdapterError> {
        match self.run(TOP_FRAME, script, wire_json(argument), None).await {
            Ok(value) => page_json(&value).map_err(Fault::into_error),
            Err(fault) => Err(self
                .element_failure(fault, None, "the page script could not run")
                .await
                .into_error()),
        }
    }
}
