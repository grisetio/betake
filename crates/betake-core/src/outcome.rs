use betake_protocol::MAX_FRAME_BYTES;
use thiserror::Error;

use crate::error_code::ErrorCode;

const BYTES_PER_MIB: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum OutcomeError {
    #[error("request exceeded its execution timeout")]
    TimedOut,
    #[error("request exceeded its execution timeout")]
    TimedOutAfterInput,
    #[error("request failed unexpectedly")]
    FailedUnexpectedly,
    #[error("request failed unexpectedly")]
    FailedAfterInput,
    #[error(
        "result exceeds the {} MiB protocol frame limit; narrow the request",
        MAX_FRAME_BYTES / BYTES_PER_MIB
    )]
    FrameTooLarge,
    #[error("request was not found")]
    RequestNotFound,
}

impl OutcomeError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::TimedOut => ErrorCode::WaitTimeout,
            Self::TimedOutAfterInput | Self::FailedAfterInput => ErrorCode::UnknownOutcome,
            Self::FailedUnexpectedly => ErrorCode::BrowserCrashed,
            Self::FrameTooLarge => ErrorCode::OutputTooLarge,
            Self::RequestNotFound => ErrorCode::NotFound,
        }
    }
}
