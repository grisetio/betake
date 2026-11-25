use std::io;
use std::path::PathBuf;
use std::process::ExitStatus;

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
    #[error("the page session is detached")]
    Detached,
    #[error(transparent)]
    Disconnected(#[from] Disconnect),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExecutableProblem {
    #[error("the path is not absolute")]
    NotAbsolute,
    #[error("no file is there")]
    NotAFile,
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
}
