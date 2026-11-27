pub mod chrome;
mod command;
#[cfg(target_os = "linux")]
pub mod linux;
pub mod macos;

#[cfg(target_os = "linux")]
pub use command::Descriptor;
pub use command::SandboxedCommand;
