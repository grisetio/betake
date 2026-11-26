use std::fmt;

use thiserror::Error;

use crate::error_code::ErrorCode;
use crate::ids::TabId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestedTab {
    Tab(TabId),
    Unparsed(String),
}

impl RequestedTab {
    pub fn parse(text: &str) -> Self {
        TabId::parse(text).map_or_else(|| Self::Unparsed(text.to_owned()), Self::Tab)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HandoffError {
    #[error(
        "the person is still using tab {tab}: they sent input to it in the last \
         {active_seconds} seconds; do not take it back now and do not retry; end your turn \
         and wait for their reply in chat, then take it back once"
    )]
    PersonStillActive { tab: TabId, active_seconds: u16 },
    #[error(
        "the tab changed during its handoff; run betake read on it first, or act on a ref \
         from that tab's latest read, find, or look"
    )]
    HandedBack,
    #[error(
        "tab {} is not handed over and no handoff of it is left to take back",
        TabOrCurrent(.tab.as_ref())
    )]
    NothingToTakeBack { tab: Option<RequestedTab> },
}

impl HandoffError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::PersonStillActive { .. } => ErrorCode::TabHandedOver,
            Self::HandedBack => ErrorCode::BrowserStateChanged,
            Self::NothingToTakeBack { .. } => ErrorCode::NotFound,
        }
    }
}

struct TabOrCurrent<'a>(Option<&'a RequestedTab>);

impl fmt::Display for TabOrCurrent<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(RequestedTab::Tab(tab)) => write!(formatter, "{tab}"),
            Some(RequestedTab::Unparsed(text)) if !text.is_empty() => formatter.write_str(text),
            Some(RequestedTab::Unparsed(_)) | None => formatter.write_str("current"),
        }
    }
}
