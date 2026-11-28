use std::process::{Command, Stdio};

use super::plist::{self, Plist, PlistError};
use crate::registry::{CaseError, CaseOutcome};
use crate::suites::slice6a_firefox_launch::os_error;

pub const IOREG: &str = "/usr/sbin/ioreg";
pub const DISPLAY_COPROCESSORS_COMMAND: [&str; 7] =
    [IOREG, "-a", "-r", "-c", "AppleDCPExpert", "-d", "1"];
pub const HID_SYSTEM_COMMAND: [&str; 7] = [IOREG, "-a", "-r", "-c", "IOHIDSystem", "-d", "1"];
pub const NANOSECONDS_PER_SECOND: f64 = 1_000_000_000.0;

impl From<PlistError> for CaseError {
    fn from(error: PlistError) -> Self {
        Self::error("ExpatError", error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completed {
    pub status: i32,
    pub stdout: Vec<u8>,
}

pub fn run_command(command: &[&str]) -> CaseOutcome<Completed> {
    let Some((program, arguments)) = command.split_first() else {
        return Err(CaseError::error("ValueError", "empty command"));
    };
    let output = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(os_error)?;
    Ok(Completed {
        status: output.status.code().unwrap_or(-1),
        stdout: output.stdout,
    })
}

fn blank(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c))
}

fn list(parsed: &Plist) -> CaseOutcome<&[Plist]> {
    match parsed {
        Plist::Array(items) => Ok(items),
        Plist::Dict(_)
        | Plist::String(_)
        | Plist::Integer(_)
        | Plist::Real(_)
        | Plist::Bool(_)
        | Plist::Data(_)
        | Plist::Date(_) => Err(CaseError::error(
            "AttributeError",
            "the property list is not a list of registry entries",
        )),
    }
}

fn is_zero(state: Option<&Plist>) -> bool {
    match state {
        Some(Plist::Integer(number)) => *number == 0,
        Some(Plist::Real(number)) => *number == 0.0,
        Some(Plist::Bool(flag)) => !flag,
        Some(
            Plist::Dict(_) | Plist::Array(_) | Plist::String(_) | Plist::Data(_) | Plist::Date(_),
        )
        | None => false,
    }
}

pub fn displays_asleep(ioreg_plist: &[u8]) -> CaseOutcome<bool> {
    if blank(ioreg_plist) {
        return Ok(false);
    }
    let parsed = plist::loads(ioreg_plist)?;
    let coprocessors = list(&parsed)?;
    let mut states = coprocessors
        .iter()
        .map(|coprocessor| coprocessor.get("DCPPowerState"));
    let any = !coprocessors.is_empty();
    Ok(any && states.all(is_zero))
}

pub fn read_displays_asleep_with(
    run: impl FnOnce(&[&str]) -> CaseOutcome<Completed>,
) -> CaseOutcome<bool> {
    let completed = run(&DISPLAY_COPROCESSORS_COMMAND)?;
    if completed.status != 0 {
        return Ok(false);
    }
    displays_asleep(&completed.stdout)
}

pub fn read_displays_asleep() -> CaseOutcome<bool> {
    read_displays_asleep_with(run_command)
}

pub fn input_idle_seconds(ioreg_plist: &[u8]) -> CaseOutcome<Option<f64>> {
    if blank(ioreg_plist) {
        return Ok(None);
    }
    let parsed = plist::loads(ioreg_plist)?;
    let idle = list(&parsed)?
        .iter()
        .filter_map(|system| match system.get("HIDIdleTime") {
            Some(Plist::Integer(nanoseconds)) => Some(*nanoseconds),
            Some(Plist::Bool(flag)) => Some(i128::from(*flag)),
            Some(
                Plist::Dict(_)
                | Plist::Array(_)
                | Plist::String(_)
                | Plist::Real(_)
                | Plist::Data(_)
                | Plist::Date(_),
            )
            | None => None,
        })
        .min();
    Ok(idle.map(|nanoseconds| nanoseconds as f64 / NANOSECONDS_PER_SECOND))
}

pub fn read_input_idle_seconds_with(
    run: impl FnOnce(&[&str]) -> CaseOutcome<Completed>,
) -> CaseOutcome<Option<f64>> {
    let completed = run(&HID_SYSTEM_COMMAND)?;
    if completed.status != 0 {
        return Ok(None);
    }
    input_idle_seconds(&completed.stdout)
}

pub fn read_input_idle_seconds() -> CaseOutcome<Option<f64>> {
    read_input_idle_seconds_with(run_command)
}
