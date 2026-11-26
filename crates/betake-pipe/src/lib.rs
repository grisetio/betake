mod error;
mod frame;
mod process;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
mod transport;

pub use error::{Disconnect, ExecutableError, ExecutableProblem, Malformed};
pub use frame::{CallId, DELIMITER, MAX_MESSAGE_BYTES, ReplyError, Splitter, encode};
pub use process::{Executable, Launched, Owner, launch};
pub use transport::{
    Backlog, ChannelClosed, EVENT_BACKLOG_BYTES, EventReceiver, EventSender, Exit, Handler, Peer,
    PipeTransport, Teardown, lock,
};
