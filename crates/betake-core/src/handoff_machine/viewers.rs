use std::collections::VecDeque;
use std::fmt;

use betake_protocol::{JsonString, Object, Value};

use super::custody::HandoffOutcome;
use crate::hex;

pub const MAX_SUPERSEDED: usize = 32;

const CLOSE_NORMAL: u16 = 1000;
const CLOSE_REPLACED: u16 = 4002;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewerId(u64);

impl ViewerId {
    pub const fn new(connection: u64) -> Self {
        Self(connection)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewerIdentity([u8; 16]);

impl ViewerIdentity {
    pub fn parse(text: &str) -> Option<Self> {
        hex::parse_lower(text).map(Self)
    }
}

impl fmt::Debug for ViewerIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ViewerIdentity(..)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Replaced {
    pub viewer: ViewerId,
    pub resumed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrival {
    Ending,
    Superseded,
    Admitted { replaces: Option<Replaced> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Farewell {
    Ended(HandoffOutcome),
    Replaced,
    Quiet,
}

impl Farewell {
    pub fn message(self) -> Option<Object> {
        let mut message = Object::new();
        match self {
            Self::Ended(outcome) => {
                message.insert("type", text("ended"));
                message.insert("outcome", text(outcome.as_str()));
            }
            Self::Replaced => {
                message.insert("type", text("replaced"));
            }
            Self::Quiet => return None,
        }
        Some(message)
    }

    pub const fn close_code(self) -> u16 {
        match self {
            Self::Ended(_) | Self::Quiet => CLOSE_NORMAL,
            Self::Replaced => CLOSE_REPLACED,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Viewer {
    id: ViewerId,
    identity: Option<ViewerIdentity>,
}

#[derive(Debug, Default)]
pub struct Viewers {
    current: Option<Viewer>,
    replaced: Vec<Replaced>,
    superseded: VecDeque<ViewerIdentity>,
}

impl Viewers {
    pub const fn viewing(&self) -> bool {
        self.current.is_some()
    }

    pub fn current(&self) -> Option<ViewerId> {
        self.current.map(|viewer| viewer.id)
    }

    pub(super) fn arrives(&mut self, id: ViewerId, identity: Option<ViewerIdentity>) -> Arrival {
        if identity.is_some_and(|identity| self.superseded.contains(&identity)) {
            return Arrival::Superseded;
        }
        let replaces = self
            .current
            .replace(Viewer { id, identity })
            .map(|earlier| {
                let resumed = identity.is_some() && earlier.identity == identity;
                if let (false, Some(left)) = (resumed, earlier.identity) {
                    if self.superseded.len() == MAX_SUPERSEDED {
                        self.superseded.pop_front();
                    }
                    self.superseded.push_back(left);
                }
                Replaced {
                    viewer: earlier.id,
                    resumed,
                }
            });
        self.replaced.extend(replaces);
        Arrival::Admitted { replaces }
    }

    pub(super) fn left(&mut self, id: ViewerId) -> Farewell {
        if self.current() == Some(id) {
            self.current = None;
        }
        let replaced = self
            .replaced
            .iter()
            .position(|replaced| replaced.viewer == id)
            .map(|index| self.replaced.swap_remove(index));
        match replaced {
            Some(Replaced { resumed: false, .. }) => Farewell::Replaced,
            Some(Replaced { resumed: true, .. }) | None => Farewell::Quiet,
        }
    }
}

fn text(value: &str) -> Value {
    Value::String(JsonString::from(value))
}
