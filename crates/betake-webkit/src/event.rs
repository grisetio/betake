use crate::frame::TargetId;
pub use crate::protocol::ProtocolEvent as Event;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unrecognized {
    pub method: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PageEvent {
    Proxy(Event),
    Target { target_id: TargetId, event: Event },
}
