use betake_adapter_protocol::types::{
    AdapterError, DiagnosticStage, DriverFailure, ErrorCode, ObservationFailed, ObservationFailure,
    PlainFailure, SanitizedCause, Unexpected,
};
use betake_observation::BROWSER_PAGE_DETAIL;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Error)]
pub(crate) enum Fault {
    #[error("the element went stale")]
    Stale,
    #[error("the page's document went away")]
    Gone,
    #[error("the page script threw")]
    Thrown,
    #[error("the browser returned a malformed reply")]
    Malformed,
    #[error("{}", BROWSER_PAGE_DETAIL)]
    BrowserPage,
    #[error("the tab shows the file viewer")]
    Viewer,
    #[error("{0:?}")]
    Adapter(AdapterError),
}

pub(crate) type Step<T> = Result<T, Fault>;

impl From<AdapterError> for Fault {
    fn from(error: AdapterError) -> Self {
        match error {
            AdapterError::ViewerShown => Self::Viewer,
            other @ (AdapterError::Failed(_)
            | AdapterError::DriverFailure(_)
            | AdapterError::Covered(_)
            | AdapterError::NavigationFailed(_)
            | AdapterError::LaunchFailed(_)
            | AdapterError::AddonRefused(_)
            | AdapterError::MachineSetupFailed(_)
            | AdapterError::ObservationFailed(_)
            | AdapterError::UnsupportedCodec
            | AdapterError::DeadlineExpired
            | AdapterError::Cancelled
            | AdapterError::Unexpected(_)) => Self::Adapter(other),
        }
    }
}

impl Fault {
    pub(crate) fn in_page(&self) -> bool {
        matches!(
            self,
            Self::Stale | Self::Gone | Self::Thrown | Self::Malformed
        )
    }

    pub(crate) fn passes(&self) -> bool {
        !self.in_page()
    }

    pub(crate) fn is_deadline(&self) -> bool {
        matches!(self, Self::Adapter(AdapterError::DeadlineExpired))
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        matches!(self, Self::Adapter(AdapterError::Cancelled))
    }

    pub(crate) fn into_error(self) -> AdapterError {
        match self {
            Self::BrowserPage => failed(ErrorCode::BrowserPage, &self.to_string()),
            Self::Viewer => AdapterError::ViewerShown,
            Self::Adapter(error) => error,
            Self::Stale | Self::Gone | Self::Thrown | Self::Malformed => {
                unexpected(&self.to_string())
            }
        }
    }

    pub(crate) fn observation_error(self) -> AdapterError {
        match self {
            Self::BrowserPage => observation(ObservationFailure::BrowserPage),
            Self::Viewer => observation(ObservationFailure::FileViewer),
            Self::Adapter(error) => error,
            Self::Stale => observation(ObservationFailure::TargetDetached),
            Self::Gone | Self::Thrown | Self::Malformed => {
                observation(ObservationFailure::AccessibilityCapture)
            }
        }
    }
}

fn unexpected(detail: &str) -> AdapterError {
    AdapterError::Unexpected(Unexpected {
        detail: detail.to_owned(),
    })
}

pub(crate) fn observation(failure: ObservationFailure) -> AdapterError {
    AdapterError::ObservationFailed(ObservationFailed { failure })
}

pub(crate) fn failed(code: ErrorCode, detail: &str) -> AdapterError {
    AdapterError::Failed(PlainFailure {
        code,
        detail: detail.to_owned(),
    })
}

pub(crate) fn refused(code: ErrorCode, detail: &str) -> Fault {
    Fault::Adapter(failed(code, detail))
}

pub(crate) fn detached() -> Fault {
    refused(ErrorCode::StaleRef, "element is detached")
}

pub(crate) fn page_failure(detail: &str) -> Fault {
    Fault::Adapter(AdapterError::DriverFailure(DriverFailure {
        stage: DiagnosticStage::Transport,
        cause: SanitizedCause::EnginePageFailure,
        code: ErrorCode::ObservationFailed,
        detail: detail.to_owned(),
    }))
}
