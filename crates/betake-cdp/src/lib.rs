mod browser;
mod command;
mod connection;
mod error;
mod event;
mod frame;
mod process;
pub mod protocol;

pub use browser::{Browser, EventStream, Page};
pub use command::{BrowserScope, Command, PageScope, Scope};
pub use connection::Pending;
pub use error::{Disconnect, Error, ExecutableProblem, Malformed};
pub use event::{Event, Unrecognized};
pub use process::{
    DIRECTORY_VARIABLE, EXECUTABLE_IN_DIRECTORY, Executable, LAB_PROXY_VARIABLE, LAUNCH_FLAGS,
    LabProxy, LaunchConfig, launch_flags,
};
