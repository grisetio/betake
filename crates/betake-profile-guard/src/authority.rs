use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::error::{ProfileGuardError, ReleaseError};
use crate::host::hostname;
use crate::native_lock::native_lock_is_safe;
use crate::private::{ensure_private_directory, verify_private_file};
use crate::probe::ProcessProbe;
use crate::proof::{ClaimId, ExitProof, LeftoversCleared};
use crate::python::resolve;
use crate::record::AuthorityRecord;

const CLAIM_ATTEMPTS: usize = 4;
const AUTHORITY_FILE_MODE: u32 = 0o600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    device: u64,
    inode: u64,
}

impl FileIdentity {
    pub(crate) fn of(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
        }
    }
}

#[derive(Debug)]
struct Claim {
    profile_dir: PathBuf,
    profile: String,
    authority_path: PathBuf,
    identity: FileIdentity,
    id: ClaimId,
}

impl Claim {
    fn held(&self) -> bool {
        fs::symlink_metadata(&self.authority_path)
            .is_ok_and(|metadata| FileIdentity::of(&metadata) == self.identity)
    }

    fn remove(&self) -> io::Result<()> {
        let current = match fs::symlink_metadata(&self.authority_path) {
            Ok(current) => current,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if FileIdentity::of(&current) != self.identity {
            return Ok(());
        }
        match fs::remove_file(&self.authority_path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            Ok(()) | Err(_) => Ok(()),
        }
    }

    fn unlink(&self) {
        let _ = self.remove();
    }
}

#[derive(Debug)]
#[must_use]
pub struct Authority {
    claim: Option<Claim>,
}

impl Authority {
    pub fn claim(
        profile_dir: &Path,
        authority_path: &Path,
        probe: &impl ProcessProbe,
    ) -> Result<Self, ProfileGuardError> {
        let authority_dir = match authority_path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            Some(_) | None => Path::new("."),
        };
        if !ensure_private_directory(profile_dir) || !ensure_private_directory(authority_dir) {
            return Err(ProfileGuardError::ProfileInUse);
        }
        let record = own_record(profile_dir, probe).ok_or(ProfileGuardError::ProfileInUse)?;
        let payload = record.encode();
        for _attempt in 0..CLAIM_ATTEMPTS {
            let created = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(AUTHORITY_FILE_MODE)
                .open(authority_path);
            let mut file = match created {
                Ok(file) => file,
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    if remove_stale_authority(authority_path, &record, probe) {
                        continue;
                    }
                    return Err(ProfileGuardError::ProfileInUse);
                }
                Err(_) => return Err(ProfileGuardError::ProfileInUse),
            };
            let metadata = file
                .metadata()
                .map_err(|_| ProfileGuardError::ProfileInUse)?;
            let authority = Self {
                claim: Some(Claim {
                    profile_dir: profile_dir.to_path_buf(),
                    profile: record.profile,
                    authority_path: authority_path.to_path_buf(),
                    identity: FileIdentity::of(&metadata),
                    id: ClaimId::next(),
                }),
            };
            return match file.write_all(&payload).and_then(|()| file.sync_all()) {
                Ok(()) => Ok(authority),
                Err(_) => Err(ProfileGuardError::ProfileInUse),
            };
        }
        Err(ProfileGuardError::ProfileInUse)
    }

    #[must_use]
    pub fn held(&self) -> bool {
        self.claim.as_ref().is_some_and(Claim::held)
    }

    pub(crate) fn claim_id(&self) -> Option<ClaimId> {
        self.claim.as_ref().map(|claim| claim.id)
    }

    pub(crate) fn permits_reaping(&self, profile: &str) -> bool {
        self.claim
            .as_ref()
            .is_some_and(|claim| claim.profile == profile && claim.held())
    }

    pub fn verify(
        mut self,
        leftovers: LeftoversCleared,
        probe: &impl ProcessProbe,
    ) -> Result<ProfileLease, ProfileGuardError> {
        let claim = self.claim.take().ok_or(ProfileGuardError::ProfileInUse)?;
        if leftovers.covers(&claim.profile, claim.id)
            && claim.held()
            && native_lock_is_safe(&claim.profile_dir, probe)
        {
            Ok(ProfileLease { claim })
        } else {
            claim.unlink();
            Err(ProfileGuardError::ProfileInUse)
        }
    }

    pub fn relinquish(self) {
        drop(self);
    }
}

