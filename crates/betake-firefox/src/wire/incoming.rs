use super::error::ExtensionError;
use super::event::{Event, IgnoredEvent};
use super::ids::RequestId;
use super::json::{Json, Object};

#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Response {
        id: RequestId,
        outcome: Result<Json, ExtensionError>,
    },
    Event(Result<Event, IgnoredEvent>),
    Ignored,
}

impl Incoming {
    pub fn decode(mut message: Object) -> Self {
        match message.text("type") {
            Some("response") => {
                let Some(id) = message
                    .get("id")
                    .and_then(Json::as_u64)
                    .and_then(RequestId::new)
                else {
                    return Self::Ignored;
                };
                let outcome = match message.get("error") {
                    Some(error) => Err(ExtensionError::decode(error)),
                    None => Ok(message.take("result").unwrap_or_default()),
                };
                Self::Response { id, outcome }
            }
            Some("event") => Self::Event(Event::decode(&message)),
            Some(_) | None => Self::Ignored,
        }
    }
}
