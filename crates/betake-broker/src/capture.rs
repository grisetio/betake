use std::io;
use std::path::PathBuf;
use std::time::Duration;

use betake_artifacts::{
    ArtifactId, ArtifactName, ArtifactStore, Captures, Downloads, ID_ATTEMPTS, Looks, StoreError,
    Wall as StoreWall,
};
use betake_core::{ErrorCode, Monotonic, SessionId, Span, Wall};
use betake_installation::DataDir;
use betake_journal::CapturePhase;
use betake_protocol::{Integer, JsonString};
use betake_registry::{Audience, Operation};
use thiserror::Error;

pub const MAX_CAPTURE: Span = Span::from_secs(60 * 60);
pub const CAPTURE_WARNING: &str = "Artifacts may contain authenticated page data. Keep them out of Git and ordinary agent context.";

pub(crate) fn store_wall(wall: Wall) -> StoreWall {
    StoreWall::from_micros(wall.as_micros())
}

pub(crate) fn random_ids() -> impl Iterator<Item = ArtifactId> {
    std::iter::repeat_with(|| {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes)
            .ok()
            .map(|()| ArtifactId::from_random(bytes))
    })
    .take(ID_ATTEMPTS)
    .flatten()
}

#[derive(Debug, Default)]
pub struct ArtifactStores {
    pub captures: Option<ArtifactStore<Captures>>,
    pub looks: Option<ArtifactStore<Looks>>,
    pub downloads: Option<ArtifactStore<Downloads>>,
    pub protected: Vec<PathBuf>,
}

impl ArtifactStores {
    pub fn open(data_dir: &DataDir, runtime_dir: &std::path::Path, now: Wall) -> Self {
        let now = store_wall(now);
        Self {
            captures: ArtifactStore::<Captures>::open(data_dir.capture_dir(), now).ok(),
            looks: ArtifactStore::<Looks>::open(data_dir.look_dir(), now).ok(),
            downloads: ArtifactStore::<Downloads>::open(data_dir.download_dir(), now).ok(),
            protected: vec![
                data_dir.capture_dir(),
                data_dir.look_dir(),
                data_dir.download_dir(),
                data_dir.path().to_owned(),
                runtime_dir.to_path_buf(),
            ],
        }
    }

    pub const fn has_capture_storage(&self) -> bool {
        self.captures.is_some()
    }

    pub const fn any_open(&self) -> bool {
        self.captures.is_some() || self.looks.is_some() || self.downloads.is_some()
    }

    pub fn write_capture(
        &mut self,
        session: SessionId,
        bytes: &[u8],
        now: Wall,
    ) -> Result<ArtifactId, StoreError> {
        let Some(store) = self.captures.as_mut() else {
            return Err(StoreError::Unavailable(io::Error::other(
                "capture storage is unavailable",
            )));
        };
        store.write(session, bytes, random_ids(), (), store_wall(now))
    }

    pub fn purge_captures(&mut self) -> Result<usize, CaptureRefusal> {
        let Some(store) = self.captures.as_mut() else {
            return Err(CaptureRefusal::StorageUnavailable);
        };
        store
            .purge()
            .map_err(|_| CaptureRefusal::StorageUnavailable)
    }

    pub fn write_download(
        &mut self,
        session: SessionId,
        bytes: &[u8],
        name: ArtifactName,
        now: Wall,
    ) -> Result<PathBuf, StoreError> {
        let Some(store) = self.downloads.as_mut() else {
            return Err(StoreError::Unavailable(io::Error::other(
                "download storage is unavailable",
            )));
        };
        match store.write(session, bytes, random_ids(), name.clone(), store_wall(now)) {
            Ok(id) => Ok(store.path_of(session, &id, &name)),
            Err(error) => {
                if !matches!(error, StoreError::TooLarge { .. }) {
                    self.downloads = None;
                }
                Err(error)
            }
        }
    }

    pub fn expire_all(&mut self, now: Wall) -> bool {
        let now = store_wall(now);
        let mut capture_failed = false;
        if let Some(store) = self.captures.as_mut()
            && store.expire(now).is_err()
        {
            self.captures = None;
            capture_failed = true;
        }
        if let Some(store) = self.looks.as_mut()
            && store.expire(now).is_err()
        {
            self.looks = None;
        }
        if let Some(store) = self.downloads.as_mut()
            && store.expire(now).is_err()
        {
            self.downloads = None;
        }
        capture_failed
    }

