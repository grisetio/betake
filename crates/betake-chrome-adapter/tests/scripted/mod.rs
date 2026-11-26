use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use betake_adapter_protocol::ops;
use betake_cdp::EXECUTABLE_IN_DIRECTORY;
use betake_chrome_adapter::pinned_version;

use crate::support::AdapterProcess;

static FAKES: AtomicU64 = AtomicU64::new(0);

pub struct FakeChromeDir {
    pub root: PathBuf,
}

impl FakeChromeDir {
    pub fn new(name: &str, body: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "betake-chrome-adapter-fake-{}-{}-{name}",
            std::process::id(),
            FAKES.fetch_add(1, Ordering::Relaxed)
        ));
        let executable = root.join(EXECUTABLE_IN_DIRECTORY);
        if let Some(parent) = executable.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(
            &executable,
            format!(
                "#!/bin/sh\nPATH='{}'\nFAKE='{}'\n{body}",
                std::env::var("PATH").unwrap(),
                root.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { root }
    }
}

impl Drop for FakeChromeDir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.root));
    }
}

pub struct Scripted {
    pub fake: FakeChromeDir,
}

impl Scripted {
    pub fn new(scenario: &str) -> Self {
        let fake = FakeChromeDir::new(
            scenario,
            &format!(
                "printf '%s %s\\n' \"$$\" \"$HOME\" > \"$FAKE/started\"\n\
                 exec '{}' '{}' '{scenario}' \"$FAKE/log\" <&3 >&4 3<&- 4>&-\n",
                env!("CARGO_BIN_EXE_betake-scripted-chrome"),
                pinned_version()
            ),
        );
        Self { fake }
    }

    pub fn logged(&self, method: &str) -> Vec<serde_json::Value> {
        let log = std::fs::read_to_string(self.fake.root.join("log")).unwrap_or_default();
        let written = log.rsplit_once('\n').map_or("", |(written, _)| written);
        written
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|logged| logged["method"] == method)
            .collect()
    }

    pub fn sent(&self, method: &str) -> Vec<serde_json::Value> {
        self.logged(method)
            .into_iter()
            .map(|logged| logged["params"].clone())
            .collect()
    }

    pub async fn started(&self) -> AdapterProcess {
        let mut adapter = AdapterProcess::spawn(Some(&self.fake.root));
        adapter.connect().await;
        adapter.next().await;
        assert_eq!(adapter.call(ops::Start {}).await.1, Ok(()));
        adapter
    }
}
