use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use super::broker::{FakeBroker, Received};
use super::cases::Step;
use super::run::{SEARCH_PATH, SOCKET_VARIABLE, skill_hash};
use crate::json::{self, Value};
use crate::process::wait_for;
use crate::scratch::Scratch;

const ARGUMENTS: [&str; 2] = ["tab", "list"];
const TIMEOUT: Duration = Duration::from_secs(10);
pub const USAGE: &str = "usage: betake-boundary skill-hash BINARY SKILL_FILE";

pub fn sent_hash(executable: &Path) -> io::Result<Option<String>> {
    let scratch = Scratch::new("betake-skill-hash-")?;
    let socket = scratch.path().join("broker.sock");
    let home = scratch.path().join("home");
    std::fs::create_dir(&home)?;
    let hello = Step {
        receive: None,
        send: Vec::new(),
        chunks: Vec::new(),
        hang: false,
    };
    let broker = FakeBroker::start(&socket, vec![vec![hello]], TIMEOUT)?;
    let started = Command::new(executable)
        .args(ARGUMENTS)
        .env_clear()
        .env("PATH", SEARCH_PATH)
        .env("HOME", &home)
        .env(SOCKET_VARIABLE, &socket)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let waited = started.and_then(|mut child| {
        let drains: Vec<_> = [
            child
                .stdout
                .take()
                .map(|out| Box::new(out) as Box<dyn Read + Send>),
            child
                .stderr
                .take()
                .map(|err| Box::new(err) as Box<dyn Read + Send>),
        ]
        .into_iter()
        .flatten()
        .map(|mut source| std::thread::spawn(move || io::copy(&mut source, &mut io::sink())))
        .collect();
        let status = wait_for(&mut child, TIMEOUT)?;
        if status.is_none() {
            child.kill()?;
            child.wait()?;
        }
        for drain in drains {
            let _ = drain.join();
        }
        Ok(())
    });
    let connections = broker.finish();
    waited?;
    Ok(hello_hash(&connections))
}

pub fn hello_hash(connections: &[Vec<Received>]) -> Option<String> {
    let hello = connections
        .iter()
        .flatten()
        .find_map(|message| match message {
            Received::Payload(payload) => Some(payload),
            Received::Problem(_) => None,
        })?;
    let frame = json::parse_bytes(hello).ok()?;
    if frame.entries().is_none() || frame.get("type").and_then(Value::as_str) != Some("hello") {
        return None;
    }
    frame
        .get("skill_hash")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

pub fn mismatch(executable: &Path, skill: &Path) -> io::Result<Option<String>> {
    let expected = skill_hash(skill)?;
    let Some(sent) = sent_hash(executable)? else {
        return Ok(Some(format!(
            "package: {} sent no hello with a skill_hash to the broker that BETAKE_SOCKET_PATH named",
            executable.display()
        )));
    };
    if sent != expected {
        return Ok(Some(format!(
            "package: {} sends skill_hash {sent} in its hello, and {} hashes to {expected}; build both from the one render_skill in crates/betake-cli",
            executable.display(),
            skill.display()
        )));
    }
    Ok(None)
}
