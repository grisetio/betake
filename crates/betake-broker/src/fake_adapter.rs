use std::path::{Path, PathBuf};

use crate::adapter_client::AdapterCommand;

pub(crate) fn launches(directory: &Path) -> AdapterCommand {
    AdapterCommand::new(
        program(),
        [PathBuf::from("--launch-dir"), directory.to_path_buf()],
    )
}

fn program() -> PathBuf {
    let path = std::env::current_exe()
        .ok()
        .and_then(|test| Some(test.parent()?.parent()?.join("betake-fake-adapter")))
        .unwrap_or_default();
    assert!(
        path.is_file(),
        "betake-fake-adapter is not built beside the broker's tests; run the whole workspace's tests, or cargo build --locked --bins first"
    );
    path
}