    pub fn next_expiry(&mut self, now: Wall) -> (Option<Duration>, bool) {
        let now = store_wall(now);
        let mut earliest: Option<Duration> = None;
        let mut capture_failed = false;
        let mut consider = |delay: Option<Duration>| {
            if let Some(delay) = delay {
                earliest = Some(earliest.map_or(delay, |current| current.min(delay)));
            }
        };
        if let Some(store) = self.captures.as_mut() {
            match store.until_next_expiry(now) {
                Ok(delay) => consider(delay),
                Err(_) => {
                    self.captures = None;
                    capture_failed = true;
                }
            }
        }
        if let Some(store) = self.looks.as_mut() {
            match store.until_next_expiry(now) {
                Ok(delay) => consider(delay),
                Err(_) => {
                    self.looks = None;
                }
            }
        }
        if let Some(store) = self.downloads.as_mut() {
            match store.until_next_expiry(now) {
                Ok(delay) => consider(delay),
                Err(_) => {
                    self.downloads = None;
                }
            }
        }
        (earliest, capture_failed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CaptureRefusal {
    #[error("capture operation must be a declared session operation")]
    NotASessionOperation,
    #[error("capture requires --next-failure and a duration no greater than one hour")]
    Unbounded,
    #[error("capture storage is unavailable")]
    StorageUnavailable,
}

impl CaptureRefusal {
    pub const fn code(self) -> ErrorCode {
        match self {
            Self::NotASessionOperation | Self::Unbounded | Self::StorageUnavailable => {
                ErrorCode::UnsupportedOperation
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Armed {
    operation: Operation,
    until: Monotonic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub operation: Operation,
    pub phase: CapturePhase,
}

#[derive(Debug, Default)]
pub struct Capture {
    armed: Option<Armed>,
}

pub struct Start<'a> {
    pub operation: &'a JsonString,
    pub duration_ms: &'a Integer,
    pub next_failure: bool,
    pub now: Monotonic,
    pub has_storage: bool,
}

impl Capture {
    pub const fn new() -> Self {
        Self { armed: None }
    }

    pub fn operation(&self) -> Option<Operation> {
        self.armed.map(|armed| armed.operation)
    }

    pub fn start(&mut self, start: &Start<'_>) -> Result<Vec<Change>, CaptureRefusal> {
        let operation = start
            .operation
            .to_utf8()
            .and_then(|name| Operation::named(&name))
            .filter(|operation| matches!(operation.command().audience, Audience::Model(_)))
            .ok_or(CaptureRefusal::NotASessionOperation)?;
        let duration_ms = start
            .duration_ms
            .as_i64()
            .and_then(|duration| u64::try_from(duration).ok())
            .filter(|duration| *duration <= MAX_CAPTURE.as_micros() / 1_000)
            .filter(|_| start.next_failure)
            .ok_or(CaptureRefusal::Unbounded)?;
        if !start.has_storage {
            return Err(CaptureRefusal::StorageUnavailable);
        }
        let mut changes: Vec<Change> = self.stop().into_iter().collect();
        self.armed = Some(Armed {
            operation,
            until: start.now.saturating_add(Span::from_millis(duration_ms)),
        });
        changes.push(Change {
            operation,
            phase: CapturePhase::Armed,
        });
        Ok(changes)
    }

    pub fn stop(&mut self) -> Option<Change> {
        self.armed.take().map(|armed| Change {
            operation: armed.operation,
            phase: CapturePhase::Stopped,
        })
    }

    pub fn storage_failed(&mut self) -> Option<Change> {
        self.armed.take().map(|armed| Change {
            operation: armed.operation,
            phase: CapturePhase::Failed,
        })
    }

    pub fn expire(&mut self, now: Monotonic) -> Option<Change> {
        let armed = self.armed.filter(|armed| now >= armed.until)?;
        self.armed = None;
        Some(Change {
            operation: armed.operation,
            phase: CapturePhase::Expired,
        })
    }

    pub fn take_matching(&mut self, operation: Operation) -> bool {
        if self.armed.is_some_and(|armed| armed.operation == operation) {
            self.armed = None;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use betake_core::{Command, Monotonic};
    use betake_journal::CapturePhase;
    use betake_protocol::{Integer, JsonString, Value};
    use betake_registry::Operation;
    use serde_json::json;

    use super::{Capture, CaptureRefusal, Change, Start};
    use crate::workspace::tests::{
        Scripted, advance, ask, ask_within, created, failed, move_wall, scenario_with_stores,
        session, succeeded, text,
    };

    fn start<'a>(
        operation: &'a JsonString,
        duration: &'a Integer,
        now: u64,
        has_storage: bool,
    ) -> Start<'a> {
        Start {
            operation,
            duration_ms: duration,
            next_failure: true,
            now: Monotonic::from_micros(now),
            has_storage,
        }
    }

    #[test]
    fn an_armed_capture_expires_once_its_duration_has_passed_on_the_clock() {
        let mut capture = Capture::new();
        let operation = JsonString::from("page.open");
        let duration = Integer::from(1_000_i64);
        let armed = capture.start(&start(&operation, &duration, 0, true));
        assert_eq!(
            Ok(vec![Change {
                operation: Operation::PageOpen,
                phase: CapturePhase::Armed,
            }]),
            armed
        );
        assert_eq!(None, capture.expire(Monotonic::from_micros(999_999)));
        assert_eq!(Some(Operation::PageOpen), capture.operation());
        assert_eq!(
            Some(Change {
                operation: Operation::PageOpen,
                phase: CapturePhase::Expired,
            }),
            capture.expire(Monotonic::from_micros(1_000_000))
        );
        assert_eq!(None, capture.operation());
    }

    #[test]
    fn a_second_start_stops_the_first_before_arming() {
        let mut capture = Capture::new();
        let duration = Integer::from(1_000_i64);
        let open = JsonString::from("page.open");
        let click = JsonString::from("page.click");
        let _ = capture.start(&start(&open, &duration, 0, true));
        let phases: Vec<CapturePhase> = capture
            .start(&start(&click, &duration, 0, true))
            .expect("armed")
            .into_iter()
            .map(|change| change.phase)
            .collect();
        assert_eq!(vec![CapturePhase::Stopped, CapturePhase::Armed], phases);
    }

    #[test]
    fn a_capture_is_refused_for_maintenance_commands_and_without_storage() {
        let duration = Integer::from(1_000_i64);
        let report = JsonString::from("detection.report");
        let open = JsonString::from("page.open");
        assert_eq!(
            Err(CaptureRefusal::NotASessionOperation),
            Capture::new().start(&start(&report, &duration, 0, true))
        );
        assert_eq!(
            Err(CaptureRefusal::StorageUnavailable),
            Capture::new().start(&start(&open, &duration, 0, false))
        );
        let mut unbounded = start(&open, &duration, 0, true);
        unbounded.next_failure = false;
        assert_eq!(
            Err(CaptureRefusal::Unbounded),
            Capture::new().start(&unbounded)
        );
    }

    #[test]
    fn matching_failure_stores_one_private_artifact_and_purge_removes_it() {
        let snapshot = json!({
            "url": "https://example.test/private",
            "document": {
                "entries": [
                    {
                        "kind": "node",
                        "depth": 0,
                        "role": "heading",
                        "name": "CAPTURE_SECRET",
                        "states": [],
                        "target": "t1",
                        "interactive": false
                    }
                ]
            }
        });
        let script = Scripted::able(
            "capture-failure-public",
            &["core", "observe"],
            &json!([
                {"operation": "start", "result": null},
                created("tab-1"),
                {"operation": "get_title", "result": "ok"},
                {"operation": "get_title", "error": {"kind": "failed", "code": "browser_crashed", "detail": "private failure text"}},
                {"operation": "check_health", "result": null},
                {"operation": "capture", "result": snapshot},
                {"operation": "get_title", "error": {"kind": "failed", "code": "browser_crashed", "detail": "second failure"}},
                {"operation": "check_health", "result": null},
                {"operation": "stop", "result": null}
            ]),
        );
        let capture_dir = script.directory().join("capture");
        scenario_with_stores(&script, |broker| async move {
            let s = session("cap");
            let started = ask(
                &broker,
                s,
                "c1",
                Command::CaptureStart {
                    operation: JsonString::from("page.get_title"),
                    duration_ms: Integer::from(60_000_i64),
                    next_failure: true,
                },
            )
            .await;
            assert!(text(succeeded(&started), "warning").contains("authenticated page data"));

            let ok = ask(&broker, s, "c2", Command::PageGetTitle { tab: None }).await;
            assert_eq!("ok", text(succeeded(&ok), "title"));
            assert!(
                std::fs::read_dir(&capture_dir)
                    .expect("dir")
                    .next()
                    .is_none()
            );

            let err1 = ask(&broker, s, "c3", Command::PageGetTitle { tab: None }).await;
            assert_eq!("browser_crashed", failed(&err1).0);

            let err2 = ask(&broker, s, "c4", Command::PageGetTitle { tab: None }).await;
            assert_eq!("browser_crashed", failed(&err2).0);

            let session_dir = capture_dir.join(s.to_string());
            let entries: Vec<_> = std::fs::read_dir(&session_dir)
                .expect("dir")
                .map(|entry| entry.expect("entry").path())
                .collect();
            assert_eq!(1, entries.len());
            let file = &entries[0];
            for directory in [&capture_dir, &session_dir] {
                assert_eq!(
                    0o700,
                    std::fs::metadata(directory)
                        .expect("meta")
                        .permissions()
                        .mode()
                        & 0o777
                );
            }
            assert_eq!(
                0o600,
                std::fs::metadata(file).expect("meta").permissions().mode() & 0o777
            );
            assert!(
                std::fs::read_to_string(file)
                    .expect("content")
                    .contains("CAPTURE_SECRET")
            );

            let status = ask(&broker, s, "c5", Command::CaptureStatus).await;
            assert_eq!(Some(&Value::Bool(false)), succeeded(&status).get("active"));
            assert_eq!(Some(&Value::Null), succeeded(&status).get("operation"));

            let purged = ask(&broker, s, "c6", Command::CapturePurge).await;
            assert_eq!(
                Some(&Value::Integer(Integer::from(1_i64))),
                succeeded(&purged).get("purged")
            );
            assert!(
                std::fs::read_dir(&capture_dir)
                    .expect("dir")
                    .next()
                    .is_none()
            );
        });
    }

    #[test]
    fn failure_on_a_private_tab_does_not_store_a_capture_artifact() {
        let script = Scripted::able(
            "capture-private-tab",
            &["core", "observe"],
            &json!([
                {"operation": "start", "result": null},
                created("tab-1"),
                {"operation": "get_title", "error": {"kind": "failed", "code": "browser_crashed", "detail": "boom"}},
                {"operation": "check_health", "result": null},
                {"operation": "stop", "result": null}
            ]),
        );
        let capture_dir = script.directory().join("capture");
        scenario_with_stores(&script, |broker| async move {
            let s = session("priv");
            let opened = ask(
                &broker,
                s,
                "p1",
                Command::TabNew {
                    private: true,
                    url: None,
                },
            )
            .await;
            let _ = succeeded(&opened);
            let armed = ask(
                &broker,
                s,
                "p2",
                Command::CaptureStart {
                    operation: JsonString::from("page.get_title"),
                    duration_ms: Integer::from(60_000_i64),
                    next_failure: true,
                },
            )
            .await;
            let _ = succeeded(&armed);
            let err = ask(&broker, s, "p3", Command::PageGetTitle { tab: None }).await;
            assert_eq!("browser_crashed", failed(&err).0);
            assert!(
                std::fs::read_dir(&capture_dir)
                    .expect("dir")
                    .next()
                    .is_none()
            );
            let status = ask(&broker, s, "p4", Command::CaptureStatus).await;
            assert_eq!(Some(&Value::Bool(false)), succeeded(&status).get("active"));
        });
    }

    #[test]
    fn stored_capture_expires_after_twenty_four_hours_on_the_retention_loop() {
        let snapshot = json!({
            "url": "https://example.test/expiring",
            "document": {
                "entries": [
                    {
                        "kind": "node",
                        "depth": 0,
                        "role": "heading",
                        "name": "EXPIRES_LATER",
                        "states": [],
                        "target": "t1",
                        "interactive": false
                    }
                ]
            }
        });
        let script = Scripted::able(
            "capture-retention",
            &["core", "observe"],
            &json!([
                {"operation": "start", "result": null},
                created("tab-1"),
                {"operation": "get_title", "error": {"kind": "failed", "code": "browser_crashed", "detail": "boom"}},
                {"operation": "check_health", "result": null},
                {"operation": "capture", "result": snapshot},
                {"operation": "stop", "result": null}
            ]),
        );
        let capture_dir = script.directory().join("capture");
        scenario_with_stores(&script, |broker| async move {
            let s = session("ret");
            let armed = ask(
                &broker,
                s,
                "r1",
                Command::CaptureStart {
                    operation: JsonString::from("page.get_title"),
                    duration_ms: Integer::from(60_000_i64),
                    next_failure: true,
                },
            )
            .await;
            let _ = succeeded(&armed);
            let err = ask_within(
                &broker,
                s,
                "r2",
                Command::PageGetTitle { tab: None },
                Some(5_000),
            )
            .await;
            let _ = failed(&err);
            let session_dir = capture_dir.join(s.to_string());
            assert_eq!(1, std::fs::read_dir(&session_dir).expect("dir").count());
            let minute = 60 * 1_000_000;
            move_wall(&broker, 24 * 60 * minute - 5 * minute / 2).await;
            advance(&broker, 5 * minute / 2 - 1).await;
            assert_eq!(1, std::fs::read_dir(&session_dir).expect("dir").count());
            advance(&broker, 1).await;
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            assert_eq!(0, std::fs::read_dir(&capture_dir).expect("dir").count());
        });
    }

    #[test]
    fn view_setup_returns_unsupported_operation_from_the_broker() {
        let script = Scripted::new("view-setup", &json!([]));
        scenario_with_stores(&script, |broker| async move {
            let reply = ask(&broker, session("v"), "v1", Command::ViewSetup).await;
            let (code, detail) = failed(&reply);
            assert_eq!("unsupported_operation", code);
            assert_eq!("operation 'view.setup' is not implemented", detail);
        });
    }
}
