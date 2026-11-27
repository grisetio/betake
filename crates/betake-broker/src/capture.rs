use betake_core::{ErrorCode, Monotonic, Span};
use betake_journal::CapturePhase;
use betake_protocol::{Integer, JsonString};
use betake_registry::{Audience, Operation};
use thiserror::Error;

pub const MAX_CAPTURE: Span = Span::from_secs(60 * 60);
pub const CAPTURE_WARNING: &str = "Artifacts may contain authenticated page data. Keep them out of Git and ordinary agent context.";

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

#[derive(Debug)]
pub struct Capture {
    storage: bool,
    armed: Option<Armed>,
}

pub struct Start<'a> {
    pub operation: &'a JsonString,
    pub duration_ms: &'a Integer,
    pub next_failure: bool,
    pub now: Monotonic,
}

impl Capture {
    pub const fn new(storage: bool) -> Self {
        Self {
            storage,
            armed: None,
        }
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
        if !self.storage {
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

    pub fn expire(&mut self, now: Monotonic) -> Option<Change> {
        let armed = self.armed.filter(|armed| now >= armed.until)?;
        self.armed = None;
        Some(Change {
            operation: armed.operation,
            phase: CapturePhase::Expired,
        })
    }
}

#[cfg(test)]
mod tests {
    use betake_core::Monotonic;
    use betake_journal::CapturePhase;
    use betake_protocol::{Integer, JsonString};
    use betake_registry::Operation;

    use super::{Capture, CaptureRefusal, Change, Start};

    fn start<'a>(operation: &'a JsonString, duration: &'a Integer, now: u64) -> Start<'a> {
        Start {
            operation,
            duration_ms: duration,
            next_failure: true,
            now: Monotonic::from_micros(now),
        }
    }

    #[test]
    fn an_armed_capture_expires_once_its_duration_has_passed_on_the_clock() {
        let mut capture = Capture::new(true);
        let operation = JsonString::from("page.open");
        let duration = Integer::from(1_000_i64);
        let armed = capture.start(&start(&operation, &duration, 0));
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
        let mut capture = Capture::new(true);
        let duration = Integer::from(1_000_i64);
        let open = JsonString::from("page.open");
        let click = JsonString::from("page.click");
        let _ = capture.start(&start(&open, &duration, 0));
        let phases: Vec<CapturePhase> = capture
            .start(&start(&click, &duration, 0))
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
            Capture::new(true).start(&start(&report, &duration, 0))
        );
        assert_eq!(
            Err(CaptureRefusal::StorageUnavailable),
            Capture::new(false).start(&start(&open, &duration, 0))
        );
        let mut unbounded = start(&open, &duration, 0);
        unbounded.next_failure = false;
        assert_eq!(
            Err(CaptureRefusal::Unbounded),
            Capture::new(true).start(&unbounded)
        );
    }
}
