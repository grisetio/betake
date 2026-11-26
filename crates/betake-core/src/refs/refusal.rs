use std::fmt;

use betake_observation::{
    DescribedElement, Escape, ObservationError, ObservationKind, Ref, Role, json_quoted,
};
use thiserror::Error;

use crate::error_code::ErrorCode;

const CONTROL_SEPARATOR: &str = "; ";
const NO_REF: &str = "-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedControl {
    pub reference: Option<Ref>,
    pub role: Role,
    pub name: Option<String>,
}

impl ListedControl {
    pub(crate) fn of(reference: Option<Ref>, element: &DescribedElement) -> Self {
        Self {
            reference,
            role: element.descriptor.role.clone(),
            name: element.descriptor.name.clone(),
        }
    }
}

impl fmt::Display for ListedControl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.reference {
            Some(reference) => write!(formatter, "{reference}")?,
            None => formatter.write_str(NO_REF)?,
        }
        write!(formatter, " {}", self.role)?;
        match &self.name {
            Some(name) => write!(formatter, " {}", json_quoted(name, Escape::Controls)),
            None => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RefRefusal {
    #[error("ref was not found")]
    Unknown,
    #[error("ref is stale")]
    Stale,
    #[error("ref is stale: a later {} replaced it{}", .by.as_str(), same_element(*.now))]
    Superseded {
        by: ObservationKind,
        now: Option<Ref>,
    },
    #[error("element is detached")]
    Detached,
    #[error(
        "element was replaced and no single match remains; current controls: {}",
        listed(.controls)
    )]
    Replaced { controls: Vec<ListedControl> },
}

impl RefRefusal {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Unknown => ErrorCode::NotFound,
            Self::Stale | Self::Superseded { .. } | Self::Detached | Self::Replaced { .. } => {
                ErrorCode::StaleRef
            }
        }
    }
}

fn same_element(now: Option<Ref>) -> String {
    now.map_or_else(String::new, |now| {
        format!("; the same element is now {now}")
    })
}

fn listed(controls: &[ListedControl]) -> String {
    controls
        .iter()
        .map(ListedControl::to_string)
        .collect::<Vec<_>>()
        .join(CONTROL_SEPARATOR)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ObservationRefusal {
    #[error("captured observation data was malformed")]
    Malformed,
    #[error("{}", betake_observation::PAGE_NOT_OBSERVABLE_DETAIL)]
    NotObservable,
    #[error("{}", betake_observation::VIEWER_DETAIL)]
    FileViewer,
    #[error("browser observation failed")]
    BrowserCrashed,
    #[error("{}", betake_observation::BROWSER_PAGE_DETAIL)]
    BrowserPage,
    #[error("the page changed while it was observed; re-observe before acting")]
    PageChanged,
    #[error("full output exceeds the 16 MiB ceiling; narrow the request")]
    FullOutputTooLarge,
    #[error("ref is stale")]
    StaleRef,
    #[error("ref was not found")]
    RefNotFound,
}

impl ObservationRefusal {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Malformed | Self::NotObservable | Self::FileViewer => {
                ErrorCode::ObservationFailed
            }
            Self::BrowserCrashed => ErrorCode::BrowserCrashed,
            Self::BrowserPage => ErrorCode::BrowserPage,
            Self::PageChanged => ErrorCode::BrowserStateChanged,
            Self::FullOutputTooLarge => ErrorCode::OutputTooLarge,
            Self::StaleRef => ErrorCode::StaleRef,
            Self::RefNotFound => ErrorCode::NotFound,
        }
    }
}

impl From<ObservationError> for ObservationRefusal {
    fn from(error: ObservationError) -> Self {
        match error {
            ObservationError::MalformedCapture
            | ObservationError::MalformedMatches
            | ObservationError::AdapterFailed => Self::Malformed,
            ObservationError::NotObservable => Self::NotObservable,
            ObservationError::FileViewer => Self::FileViewer,
            ObservationError::BrowserCrashed => Self::BrowserCrashed,
            ObservationError::BrowserPage => Self::BrowserPage,
            ObservationError::StaleRef => Self::StaleRef,
            ObservationError::RefNotFound => Self::RefNotFound,
            ObservationError::StateChanged => Self::PageChanged,
            ObservationError::OutputTooLarge => Self::FullOutputTooLarge,
        }
    }
}
