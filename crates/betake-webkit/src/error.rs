use std::io;
use std::path::PathBuf;

use betake_pipe::ExecutableError;
pub use betake_pipe::{Disconnect, ExecutableProblem, Malformed};

use crate::frame::TargetId;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("{path} cannot be the browser: {problem}")]
    Executable {
        path: PathBuf,
        problem: ExecutableProblem,
    },
    #[error("the browser could not start: {0}")]
    Launch(io::ErrorKind),
    #[error("the browser refused {method} with {code}: {message}")]
    Refused {
        method: &'static str,
        code: i64,
        message: String,
    },
    #[error("the reply to {method} does not match its type: {detail}")]
    UnexpectedReply {
        method: &'static str,
        detail: String,
    },
    #[error("{method} could not be encoded: {detail}")]
    Unencodable {
        method: &'static str,
        detail: String,
    },
    #[error("the page proxy is detached")]
    Detached,
    #[error("the page has no active target")]
    NoTarget,
    #[error("target {target_id} was destroyed (crashed: {crashed})")]
    TargetDestroyed { target_id: TargetId, crashed: bool },
    #[error(transparent)]
    Disconnected(#[from] Disconnect),
}

impl From<ExecutableError> for Error {
    fn from(error: ExecutableError) -> Self {
        Self::Executable {
            path: error.path,
            problem: error.problem,
        }
    }
}
