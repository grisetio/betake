use std::io;
use std::path::PathBuf;
use std::process::ExitStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExecutableProblem {
    #[error("the path is not absolute")]
    NotAbsolute,
    #[error("no file is there")]
    NotAFile,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{path} cannot be the browser: {problem}")]
pub struct ExecutableError {
    pub path: PathBuf,
    pub problem: ExecutableProblem,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Disconnect {
    #[error("the browser exited with {0}")]
    Exited(ExitStatus),
    #[error("the browser exited and could not be reaped: {0}")]
    Unreaped(io::ErrorKind),
    #[error("the browser pipe failed: {0}")]
    Pipe(io::ErrorKind),
    #[error("the browser closed its pipe and was killed")]
    PipeClosed,
    #[error("unread events exceeded {limit} bytes, so the browser was killed")]
    Backlog { limit: usize },
    #[error("the browser sent a malformed message: {0}")]
    Malformed(Malformed),
    #[error("the client closed the browser")]
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Malformed {
    #[error("a message exceeds {limit} bytes")]
    TooLarge { limit: usize },
    #[error("a message is not JSON: {0}")]
    NotJson(String),
    #[error("a message is neither a reply nor an event")]
    NeitherReplyNorEvent,
    #[error("a reply has an invalid call id: {0}")]
    InvalidCallId(i64),
}
