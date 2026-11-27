mod error;
mod guard;
mod pending;
mod seam;

use std::io;
use std::sync::Arc;
use std::time::Duration;

use betake_profile_guard::CloseOutcome;

pub use error::LifecycleError;
pub use guard::BrowserProfile;
use guard::Guard;
use pending::Pending;
pub use seam::{Child, Extension, Launched, Shell, Unlaunched};

use crate::wire::command::Command;

pub const QUIT_LIMIT: Duration = Duration::from_secs(30);
pub const EXIT_REAP_LIMIT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Stopped,
    Running,
    Lost,
    Stuck,
}

pub struct Lifecycle<S: Shell> {
    shell: S,
    guard: Guard<S::Table, S::Probe, S::Clock>,
    pending: Pending,
    child: Option<S::Child>,
    extension: Option<S::Extension>,
    running: bool,
}

impl<S: Shell> Lifecycle<S> {
    pub fn new(
        shell: S,
        profile: BrowserProfile,
        table: Arc<S::Table>,
        probe: Arc<S::Probe>,
        clock: Arc<S::Clock>,
    ) -> Self {
        Self {
            shell,
            guard: Guard::new(profile, table, probe, clock),
            pending: Pending::default(),
            child: None,
            extension: None,
            running: false,
        }
    }

    pub fn phase(&self) -> Phase {
        if self.running {
            if self.extension.as_ref().is_some_and(Extension::is_open) {
                Phase::Running
            } else {
                Phase::Lost
            }
        } else if !self.pending.is_empty() || self.guard.holds_lease() {
            Phase::Stuck
        } else {
            Phase::Stopped
        }
    }

    pub fn extension(&self) -> Option<&S::Extension> {
        self.extension
            .as_ref()
            .filter(|extension| self.running && extension.is_open())
    }

    pub fn shell(&self) -> &S {
        &self.shell
    }

    pub fn shell_mut(&mut self) -> &mut S {
        &mut self.shell
    }

    pub async fn start(&mut self) -> Result<(), LifecycleError> {
        if self.phase() == Phase::Running {
            return Err(LifecycleError::AlreadyRunning);
        }
        self.teardown().await?;
        self.guarded(Guard::claim).await?;
        match self.shell.launch().await {
            Ok(Launched { child, extension }) => {
                self.child = Some(child);
                self.extension = Some(extension);
                self.guarded(Guard::adopt).await;
                self.running = true;
                Ok(())
            }
            Err(Unlaunched {
                error,
                child,
                extension,
            }) => {
                self.child = child;
                self.extension = extension;
                match self.teardown().await {
                    Ok(_) => Err(LifecycleError::Launch(error)),
                    Err(LifecycleError::NotExited) => Err(LifecycleError::LaunchNotExited(error)),
                    Err(other) => Err(other),
                }
            }
        }
    }

    pub async fn stop(&mut self) -> Result<(), LifecycleError> {
        match self.teardown().await? {
            Some(error) => Err(LifecycleError::CloseFailed(error)),
            None => Ok(()),
        }
    }

    pub async fn recover(&mut self) -> Result<(), LifecycleError> {
        self.teardown().await?;
        self.start().await
    }

    async fn teardown(&mut self) -> Result<Option<io::Error>, LifecycleError> {
        self.running = false;
        self.pending.settle().await;
        if !self.guard.holds_lease() {
            self.forget_browser();
            return Ok(None);
        }
        let closed = if self.child.is_some() {
            match self.guarded(Guard::begin_close).await {
                Some(Ok(window)) => {
                    let graceful = self.graceful().await;
                    let outcome = self.guarded(move |guard| guard.finish_close(window)).await;
                    Some((outcome, graceful))
                }
                Some(Err(refused)) => Some((Err(refused), None)),
                None => None,
            }
        } else {
            self.guarded(Guard::close)
                .await
                .map(|outcome| (outcome, None))
        };
        let Some((outcome, graceful)) = closed else {
            self.forget_browser();
            return Ok(None);
        };
        if let Some(extension) = self.extension.as_mut() {
            extension.close().await;
        }
        let Ok(CloseOutcome::Exited { proof, .. }) = outcome else {
            self.extension = None;
            return Err(LifecycleError::NotExited);
        };
        if let Some(child) = self.child.as_mut() {
            let _ = self.shell.within(EXIT_REAP_LIMIT, child.wait()).await;
        }
        self.forget_browser();
        self.guard.release(proof).map_err(LifecycleError::Release)?;
        Ok(graceful)
    }

    fn forget_browser(&mut self) {
        self.child = None;
        self.extension = None;
    }

    async fn graceful(&mut self) -> Option<io::Error> {
        let limit = self.guard.profile().policy.graceful_timeout();
        let child = self.child.as_mut()?;
        let extension = self.extension.as_mut();
        let step = async {
            match extension {
                None => child.terminate(),
                Some(extension) if extension.is_open() => {
                    let _ = extension.send(Command::Quit, QUIT_LIMIT).await;
                }
                Some(_) => {}
            }
            child.wait().await
        };
        self.shell.within(limit, step).await?.err()
    }

    async fn guarded<T, W>(&mut self, work: W) -> T
    where
        T: Send + 'static,
        W: FnOnce(&Guard<S::Table, S::Probe, S::Clock>) -> T + Send + 'static,
    {
        let guard = self.guard.clone();
        let blocked = self.shell.blocking(move || work(&guard));
        self.pending.run(blocked).await
    }
}