impl Drop for Authority {
    fn drop(&mut self) {
        if let Some(claim) = self.claim.take() {
            claim.unlink();
        }
    }
}

#[derive(Debug)]
#[must_use]
pub struct ProfileLease {
    claim: Claim,
}

impl ProfileLease {
    #[must_use]
    pub fn held(&self) -> bool {
        self.claim.held()
    }

    #[must_use]
    pub fn profile_dir(&self) -> &Path {
        &self.claim.profile_dir
    }

    pub(crate) const fn claim_id(&self) -> ClaimId {
        self.claim.id
    }

    pub(crate) fn profile(&self) -> &str {
        &self.claim.profile
    }

    pub fn release(self, proof: ExitProof) -> Result<(), Box<Unreleased>> {
        let error = if proof.covers(&self.claim.profile, self.claim.id) {
            match self.claim.remove() {
                Ok(()) => return Ok(()),
                Err(error) => ReleaseError::Unlink(error),
            }
        } else {
            ReleaseError::ForeignProof
        };
        Err(Box::new(Unreleased {
            lease: self,
            proof,
            error,
        }))
    }
}

#[derive(Debug)]
#[must_use]
pub struct Unreleased {
    pub lease: ProfileLease,
    pub proof: ExitProof,
    pub error: ReleaseError,
}

#[cfg(test)]
impl ProfileLease {
    pub(crate) fn unbacked(profile: &str) -> Self {
        Self {
            claim: Claim {
                profile_dir: PathBuf::from(profile),
                profile: profile.to_owned(),
                authority_path: PathBuf::new(),
                identity: FileIdentity {
                    device: 0,
                    inode: 0,
                },
                id: ClaimId::next(),
            },
        }
    }
}

fn own_record(profile_dir: &Path, probe: &impl ProcessProbe) -> Option<AuthorityRecord> {
    let pid = std::process::id();
    let process_start = probe.start(i32::try_from(pid).ok()?)?;
    Some(AuthorityRecord {
        profile: resolve(profile_dir)?.to_str()?.to_owned(),
        hostname: hostname()?,
        pid: i64::from(pid),
        process_start,
    })
}

fn remove_stale_authority(
    authority_path: &Path,
    claimant: &AuthorityRecord,
    probe: &impl ProcessProbe,
) -> bool {
    let Some(metadata) = verify_private_file(authority_path) else {
        return false;
    };
    let Some(record) = fs::read(authority_path)
        .ok()
        .and_then(|payload| AuthorityRecord::decode(&payload))
    else {
        return false;
    };
    if record.profile != claimant.profile
        || record.hostname != claimant.hostname
        || record_process_is_live(&record, probe)
    {
        return false;
    }
    unlink_if_unchanged(authority_path, FileIdentity::of(&metadata), || {})
}

pub(crate) fn unlink_if_unchanged(
    authority_path: &Path,
    stale: FileIdentity,
    before_unlink: impl FnOnce(),
) -> bool {
    match fs::symlink_metadata(authority_path) {
        Ok(current) if FileIdentity::of(&current) != stale => true,
        Ok(_) => {
            before_unlink();
            match fs::remove_file(authority_path) {
                Ok(()) => true,
                Err(error) => error.kind() == ErrorKind::NotFound,
            }
        }
        Err(error) => error.kind() == ErrorKind::NotFound,
    }
}

fn record_process_is_live(record: &AuthorityRecord, probe: &impl ProcessProbe) -> bool {
    let Ok(pid) = i32::try_from(record.pid) else {
        return true;
    };
    probe.exists(pid)
        && probe
            .start(pid)
            .is_none_or(|actual| actual == record.process_start)
}
