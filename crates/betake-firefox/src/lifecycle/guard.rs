use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use betake_profile_guard::{
    Authority, BrowserProcesses, Clock, CloseOutcome, CloseRefused, ExitProof, GracefulWindow,
    ProcessProbe, ProcessTable, ProfileGuardError, ProfileLease, ReleaseError, ShutdownPolicy,
    Unreleased,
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
    lease: Arc<Mutex<Option<ProfileLease>>>,
    table: Arc<T>,
    probe: Arc<P>,
    clock: Arc<C>,
}

impl<T, P, C> Clone for Guard<T, P, C> {
    fn clone(&self) -> Self {
        Self {
            profile: Arc::clone(&self.profile),
            processes: Arc::clone(&self.processes),
            lease: Arc::clone(&self.lease),
            table: Arc::clone(&self.table),
            probe: Arc::clone(&self.probe),
            clock: Arc::clone(&self.clock),
        }
    }
}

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
            lease: Arc::new(Mutex::new(None)),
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

    fn lease(&self) -> MutexGuard<'_, Option<ProfileLease>> {
        self.lease.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn holds_lease(&self) -> bool {
        match self.lease.try_lock() {
            Ok(lease) => lease.is_some(),
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner().is_some(),
            Err(TryLockError::WouldBlock) => true,
        }
    }

    pub(super) fn claim(&self) -> Result<(), ProfileGuardError> {
        let mut held = self.lease();
        if held.is_some() {
            return Ok(());
        }
        let profile = &self.profile;
        let authority =
            Authority::claim(&profile.profile_dir, &profile.authority_path, &*self.probe)?;
        let leftovers = self.processes().reap_leftovers(
            &authority,
            &profile.executable,
            &*self.table,
            &*self.clock,
        )?;
        *held = Some(authority.verify(leftovers, &*self.probe)?);
        Ok(())
    }

    pub(super) fn adopt(&self) {
        self.processes().adopt(&*self.table);
    }

    pub(super) fn begin_close(&self) -> Option<Result<GracefulWindow, CloseRefused>> {
        let held = self.lease();
        let lease = held.as_ref()?;
        Some(
            self.processes()
                .begin_close(lease, &*self.table, &*self.clock),
        )
    }

    pub(super) fn finish_close(
        &self,
        window: GracefulWindow,
    ) -> Result<CloseOutcome, CloseRefused> {
        self.processes()
            .finish_close(window, &*self.table, &*self.clock)
    }

    pub(super) fn close(&self) -> Option<Result<CloseOutcome, CloseRefused>> {
        let held = self.lease();
        let lease = held.as_ref()?;
        Some(self.processes().close(lease, &*self.table, &*self.clock))
    }

    pub(super) fn release(&self, proof: ExitProof) -> Result<(), ReleaseError> {
        let mut held = self.lease();
        let Some(lease) = held.take() else {
            return Ok(());
        };
        lease.release(proof).map_err(|unreleased| {
            let Unreleased { lease, error, .. } = *unreleased;
            *held = Some(lease);
            error
        })
    }
}
