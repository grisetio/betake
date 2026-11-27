use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use betake_adapter_protocol::types::MachineReport as WireMachineReport;
use betake_core::{BrowserGeneration, SessionId};
use betake_journal::{Context, IdentityField as JournalField, Kind, MachineIdentity as JournalRow};
use betake_machine::{IdentityField, MachineIdentity, MachineSetup, SetupReport};
use betake_protocol::Warning;
use tokio::sync::{Mutex as AsyncMutex, oneshot};

use crate::broker::Broker;
use crate::failure::RequestFailure;
use crate::json::compact;
use crate::workspace::warning;

pub const NO_MEASURED_IDENTITY: &str = "this browser engine presents no measured machine identity";
pub const MACHINE_IDENTITY_SET_UP: &str = "machine_identity_set_up";
pub const MACHINE_IDENTITY_CHANGED: &str = "machine_identity_changed";

pub struct MachineManager {
    setup: Option<Arc<AsyncMutex<MachineSetup>>>,
    reports: RefCell<Vec<SetupReport>>,
    notices: RefCell<Vec<Warning>>,
}

impl MachineManager {
    pub fn new(setup: Option<MachineSetup>) -> Self {
        Self {
            setup: setup.map(|setup| Arc::new(AsyncMutex::new(setup))),
            reports: RefCell::new(Vec::new()),
            notices: RefCell::new(Vec::new()),
        }
    }

    pub fn adopt(&self, wire: &WireMachineReport) {
        if self.setup.is_none() {
            return;
        }
        let Some(identity) = decode_identity(&wire.identity) else {
            return;
        };
        let previous = match &wire.previous {
            Some(previous) => {
                let Some(decoded) = decode_identity(previous) else {
                    return;
                };
                Some(decoded)
            }
            None => None,
        };
        self.reports
            .borrow_mut()
            .push(SetupReport::new(previous, identity, wire.built_in_display));
    }

    pub fn take_reports(&self) -> Vec<SetupReport> {
        std::mem::take(&mut *self.reports.borrow_mut())
    }

    pub fn record_reports(
        &self,
        broker: &Broker,
        base: Option<&Context>,
        generation: BrowserGeneration,
        notify: bool,
    ) {
        for report in self.take_reports() {
            let context = broker.system_context(base, Some(generation));
            for change in report.changes() {
                if let Some(field) = journal_field(change.field) {
                    broker.append(
                        context.clone(),
                        Kind::MachineIdentity(JournalRow {
                            field,
                            old: change.old,
                            new: change.new,
                        }),
                    );
                }
            }
            if notify
                && let Some(notice) = report.notice()
                && let Some(built) = warning(
                    if report.set_up() {
                        MACHINE_IDENTITY_SET_UP
                    } else {
                        MACHINE_IDENTITY_CHANGED
                    },
                    notice,
                    Vec::new(),
                )
            {
                self.notices.borrow_mut().push(built);
            }
        }
    }

    pub fn deliver_notices(
        &self,
        session: SessionId,
        warnings: &RefCell<HashMap<SessionId, Vec<Warning>>>,
    ) {
        let pending = std::mem::take(&mut *self.notices.borrow_mut());
        if pending.is_empty() {
            return;
        }
        warnings
            .borrow_mut()
            .entry(session)
            .or_default()
            .extend(pending);
    }

    pub async fn report(&self, stopped: bool) -> Result<String, RequestFailure> {
        let Some(setup) = self.setup.as_ref().map(Arc::clone) else {
            return Ok(NO_MEASURED_IDENTITY.to_owned());
        };
        let mut guard = setup.lock_owned().await;
        let (sender, receiver) = oneshot::channel();
        std::thread::Builder::new()
            .name("betake-machine-setup".to_owned())
            .spawn(move || {
                let result = if stopped {
                    guard.apply()
                } else {
                    guard.pending()
                };
                let reports = guard.take_reports();
                let _ = sender.send((result, reports));
            })
            .map_err(|error| RequestFailure::MachineSetup(error.to_string()))?;
        let (result, reports) = receiver
            .await
            .map_err(|_| RequestFailure::MachineSetup("machine setup did not answer".to_owned()))?;
        self.reports.borrow_mut().extend(reports);
        let report = result.map_err(|error| RequestFailure::MachineSetup(error.to_string()))?;
        Ok(report.text(stopped))
    }
}

