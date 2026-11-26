mod error;
mod guard;
mod seam;

use std::io;
use std::sync::Arc;
use std::time::Duration;

use betake_profile_guard::{CloseOutcome, ProfileLease, Unreleased};

pub use error::LifecycleError;
pub use guard::BrowserProfile;
use guard::Guard;
pub use seam::{Child, Extension, Launched, Shell, Unlaunched};

use crate::wire::command::Command;

pub const QUIT_LIMIT: Duration = Duration::from_secs(30);
pub const EXIT_REAP_LIMIT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Stopped,
    Running,
    Stuck,
}

enum State<C, E> {
    Stopped,
    Running {
        lease: ProfileLease,
        child: C,
        extension: E,
    },
    Stuck {
        lease: ProfileLease,
    },
}

pub struct Lifecycle<S: Shell> {
    shell: S,
    guard: Guard<S::Table, S::Probe, S::Clock>,
    state: State<S::Child, S::Extension>,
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
            state: State::Stopped,
        }
    }

    pub const fn phase(&self) -> Phase {
        match self.state {
            State::Stopped => Phase::Stopped,
            State::Running { .. } => Phase::Running,
            State::Stuck { .. } => Phase::Stuck,
        }
    }

    pub async fn start(&mut self) -> Result<(), LifecycleError> {
        match self.state {
            State::Running { .. } => return Err(LifecycleError::AlreadyRunning),
            State::Stuck { .. } => {
                self.teardown().await?;
            }
            State::Stopped => {}
        }
        let lease = self.guarded(Guard::claim).await?;
        match self.shell.launch().await {
            Ok(Launched { child, extension }) => {
                self.guarded(Guard::adopt).await;
                self.state = State::Running {
                    lease,
                    child,
                    extension,
                };
                Ok(())
            }
            Err(Unlaunched {
                error,
                child,
                extension,
            }) => match self.close(lease, child, extension).await {
                Ok(_) => Err(LifecycleError::Launch(error)),
                Err(LifecycleError::NotExited) => Err(LifecycleError::LaunchNotExited(error)),
                Err(other) => Err(other),
            },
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
        match std::mem::replace(&mut self.state, State::Stopped) {
            State::Stopped => Ok(None),
            State::Running {
                lease,
                child,
                extension,
            } => self.close(lease, Some(child), Some(extension)).await,
            State::Stuck { lease } => self.close(lease, None, None).await,
        }
    }

    async fn close(
        &mut self,
        lease: ProfileLease,
        child: Option<S::Child>,
        mut extension: Option<S::Extension>,
    ) -> Result<Option<io::Error>, LifecycleError> {
        let (lease, outcome, graceful, child) = match child {
            Some(mut child) => {
                let (lease, window) = self.guarded(move |guard| guard.begin_close(lease)).await;
                let (outcome, graceful) = match window {
                    Ok(window) => {
                        let graceful = self.graceful(&mut child, extension.as_mut()).await;
                        let outcome = self.guarded(move |guard| guard.finish_close(window)).await;
                        (outcome, graceful)
                    }
                    Err(refused) => (Err(refused), None),
                };
                (lease, outcome, graceful, Some(child))
            }
            None => {
                let (lease, outcome) = self.guarded(move |guard| guard.close(lease)).await;
                (lease, outcome, None, None)
            }
        };
        if let Some(extension) = extension.as_mut() {
            extension.close().await;
        }
        let Ok(CloseOutcome::Exited { proof, .. }) = outcome else {
            self.state = State::Stuck { lease };
            return Err(LifecycleError::NotExited);
        };
        if let Some(mut child) = child {
            let _ = self.shell.within(EXIT_REAP_LIMIT, child.wait()).await;
        }
        match lease.release(proof) {
            Ok(()) => Ok(graceful),
            Err(unreleased) => {
                let Unreleased { lease, error, .. } = *unreleased;
                self.state = State::Stuck { lease };
                Err(LifecycleError::Release(error))
            }
        }
    }

    async fn graceful(
        &self,
        child: &mut S::Child,
        extension: Option<&mut S::Extension>,
    ) -> Option<io::Error> {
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
        let limit = self.guard.profile().policy.graceful_timeout();
        self.shell.within(limit, step).await?.err()
    }

    async fn guarded<T, W>(&self, work: W) -> T
    where
        T: Send + 'static,
        W: FnOnce(&Guard<S::Table, S::Probe, S::Clock>) -> T + Send + 'static,
    {
        let guard = self.guard.clone();
        self.shell.blocking(move || work(&guard)).await
    }
}
