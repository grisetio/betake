mod browser;
mod command;
mod connection;
mod drift;
mod error;
mod event;
mod frame;
mod process;
pub mod protocol;

pub use browser::{Browser, BrowserEventStream, Page, PageEventStream};
pub use command::{BrowserScope, Command, PageProxyScope, Scope, TargetScope};
pub use drift::{
    PIN_JSON, PINNED_PROTOCOL_JSON, PROTOCOL_FILE_IN_DIRECTORY, ProtocolDrift, check_protocol_file,
    protocol_path_from_environment,
};
pub use error::{Disconnect, Error, ExecutableProblem, Malformed};
pub use event::{Event, PageEvent, Unrecognized};
pub use frame::TargetId;
pub use process::{
    DIRECTORY_VARIABLE, EXECUTABLE_IN_DIRECTORY, Executable, LAUNCH_FLAGS, LaunchOptions,
};
pub use protocol::playwright::{ContextId, PageProxyId};