fn decode_identity(value: &betake_adapter_protocol::Json) -> Option<MachineIdentity> {
    let betake_protocol::Value::Object(object) = value.to_value() else {
        return None;
    };
    let bytes = compact(&object)?;
    MachineIdentity::from_json_bytes(&bytes).ok()
}

const fn journal_field(field: IdentityField) -> Option<JournalField> {
    Some(match field {
        IdentityField::Screen => JournalField::Screen,
        IdentityField::Available => JournalField::Available,
        IdentityField::PixelRatio => JournalField::PixelRatio,
        IdentityField::ColourDepth => JournalField::ColourDepth,
        IdentityField::Hdr => JournalField::Hdr,
        IdentityField::RefreshRate => JournalField::RefreshRate,
        IdentityField::Graphics => JournalField::Graphics,
        IdentityField::Fonts => JournalField::Fonts,
        IdentityField::LogicalCores => JournalField::LogicalCores,
        IdentityField::TimeZone => JournalField::TimeZone,
        IdentityField::Languages => JournalField::Languages,
    })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use betake_adapter_protocol::types::MachineReport as WireMachineReport;
    use betake_core::{Command, SessionId, SessionValue, SupervisionPolicy};
    use betake_machine::{MachineSetup, MeasuredMachine};
    use betake_protocol::{JsonString, Outcome, RequestId, Value as Wire};
    use betake_registry::Operation;
    use serde_json::json;
    use tokio::runtime::Builder;
    use tokio::task::LocalSet;

    use super::{MACHINE_IDENTITY_SET_UP, NO_MEASURED_IDENTITY};
    use crate::adapter_client::AdapterCommand;
    use crate::broker::{Admitted, Broker, BrowserSetup, HandoffViewSetup, Submitted};
    use crate::clock::Clock;
    use crate::engine::Launcher;
    use crate::identity::random_uuid;
    use crate::recorder::Recorder;
    use crate::requests::Recorded;
    use crate::security::Security;
    use crate::usage::ClientUsage;

    fn sample_machine(time_zone: &str) -> MeasuredMachine {
        MeasuredMachine {
            display: None,
            fonts: vec!["Noto Serif".to_owned(), "DejaVu Sans".to_owned()],
            logical_cores: 4,
            time_zone: time_zone.to_owned(),
            languages: vec!["en-US".to_owned()],
        }
    }

    fn run_broker_test<Done: std::future::Future<Output = ()>>(
        name: &str,
        replies: serde_json::Value,
        machine_setup: Option<MachineSetup>,
        test: impl FnOnce(Rc<Broker>, PathBuf) -> Done,
    ) {
        let directory =
            std::env::temp_dir().join(format!("betake-machine-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("scratch");
        std::fs::write(
            directory.join("script-1.json"),
            json!({"replies": replies}).to_string(),
        )
        .expect("script");
        let clock = Clock::controllable();
        let recorder = Recorder::open(
            &directory.join("journal"),
            random_uuid().expect("uuid"),
            clock.wall(),
        )
        .expect("journal");
        let launcher = Launcher {
            command: AdapterCommand::new(
                std::env::var_os("PYTHON").map_or_else(|| "python3".into(), PathBuf::from),
                [
                    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boundary/broker/adapter.py"),
                    directory.clone(),
                ],
            ),
            config: None,
        };
        let setup = BrowserSetup {
            stores: crate::broker::ArtifactStores::default(),
            launcher: Some(launcher),
            security: Security::new(&directory, None),
            policy: SupervisionPolicy::default(),
            start_browser: false,
            classifier: betake_classifier::PageClassifier::load().expect("classifier"),
            account_sites: Vec::new(),
            handoff_view: HandoffViewSetup::NotSetUp,
            machine_setup,
            search_engines: Vec::new(),
            harness_control: false,
            lab: crate::lab::LabSettings::signed_in_only(),
        };
        let broker = Rc::new(Broker::new(clock, recorder, Vec::new(), setup));
        let runtime = Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .expect("runtime");
        LocalSet::new().block_on(&runtime, async {
            broker.start_housekeeping();
            test(Rc::clone(&broker), directory.clone()).await;
            broker.stop().await;
        });
        let _ = std::fs::remove_dir_all(&directory);
    }

    async fn ask(
        broker: &Rc<Broker>,
        session: SessionId,
        id: &str,
        operation: Operation,
        command: Command,
    ) -> Rc<Recorded> {
        let slot = broker.request_slot().await.expect("slot");
        let request_id = RequestId::new(&JsonString::from(id)).expect("id");
        let Submitted { mut progress, .. } = broker
            .submit(
                session,
                &request_id,
                Admitted::Ready {
                    operation,
                    command,
                    queue_deadline: betake_core::Deadline::new(broker.clock.monotonic(), 60_000),
                    execution_timeout_ms: Some(15_000),
                },
                ClientUsage::default(),
                slot,
            )
            .expect("submit");
        progress
            .wait_for(|progress| progress.terminal().is_some())
            .await
            .expect("terminal")
            .terminal()
            .cloned()
            .expect("terminal")
    }

    #[test]
    fn machine_setup_without_measured_identity_returns_clear_message() {
        run_broker_test("pinned", json!([]), None, |broker, _| async move {
            let session = SessionId::for_session(Some(&SessionValue::new("agent").expect("s")));
            let recorded = ask(
                &broker,
                session,
                "ms-1",
                Operation::MachineSetup,
                Command::MachineSetup,
            )
            .await;
            let Outcome::Succeeded(result) = &recorded.terminal.outcome else {
                panic!("expected success");
            };
            assert_eq!(
                Some(&Wire::String(JsonString::from(NO_MEASURED_IDENTITY))),
                result.get("report")
            );
        });
    }

    struct FixtureTimeZones {
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl FixtureTimeZones {
        fn install() -> Self {
            static LOCK: Mutex<()> = Mutex::new(());
            let lock = LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let zoneinfo =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/machine/zoneinfo");
            betake_machine::reset_time_zone_path(Some(vec![zoneinfo]));
            Self { _lock: lock }
        }
    }

    impl Drop for FixtureTimeZones {
        fn drop(&mut self) {
            betake_machine::reset_time_zone_path(None);
        }
    }

    #[test]
    fn machine_setup_applies_when_stopped_and_defers_when_running() {
        let _zones = FixtureTimeZones::install();
        let directory =
            std::env::temp_dir().join(format!("betake-machine-apply-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("dir");
        let measured = Arc::new(Mutex::new(sample_machine("UTC")));
        let measured_reader = Arc::clone(&measured);
        let setup = MachineSetup::new(&directory, None, move || {
            Ok(measured_reader.lock().expect("lock").clone())
        });
        let identity_path = setup.path().to_path_buf();

        run_broker_test(
            "apply",
            json!([
                {"operation": "start", "result": null},
                {"operation": "create_tab", "result": {"tab_id": "tab-1", "url": "about:blank", "title": ""}},
                {"operation": "stop", "result": null}
            ]),
            Some(setup),
            |broker, _| async move {
                let session = SessionId::for_session(Some(&SessionValue::new("agent").expect("s")));
                let stopped = ask(
                    &broker,
                    session,
                    "ms-1",
                    Operation::MachineSetup,
                    Command::MachineSetup,
                )
                .await;
                let Outcome::Succeeded(result) = &stopped.terminal.outcome else {
                    panic!("expected success");
                };
                assert!(identity_path.exists());
                let Some(Wire::String(report)) = result.get("report") else {
                    panic!("expected report");
                };
                assert!(
                    report.to_utf8().expect("utf8").contains("screen 1920x1080"),
                    "{report:?}"
                );
                assert!(stopped.terminal.warnings.is_empty());

                let opened = ask(
                    &broker,
                    session,
                    "t1",
                    Operation::TabNew,
                    Command::TabNew {
                        private: false,
                        url: None,
                    },
                )
                .await;
                assert!(matches!(opened.terminal.outcome, Outcome::Succeeded(_)));

                *measured.lock().expect("lock") = sample_machine("Europe/Paris");
                let while_running = ask(
                    &broker,
                    session,
                    "ms-2",
                    Operation::MachineSetup,
                    Command::MachineSetup,
                )
                .await;
                let Outcome::Succeeded(result) = &while_running.terminal.outcome else {
                    panic!("expected success");
                };
                let Some(Wire::String(report)) = result.get("report") else {
                    panic!("expected report");
                };
                assert!(
                    report.to_utf8().expect("utf8").contains("Europe/Paris"),
                    "{report:?}"
                );
                let stored = std::fs::read_to_string(&identity_path).expect("stored");
                assert!(stored.contains("\"UTC\""), "{stored}");
            },
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn machine_setup_reports_incompatible_identity_and_delivers_adopted_notices() {
        let _zones = FixtureTimeZones::install();
        let directory =
            std::env::temp_dir().join(format!("betake-machine-adopt-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("dir");
        let setup = MachineSetup::new(&directory, None, || Ok(sample_machine("UTC")));
        let identity_path = setup.path().to_path_buf();
        let valid_identity = {
            let mut probe = MachineSetup::new(&directory, None, || Ok(sample_machine("UTC")));
            probe.apply().expect("apply");
            let raw = std::fs::read_to_string(&identity_path).expect("read");
            std::fs::write(&identity_path, "{}").expect("corrupt");
            raw
        };

        run_broker_test(
            "adopt",
            json!([
                {"operation": "start", "result": null},
                {"operation": "create_tab", "result": {"tab_id": "tab-1", "url": "about:blank", "title": ""}},
                {"operation": "stop", "result": null}
            ]),
            Some(setup),
            |broker, _| async move {
                let session = SessionId::for_session(Some(&SessionValue::new("agent").expect("s")));
                let bad = ask(
                    &broker,
                    session,
                    "ms-bad",
                    Operation::MachineSetup,
                    Command::MachineSetup,
                )
                .await;
                let Outcome::Failed(error) = &bad.terminal.outcome else {
                    panic!("expected identity_incompatible failure");
                };
                assert_eq!(
                    Some("identity_incompatible"),
                    error.code.text().to_utf8().as_deref()
                );

                let mut framed = Vec::with_capacity(4 + valid_identity.len());
                framed.extend_from_slice(
                    &u32::try_from(valid_identity.len())
                        .expect("u32")
                        .to_be_bytes(),
                );
                framed.extend_from_slice(valid_identity.as_bytes());
                let object = betake_protocol::decode_frame(&framed).expect("object");
                let wire_json = betake_adapter_protocol::Json::from_page(&Wire::Object(object))
                    .expect("wire json");
                broker.machine.adopt(&WireMachineReport {
                    previous: None,
                    identity: wire_json,
                    built_in_display: true,
                });
                let generation = broker.lifecycle.borrow().generation();
                broker
                    .machine
                    .record_reports(&broker, None, generation, true);

                let opened = ask(
                    &broker,
                    session,
                    "t1",
                    Operation::TabNew,
                    Command::TabNew {
                        private: false,
                        url: None,
                    },
                )
                .await;
                assert!(matches!(opened.terminal.outcome, Outcome::Succeeded(_)));
                assert_eq!(1, opened.terminal.warnings.len());
                assert_eq!(
                    Some(MACHINE_IDENTITY_SET_UP),
                    opened.terminal.warnings[0].code.text().to_utf8().as_deref()
                );
            },
        );
        let _ = std::fs::remove_dir_all(&directory);
    }
}
