#![cfg(target_os = "linux")]

mod command;
pub mod linux;

pub use command::{Descriptor, SandboxedCommand};
