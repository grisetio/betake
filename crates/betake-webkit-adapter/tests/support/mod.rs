use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use betake_adapter_protocol::{
    AdapterMessage, AnyCall, AnyOutcome, BrokerMessage, BrokerSession, Call, Completion,
    DeadlineMs, Event, FrameReader, FromAdapter, MINORS, Outcome, Request, RequestId, SendError,
    Ticket, decode_from_adapter,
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
    pub fn spawn(
        webkit_dir: Option<&Path>,
        extra_args: &[&str],
        extra_env: &[(&str, &str)],
    ) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_betake-webkit-adapter"));
        command.args(extra_args);
        command.env_remove(betake_webkit_adapter::PROXY_VARIABLE);
        match webkit_dir {
            Some(dir) => {
                command.env(betake_webkit::DIRECTORY_VARIABLE, dir);
            }
            None => {
                command.env_remove(betake_webkit::DIRECTORY_VARIABLE);
            }
        }
        for (name, value) in extra_env {
            command.env(name, value);
        }
        Self::from_command(command)
    }

    #[cfg(target_os = "linux")]
    pub fn from_std_command(std_command: std::process::Command) -> Self {
        Self::from_command(Command::from(std_command))
    }

    fn from_command(mut command: Command) -> Self {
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

    pub fn try_send<C: Call>(&mut self, call: C, deadline_ms: i64) -> Result<Ticket<C>, SendError> {
        self.session
            .send(call, Some(DeadlineMs::new(deadline_ms).unwrap()))
    }

    pub fn send<C: Call>(&mut self, call: C, deadline_ms: i64) -> Ticket<C> {
        self.try_send(call, deadline_ms).unwrap()
    }

    pub async fn call_raw(&mut self, request_id: i64, call: AnyCall) -> AnyOutcome {
        let id = RequestId::new(request_id).unwrap();
        let operation = call.operation();
        let encoded = BrokerMessage::Request(Request {
            id,
            deadline: Some(DeadlineMs::new(30_000).unwrap()),
            call,
        })
        .encode()
        .unwrap();
        let stdin = self.stdin.as_mut().unwrap();
        for chunk in encoded.chunks() {
            stdin.write_all(chunk).await.unwrap();
        }
        stdin.flush().await.unwrap();

        let mut reader = FrameReader::default();
        if !self.session.buffer_mut().is_empty() {
            let buffered = self.session.buffer_mut().split();
            reader.extend(&buffered);
        }
        let outcome = tokio::time::timeout(CALL_TIMEOUT, async {
            loop {
                if let Some(raw) = reader.next_message().unwrap() {
                    match decode_from_adapter(&raw, |rid| (rid == id).then_some(operation)).unwrap()
                    {
                        AdapterMessage::Reply(reply) if reply.id == id => return reply.outcome,
                        AdapterMessage::Event(_) => continue,
                        other @ (AdapterMessage::Welcome(_)
                        | AdapterMessage::Refused(_)
                        | AdapterMessage::Reply(_)
                        | AdapterMessage::Violation(_)) => {
                            panic!("unexpected raw message: {other:?}")
                        }
                    }
                }
                let read = self.stdout.read_buf(reader.buffer_mut()).await.unwrap();
                assert_ne!(read, 0, "the adapter closed its output unexpectedly");
            }
        })
        .await
        .unwrap();
        if !reader.buffer_mut().is_empty() {
            let leftover = reader.buffer_mut().split();
            self.session.buffer_mut().extend_from_slice(&leftover);
        }
        outcome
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
    let marker = format!("betake-webkit-{adapter_pid}-");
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

pub fn scratch_left(adapter_pid: u32) -> Vec<std::path::PathBuf> {
    let marker = format!("betake-webkit-{adapter_pid}-");
    std::fs::read_dir(std::env::temp_dir())
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_name().to_string_lossy().starts_with(&marker))
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default()
}

pub async fn assert_no_scratch_left(adapter_pid: u32) {
    for _ in 0..100 {
        if scratch_left(adapter_pid).is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let left = scratch_left(adapter_pid);
    panic!("scratch directories of adapter {adapter_pid} outlived it: {left:#?}");
}
