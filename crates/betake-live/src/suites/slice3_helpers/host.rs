use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;

use crate::process_table::{ProcessRecord, descendants, process_snapshot};
use crate::registry::{CaseError, CaseOutcome};
use crate::run::run_captured;

pub fn own_pid() -> i32 {
    i32::try_from(std::process::id()).unwrap_or(i32::MAX)
}

pub fn own_descendants(records: &[ProcessRecord]) -> BTreeSet<i32> {
    descendants(records, own_pid())
}

pub fn browser_processes() -> CaseOutcome<BTreeSet<i32>> {
    Ok(own_descendants(&process_snapshot()?))
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct OnScreenWindow {
    pub owner: String,
    pub pid: i64,
    pub layer: i64,
    pub window_id: i64,
}

const WINDOW_SAMPLE: &str = "ObjC.import('CoreGraphics');function sample(){const raw=ObjC.castRefToObject($.CGWindowListCopyWindowInfo(17,0));const list=ObjC.deepUnwrap(raw)||[];return JSON.stringify(list.map(w=>[w.kCGWindowOwnerName??'',w.kCGWindowOwnerPID??-1,w.kCGWindowLayer??-1,w.kCGWindowNumber??-1]));}";

fn parsed_windows(line: &str) -> Vec<OnScreenWindow> {
    let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(line.trim()) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let [owner, pid, layer, window_id] = entry.as_array()?.as_slice() else {
                return None;
            };
            Some(OnScreenWindow {
                owner: owner.as_str().unwrap_or_default().to_owned(),
                pid: pid.as_i64().unwrap_or(-1),
                layer: layer.as_i64().unwrap_or(-1),
                window_id: window_id.as_i64().unwrap_or(-1),
            })
        })
        .collect()
}

pub fn on_screen_windows() -> CaseOutcome<Vec<OnScreenWindow>> {
    if !cfg!(target_os = "macos") {
        return Ok(Vec::new());
    }
    let mut command = Command::new("/usr/bin/osascript");
    command
        .args(["-l", "JavaScript", "-e"])
        .arg(format!("{WINDOW_SAMPLE}function run(){{return sample();}}"))
        .stdin(Stdio::null());
    let completed = run_captured(command, Duration::from_secs(30))?;
    if completed.status != Some(0) {
        return Err(CaseError::error(
            "OSError",
            format!(
                "the on-screen windows were not listed: {}",
                completed.stderr
            ),
        ));
    }
    Ok(parsed_windows(&completed.stdout))
}

pub struct WindowWatch {
    child: Option<Child>,
    reader: Option<JoinHandle<Vec<Vec<OnScreenWindow>>>>,
}

impl WindowWatch {
    pub fn start() -> CaseOutcome<Self> {
        if !cfg!(target_os = "macos") {
            return Ok(Self {
                child: None,
                reader: None,
            });
        }
        let mut child = Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e"])
            .arg(format!(
                "{WINDOW_SAMPLE}function run(){{for(;;){{console.log(sample());delay(0.05);}}}}"
            ))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| CaseError::error("OSError", error))?;
        let stderr = child.stderr.take();
        let (first, sampled) = mpsc::channel();
        let reader = thread::spawn(move || {
            let mut samples = Vec::new();
            let Some(stderr) = stderr else {
                return samples;
            };
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else {
                    break;
                };
                samples.push(parsed_windows(&line));
                let _ = first.send(());
            }
            samples
        });
        let watch = Self {
            child: Some(child),
            reader: Some(reader),
        };
        sampled
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| CaseError::error("OSError", "the window watch never sampled"))?;
        Ok(watch)
    }

    pub fn stop(mut self) -> Vec<Vec<OnScreenWindow>> {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.reader
            .take()
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default()
    }
}

impl Drop for WindowWatch {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
