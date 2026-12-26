use std::ffi::OsString;
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::ops::Deref;
use std::os::fd::AsFd;
use std::process::{ExitStatus, Stdio};
use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::{BrokerSession, FromAdapter, MINORS, Welcome};
use betake_core::MonotonicSource;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use super::error::{ConnectError, LinkEnd, Unreaped, report_broken_protocol, report_unreaped};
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
    let mut process = std::process::Command::new(&command.program);
    process.args(&command.arguments);
    connect_process(process, command.waits, clock, events).await
}

#[expect(
    clippy::disallowed_methods,
    reason = "the adapter process is watched on real time, so a wedged child is given up whatever the broker clock says"
)]
pub async fn connect_process(
    process: std::process::Command,
    waits: Waits,
    clock: Rc<dyn MonotonicSource>,
    events: Box<dyn EngineEvents>,
) -> Result<(EngineLink, EngineDriver), ConnectError> {
    let mut child = Command::from(process)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(ConnectError::Spawn)?;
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

trait Process {
    fn start_kill(&mut self) -> io::Result<()>;
    async fn wait(&mut self) -> io::Result<ExitStatus>;
}

impl Process for Child {
    fn start_kill(&mut self) -> io::Result<()> {
        Self::start_kill(self)
    }

    async fn wait(&mut self) -> io::Result<ExitStatus> {
        Self::wait(self).await
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "the adapter process is watched on real time, so a wedged child is given up whatever the broker clock says"
)]
async fn stop(child: &mut impl Process, within: Duration) {
    if tokio::time::timeout(within, child.wait()).await.is_err()
        && let Err(unreaped) = kill(child, within).await
    {
        report_unreaped(&unreaped);
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "the adapter process is watched on real time, so a wedged child is given up whatever the broker clock says"
)]
async fn kill(child: &mut impl Process, within: Duration) -> Result<(), Unreaped> {
    child.start_kill().map_err(Unreaped::Kill)?;
    tokio::time::timeout(within, child.wait())
        .await
        .map(drop)
        .map_err(|_| Unreaped::Stuck)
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
    Unwritable,
    Asked,
}

impl EngineDriver {
    pub async fn run(self) -> Result<LinkEnd, Unreaped> {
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
            () = write(&shared, &mut stdin, waits.write) => Wake::Unwritable,
            end = expire(&shared) => Wake::Ended(end),
        };
        match wake {
            Wake::Ended(end) => shared.end(end),
            Wake::Exited | Wake::Unwritable => {
                shared.end(read_what_is_left(&shared, &stdout, &mut chunk))
            }
            Wake::Asked => {}
        }
        shared.report_lost_streams();
        drop(stdin);
        reap(&shared, &mut child, &mut stdout, &mut chunk, waits.exit).await?;
        Ok(shared.ended().unwrap_or(LinkEnd::Lost))
    }
}

async fn read(shared: &Shared, stdout: &mut ChildStdout, chunk: &mut [u8]) -> LinkEnd {
    if let Err(end) = shared.apply_received() {
        return end;
    }
    loop {
        match stdout.read(chunk).await {
            Ok(read) if read > 0 => {
                shared.extend(chunk.get(..read).unwrap_or_default());
                if let Err(end) = shared.apply_received() {
                    return end;
                }
                tokio::task::yield_now().await;
            }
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

#[expect(
    clippy::disallowed_methods,
    reason = "the adapter process is watched on real time, so a wedged child is given up whatever the broker clock says"
)]
async fn write(shared: &Shared, stdin: &mut ChildStdin, within: Duration) {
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
                return;
            }
            shared.wrote();
        }
        shared.written().await;
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "the adapter process is watched on real time, so a wedged child is given up whatever the broker clock says"
)]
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

#[expect(
    clippy::disallowed_methods,
    reason = "the adapter process is watched on real time, so a wedged child is given up whatever the broker clock says"
)]
async fn reap(
    shared: &Shared,
    child: &mut Child,
    stdout: &mut ChildStdout,
    chunk: &mut [u8],
    within: Duration,
) -> Result<(), Unreaped> {
    let given_up = tokio::time::Instant::now() + within;
    let mut open = true;
    while !shared.kill_asked() {
        tokio::select! {
            _ = child.wait() => return Ok(()),
            () = shared.asked() => {}
            () = tokio::time::sleep_until(given_up) => break,
            read = stdout.read(chunk), if open => {
                open = matches!(read, Ok(read) if read > 0);
            }
        }
    }
    kill(child, within).await
}

#[cfg(test)]
mod tests {
    use betake_core::ErrorCode;

    use super::*;

    const SHORT: Duration = Duration::from_millis(50);
    const WATCHDOG: Duration = Duration::from_secs(10);

    struct Unkillable {
        refusal: Option<ErrorKind>,
        kills: usize,
    }

    impl Process for Unkillable {
        fn start_kill(&mut self) -> io::Result<()> {
            self.kills += 1;
            self.refusal.map_or(Ok(()), |kind| Err(kind.into()))
        }

        async fn wait(&mut self) -> io::Result<ExitStatus> {
            std::future::pending().await
        }
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "a test of real process waits is bounded on real time"
    )]
    fn run<F: Future>(scenario: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async { tokio::time::timeout(WATCHDOG, scenario).await })
            .expect("the teardown did not finish")
    }

    #[test]
    fn a_child_that_outlives_its_kill_is_given_up_once_the_wait_passes() {
        let mut child = Unkillable {
            refusal: None,
            kills: 0,
        };

        let unreaped = run(kill(&mut child, SHORT)).err();
        run(stop(&mut child, SHORT));

        assert_eq!(
            unreaped.map(|unreaped| (unreaped.to_string(), unreaped.code())),
            Some((
                "the browser adapter did not exit after it was killed".into(),
                ErrorCode::BrowserCrashed
            ))
        );
        assert_eq!(child.kills, 2);
    }

    #[test]
    fn a_kill_that_fails_is_returned_without_waiting_for_the_child() {
        let mut child = Unkillable {
            refusal: Some(ErrorKind::PermissionDenied),
            kills: 0,
        };

        let unreaped = run(kill(&mut child, 2 * WATCHDOG)).err();

        assert_eq!(
            unreaped.map(|unreaped| (unreaped.to_string(), unreaped.code())),
            Some((
                "the browser adapter could not be killed: permission denied".into(),
                ErrorCode::BrowserCrashed
            ))
        );
        assert_eq!(child.kills, 1);
    }
}
