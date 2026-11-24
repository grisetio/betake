use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::locale::TextEncoding;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunFailure {
    Unstartable,
    TimedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkFailure {
    Missing,
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connector {
    pub name: String,
    pub status: Option<String>,
}

pub trait Host {
    fn find(&self, program: &str) -> Option<PathBuf>;

    fn run(
        &self,
        executable: &Path,
        arguments: &[&str],
        limit: Duration,
    ) -> Result<Vec<u8>, RunFailure>;

    fn text_encoding(&self) -> TextEncoding;

    fn variable(&self, name: &str) -> Option<String>;

    fn local_time_link(&self, local_time: &Path) -> Result<String, LinkFailure>;

    fn connectors(&self, directory: &Path) -> Vec<Connector>;

    fn logical_cores(&self) -> u32;
}
