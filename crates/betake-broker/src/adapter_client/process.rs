use std::ffi::OsString;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::ops::Deref;
use std::os::fd::AsFd;
use std::process::Stdio;
use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::{BrokerSession, FromAdapter, MINORS, Welcome};
use betake_core::MonotonicSource;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use super::error::{ConnectError, LinkEnd, report_broken_protocol};
use super::link::{EngineEvents, EngineLink, Shared};

const READ_BYTES: usize = 1 << 16;
const LEFT_BYTES: usize = 16 * READ_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waits {
    pub welcome: Duration,
    pub exit: Duration,
    pub write: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            welcome: Duration::from_secs(10),
            exit: Duration::from_secs(5),
            write: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterCommand {
    program: OsString,
    arguments: Vec<OsString>,
    waits: Waits,
}

impl AdapterCommand {
    pub fn new<P, A>(program: P, arguments: impl IntoIterator<Item = A>) -> Self
    where
        P: Into<OsString>,
        A: Into<OsString>,
    {
        Self {
            program: program.into(),
            arguments: arguments.into_iter().map(Into::into).collect(),
            waits: Waits::default(),
        }
    }

    #[must_use]
    pub fn waiting(self, waits: Waits) -> Self {
        Self { waits, ..self }
    }
}

struct EndsOnDrop(Rc<Shared>);

impl Deref for EndsOnDrop {
    type Target = Shared;

    fn deref(&self) -> &Shared {
        &self.0
    }
}

impl Drop for EndsOnDrop {
    fn drop(&mut self) {
        self.0.end(LinkEnd::Lost);
        self.0.report_lost_streams();
    }
}

pub struct EngineDriver {
    shared: EndsOnDrop,
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    waits: Waits,
}

pub async fn connect(
    command: &AdapterCommand,
    clock: Rc<dyn MonotonicSource>,
    events: Box<dyn EngineEvents>,
) -> Result<(EngineLink, EngineDriver), ConnectError> {
    let mut child = Command::new(&command.program)
        .args(&command.arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(ConnectError::Spawn)?;
    let waits = command.waits;
    let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
        stop(&mut child, waits.exit).await;
        return Err(ConnectError::NoWelcome);
    };
    let Ok(mut session) = BrokerSession::new(MINORS.to_vec()) else {
        drop(stdin);
        stop(&mut child, waits.exit).await;
        return Err(ConnectError::NoWelcome);
    };
    let greeted = tokio::time::timeout(waits.welcome, async {
        tokio::select! {
            biased;
            greeted = greet(&mut session, &mut stdin, &mut stdout) => greeted,
            _ = child.wait() => Err(ConnectError::NoWelcome),
        }
    })
    .await
    .unwrap_or(Err(ConnectError::Silent));
    match greeted {
        Ok(welcome) => {
            let shared = Rc::new(Shared::new(session, welcome, clock, events));
            let link = EngineLink::new(Rc::clone(&shared));
            Ok((
                link,
                EngineDriver {
                    shared: EndsOnDrop(shared),
                    child,
                    stdin,
                    stdout,
                    waits,
                },
            ))
        }
        Err(error) => {
            drop(stdin);
            stop(&mut child, waits.exit).await;
            Err(error)
        }
    }
}

async fn stop(child: &mut Child, within: Duration) {
    if tokio::time::timeout(within, child.wait()).await.is_err() {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}

async fn greet(
    session: &mut BrokerSession,
    stdin: &mut ChildStdin,
    stdout: &mut ChildStdout,
) -> Result<Welcome, ConnectError> {
    while let Some(encoded) = session.poll_transmit() {
        for chunk in encoded.chunks() {
            stdin
                .write_all(chunk)
                .await
                .map_err(|_| ConnectError::NoWelcome)?;
        }
    }
    session.transmitted();
    let mut chunk = vec![0; READ_BYTES];
    loop {
        match session.poll_message() {
            Ok(Some(FromAdapter::Welcomed(welcome))) => return Ok(welcome),
            Ok(Some(FromAdapter::Refused(refused))) => {
                return Err(ConnectError::Refused {
                    detail: refused.error.detail,
                });
            }
            Ok(Some(FromAdapter::Violation(notice))) => {
                report_broken_protocol(&format!("{}: {}", notice.reason, notice.detail));
                return Err(ConnectError::NoWelcome);
            }
            Ok(Some(FromAdapter::Event(_) | FromAdapter::Completed(_))) => {
                report_broken_protocol("the adapter did not answer hello with welcome");
                return Err(ConnectError::NoWelcome);
            }
            Err(violation) => {
                report_broken_protocol(&format!("{}: {violation}", violation.reason()));
                return Err(ConnectError::NoWelcome);
            }
            Ok(None) => match stdout.read(&mut chunk).await {
                Ok(read) if read > 0 => session.extend(chunk.get(..read).unwrap_or_default()),
                Ok(_) | Err(_) => return Err(ConnectError::NoWelcome),
            },
        }
    }
}

enum Wake {
    Ended(LinkEnd),
    Exited,
    Asked,
}

impl EngineDriver {
    pub async fn run(self) -> LinkEnd {
        let Self {
            shared,
            mut child,
            mut stdin,
            mut stdout,
            waits,
        } = self;
        let mut chunk = vec![0; READ_BYTES];
        let wake = tokio::select! {
            biased;
            _ = child.wait() => Wake::Exited,
            () = stopped(&shared) => Wake::Asked,
            end = read(&shared, &mut stdout, &mut chunk) => Wake::Ended(end),
            end = write(&shared, &mut stdin, waits.write) => Wake::Ended(end),
            end = expire(&shared) => Wake::Ended(end),
        };
        match wake {
            Wake::Ended(end) => shared.end(end),
            Wake::Exited => shared.end(read_what_is_left(&shared, &stdout, &mut chunk)),
            Wake::Asked => {}
        }
        shared.report_lost_streams();
        drop(stdin);
        reap(&shared, &mut child, &mut stdout, &mut chunk, waits.exit).await;
        shared.ended().unwrap_or(LinkEnd::Lost)
    }
}

async fn read(shared: &Shared, stdout: &mut ChildStdout, chunk: &mut [u8]) -> LinkEnd {
    loop {
        if let Err(end) = shared.apply_received() {
            return end;
        }
        match stdout.read(chunk).await {
            Ok(read) if read > 0 => shared.extend(chunk.get(..read).unwrap_or_default()),
            Ok(_) | Err(_) => return LinkEnd::Lost,
        }
    }
}

fn read_what_is_left(shared: &Shared, stdout: &ChildStdout, chunk: &mut [u8]) -> LinkEnd {
    let Ok(pipe) = stdout.as_fd().try_clone_to_owned() else {
        return LinkEnd::Lost;
    };
    let mut pipe = File::from(pipe);
    let mut left = LEFT_BYTES;
    loop {
        if let Err(end) = shared.apply_received() {
            return end;
        }
        if left == 0 {
            return LinkEnd::Lost;
        }
        let budget = chunk.len().min(left);
        match pipe.read(chunk.get_mut(..budget).unwrap_or_default()) {
            Ok(read) if read > 0 => {
                left = left.saturating_sub(read);
                shared.extend(chunk.get(..read).unwrap_or_default());
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Ok(_) | Err(_) => return LinkEnd::Lost,
        }
    }
}

async fn write(shared: &Shared, stdin: &mut ChildStdin, within: Duration) -> LinkEnd {
    loop {
        while let Some(encoded) = shared.next_to_write() {
            let written = tokio::time::timeout(within, async {
                for chunk in encoded.chunks() {
                    stdin.write_all(chunk).await?;
                }
                std::io::Result::Ok(())
            })
            .await;
            if !matches!(written, Ok(Ok(()))) {
                return LinkEnd::Lost;
            }
            shared.wrote();
        }
        shared.written().await;
    }
}

async fn expire(shared: &Shared) -> LinkEnd {
    loop {
        match shared.expire_cleanups() {
            Err(end) => return end,
            Ok(Some(wait)) => {
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = shared.armed() => {}
                }
            }
            Ok(None) => shared.armed().await,
        }
    }
}

async fn stopped(shared: &Shared) {
    while shared.ended().is_none() {
        shared.asked().await;
    }
}

async fn reap(
    shared: &Shared,
    child: &mut Child,
    stdout: &mut ChildStdout,
    chunk: &mut [u8],
    within: Duration,
) {
    let given_up = tokio::time::Instant::now() + within;
    let mut killed = false;
    let mut open = true;
    loop {
        if shared.kill_asked() && !killed {
            let _ = child.start_kill();
            killed = true;
        }
        tokio::select! {
            _ = child.wait() => return,
            () = shared.asked() => {}
            () = tokio::time::sleep_until(given_up), if !killed => {
                let _ = child.start_kill();
                killed = true;
            }
            read = stdout.read(chunk), if open => {
                open = matches!(read, Ok(read) if read > 0);
            }
        }
    }
}
