use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use betake_profile_guard::{
    Authority, BrowserProcesses, ProfileGuardError, ProfileLease, PsProcessTable, ShutdownPolicy,
    SystemClock, SystemProbe,
};

const USAGE: &str =
    "usage: claim_profile <profile directory> <authority file> <browser executable>";

fn claim(
    profile_dir: &Path,
    authority_path: &Path,
    executable: &Path,
) -> Result<ProfileLease, ProfileGuardError> {
    let probe = SystemProbe::from_process_environment();
    let processes =
        BrowserProcesses::new(profile_dir, std::process::id(), ShutdownPolicy::default());
    let authority = Authority::claim(profile_dir, authority_path, &probe)?;
    let leftovers = processes.reap_leftovers(
        &authority,
        executable,
        &PsProcessTable::from_process_environment(),
        &SystemClock::new(),
    )?;
    authority.verify(leftovers, &probe)
}

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(profile_dir), Some(authority_path), Some(executable), None) = (
        arguments.next(),
        arguments.next(),
        arguments.next(),
        arguments.next(),
    ) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match claim(&profile_dir, &authority_path, &executable) {
        Ok(lease) => {
            println!("ready");
            let _ = std::io::stdin().read_to_end(&mut Vec::new());
            drop(lease);
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("refused: {}: {error}", error.code());
            ExitCode::FAILURE
        }
    }
}
