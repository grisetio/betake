use std::path::{Path, PathBuf};

pub mod behaviour;
pub mod browser;
pub mod detection;
pub mod fields;
pub mod host;
pub mod manifest;
pub mod plist;
pub mod presented_device;
pub mod problems;
pub mod python;
pub mod serial;
pub mod server;
pub mod webgpu;
pub mod zip;

pub fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}
