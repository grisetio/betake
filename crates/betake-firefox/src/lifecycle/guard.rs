use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use betake_profile_guard::{
    Authority, BrowserProcesses, Clock, CloseOutcome, CloseRefused, GracefulWindow, ProcessProbe,
    ProcessTable, ProfileGuardError, ProfileLease, ShutdownPolicy,
};

#[derive(Debug, Clone)]
pub struct BrowserProfile {
    pub profile_dir: PathBuf,
    pub authority_path: PathBuf,
    pub executable: PathBuf,
    pub owner_pid: u32,
    pub policy: ShutdownPolicy,
}

pub(super) struct Guard<T, P, C> {
    profile: Arc<BrowserProfile>,
    processes: Arc<Mutex<BrowserProcesses>>,
    table: Arc<T>,
    probe: Arc<P>,
    clock: Arc<C>,
}

impl<T, P, C> Clone for Guard<T, P, C> {
    fn clone(&self) -> Self {
        Self {
            profile: Arc::clone(&self.profile),
            processes: Arc::clone(&self.processes),
            table: Arc::clone(&self.table),
            probe: Arc::clone(&self.probe),
            clock: Arc::clone(&self.clock),
        }
    }
}

pub(super) type Opened = (ProfileLease, Result<GracefulWindow, CloseRefused>);
pub(super) type Closed = (ProfileLease, Result<CloseOutcome, CloseRefused>);

impl<T: ProcessTable, P: ProcessProbe, C: Clock> Guard<T, P, C> {
    pub(super) fn new(
        profile: BrowserProfile,
        table: Arc<T>,
        probe: Arc<P>,
        clock: Arc<C>,
    ) -> Self {
        let processes =
            BrowserProcesses::new(&profile.profile_dir, profile.owner_pid, profile.policy);
        Self {
            profile: Arc::new(profile),
            processes: Arc::new(Mutex::new(processes)),
            table,
            probe,
            clock,
        }
    }

    pub(super) fn profile(&self) -> &BrowserProfile {
        &self.profile
    }

    fn processes(&self) -> MutexGuard<'_, BrowserProcesses> {
        self.processes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn claim(&self) -> Result<ProfileLease, ProfileGuardError> {
        let profile = &self.profile;
        let authority =
            Authority::claim(&profile.profile_dir, &profile.authority_path, &*self.probe)?;
        let leftovers = self.processes().reap_leftovers(
            &authority,
            &profile.executable,
            &*self.table,
            &*self.clock,
        )?;
        authority.verify(leftovers, &*self.probe)
    }

    pub(super) fn adopt(&self) {
        self.processes().adopt(&*self.table);
    }

    pub(super) fn begin_close(&self, lease: ProfileLease) -> Opened {
        let window = self
            .processes()
            .begin_close(&lease, &*self.table, &*self.clock);
        (lease, window)
    }

    pub(super) fn finish_close(
        &self,
        window: GracefulWindow,
    ) -> Result<CloseOutcome, CloseRefused> {
        self.processes()
            .finish_close(window, &*self.table, &*self.clock)
    }

    pub(super) fn close(&self, lease: ProfileLease) -> Closed {
        let outcome = self.processes().close(&lease, &*self.table, &*self.clock);
        (lease, outcome)
    }
}
