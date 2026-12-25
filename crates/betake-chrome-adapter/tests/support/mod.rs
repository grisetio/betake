use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use betake_adapter_protocol::{
    BrokerSession, Call, Completion, DeadlineMs, Event, FromAdapter, MINORS, Outcome, Ticket,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const CALL_TIMEOUT: Duration = Duration::from_secs(30);

pub struct AdapterProcess {
    pub child: Child,
    pub pid: u32,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
    session: BrokerSession,
    stray: Vec<Completion>,
}

impl AdapterProcess {
    pub fn spawn(chrome_dir: Option<&Path>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_betake-chrome-adapter"));
        match chrome_dir {
            Some(dir) => {
                command.env(betake_cdp::DIRECTORY_VARIABLE, dir);
            }
            None => {
                command.env_remove(betake_cdp::DIRECTORY_VARIABLE);
            }
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let session = BrokerSession::new(MINORS.to_vec()).unwrap();
        Self {
            child,
            pid,
            stdin,
            stdout,
            session,
            stray: Vec::new(),
        }
    }

    pub async fn connect(&mut self) -> FromAdapter {
        self.flush().await;
        self.next().await
    }

    pub async fn flush(&mut self) {
        let Some(stdin) = self.stdin.as_mut() else {
            return;
        };
        while let Some(encoded) = self.session.poll_transmit() {
            for chunk in encoded.chunks() {
                stdin.write_all(chunk).await.unwrap();
            }
        }
        stdin.flush().await.unwrap();
        self.session.transmitted();
    }

    pub async fn next(&mut self) -> FromAdapter {
        tokio::time::timeout(CALL_TIMEOUT, async {
            loop {
                if let Some(message) = self.session.poll_message().unwrap() {
                    return message;
                }
                let read = self
                    .stdout
                    .read_buf(self.session.buffer_mut())
                    .await
                    .unwrap();
                assert_ne!(read, 0, "the adapter closed its output unexpectedly");
            }
        })
        .await
        .unwrap()
    }

    pub fn send<C: Call>(&mut self, call: C, deadline_ms: i64) -> Ticket<C> {
        self.session
            .send(call, Some(DeadlineMs::new(deadline_ms).unwrap()))
            .unwrap()
    }

    pub async fn finish<C: Call>(
        &mut self,
        ticket: &Ticket<C>,
    ) -> (Vec<Event>, Outcome<C::Output>) {
        self.flush().await;
        let mut kept = Vec::new();
        let mut claimed = None;
        for completion in std::mem::take(&mut self.stray) {
            if claimed.is_some() {
                kept.push(completion);
                continue;
            }
            match ticket.claim(completion) {
                Ok(outcome) => claimed = Some(outcome),
                Err(other) => kept.push(other),
            }
        }
        self.stray = kept;
        if let Some(outcome) = claimed {
            return (Vec::new(), outcome);
        }
        let mut events = Vec::new();
        loop {
            match self.next().await {
                FromAdapter::Event(event) => events.push(event),
                FromAdapter::Completed(completion) => match ticket.claim(completion) {
                    Ok(outcome) => return (events, outcome),
                    Err(other) => self.stray.push(other),
                },
                other @ (FromAdapter::Welcomed(_)
                | FromAdapter::Refused(_)
                | FromAdapter::Violation(_)) => panic!("unexpected message: {other:?}"),
            }
        }
    }

    pub async fn call<C: Call>(&mut self, call: C) -> (Vec<Event>, Outcome<C::Output>) {
        let ticket = self.send(call, 30_000);
        self.finish(&ticket).await
    }

    pub fn close_input(&mut self) {
        self.stdin.take();
    }

    pub async fn wait_exit(mut self) -> std::process::ExitStatus {
        self.close_input();
        tokio::time::timeout(CALL_TIMEOUT, self.child.wait())
            .await
            .unwrap()
            .unwrap()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Listed {
    pub pid: u32,
    pub state: String,
    pub command: String,
}

impl Listed {
    pub fn zombie(&self) -> bool {
        self.state.starts_with('Z')
    }
}

#[cfg(not(target_os = "linux"))]
fn field(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    Some(line.split_at(line.find(char::is_whitespace)?))
}

#[cfg(not(target_os = "linux"))]
pub async fn processes() -> Vec<Listed> {
    let listing = Command::new("ps")
        .args(["-A", "-ww", "-o", "pid=,stat=,command="])
        .output()
        .await
        .unwrap();
    String::from_utf8_lossy(&listing.stdout)
        .lines()
        .filter_map(|line| {
            let (pid, rest) = field(line)?;
            let (state, command) = field(rest)?;
            Some(Listed {
                pid: pid.parse().ok()?,
                state: state.to_owned(),
                command: command.trim_start().to_owned(),
            })
        })
        .collect()
}

#[cfg(target_os = "linux")]
pub async fn processes() -> Vec<Listed> {
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            let dir = entry.path();
            let stat = std::fs::read(dir.join("stat")).ok()?;
            let close = stat.iter().rposition(|&byte| byte == b')')?;
            let state = std::str::from_utf8(stat.get(close + 1..)?)
                .ok()?
                .split_ascii_whitespace()
                .next()?
                .to_owned();
            let cmdline = std::fs::read(dir.join("cmdline")).unwrap_or_default();
            let command = String::from_utf8_lossy(
                &cmdline
                    .strip_suffix(b"\0")
                    .unwrap_or(&cmdline)
                    .iter()
                    .map(|&byte| if byte == 0 { b' ' } else { byte })
                    .collect::<Vec<_>>(),
            )
            .into_owned();
            Some(Listed {
                pid,
                state,
                command,
            })
        })
        .collect()
}

pub async fn running_for_adapter(adapter_pid: u32) -> Vec<Listed> {
    let marker = format!("betake-cdp-{adapter_pid}-");
    processes()
        .await
        .into_iter()
        .filter(|listed| !listed.zombie() && listed.command.contains(&marker))
        .collect()
}

pub async fn assert_no_browser_running(adapter_pid: u32) {
    for _ in 0..100 {
        if running_for_adapter(adapter_pid).await.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let lingering = running_for_adapter(adapter_pid).await;
    panic!("browser processes for adapter {adapter_pid} outlived it: {lingering:#?}");
}
