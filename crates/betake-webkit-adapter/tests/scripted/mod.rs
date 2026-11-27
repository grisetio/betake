use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use betake_adapter_protocol::ops;
use betake_webkit::{EXECUTABLE_IN_DIRECTORY, PINNED_PROTOCOL_JSON, PROTOCOL_FILE_IN_DIRECTORY};

use crate::support::AdapterProcess;

static FAKES: AtomicU64 = AtomicU64::new(0);

pub struct FakeWebKitDir {
    pub root: PathBuf,
}

impl FakeWebKitDir {
    pub fn new(name: &str, protocol_json: Option<&str>, body: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "betake-webkit-adapter-fake-{}-{}-{name}",
            std::process::id(),
            FAKES.fetch_add(1, Ordering::Relaxed)
        ));
        let executable = root.join(EXECUTABLE_IN_DIRECTORY);
        if let Some(parent) = executable.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        if let Some(protocol) = protocol_json {
            std::fs::write(root.join(PROTOCOL_FILE_IN_DIRECTORY), protocol).unwrap();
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

impl Drop for FakeWebKitDir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.root));
    }
}

pub struct Scripted {
    pub fake: FakeWebKitDir,
}

impl Scripted {
    pub fn new(scenario: &str) -> Self {
        let fake = FakeWebKitDir::new(
            scenario,
            Some(PINNED_PROTOCOL_JSON),
            &format!(
                "printf '%s %s\\n' \"$$\" \"$HOME\" > \"$FAKE/started\"\n\
                 printf '%s\\n' \"$@\" > \"$FAKE/args\"\n\
                 exec '{}' '{scenario}' \"$FAKE/log\" <&3 >&4 3<&- 4>&-\n",
                env!("CARGO_BIN_EXE_betake-scripted-webkit"),
            ),
        );
        Self { fake }
    }

    pub fn launch_args(&self) -> Vec<String> {
        std::fs::read_to_string(self.fake.root.join("args"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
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

    pub fn all_logged_count(&self) -> usize {
        let log = std::fs::read_to_string(self.fake.root.join("log")).unwrap_or_default();
        log.lines().count()
    }

    pub async fn started(&self) -> AdapterProcess {
        self.started_with(&[], &[]).await
    }

    pub async fn started_with(
        &self,
        extra_args: &[&str],
        extra_env: &[(&str, &str)],
    ) -> AdapterProcess {
        let mut adapter = AdapterProcess::spawn(Some(&self.fake.root), extra_args, extra_env);
        adapter.connect().await;
        adapter.next().await;
        assert_eq!(adapter.call(ops::Start {}).await.1, Ok(()));
        adapter
    }
}
