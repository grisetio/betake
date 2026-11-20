use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;

use betake_profile_guard::{Authority, ProfileGuardError, ProfileLease, SystemProbe};

const USAGE: &str = "usage: claim_profile <profile directory> <authority file>";

fn claim(profile_dir: PathBuf, authority_path: PathBuf) -> Result<ProfileLease, ProfileGuardError> {
    let probe = SystemProbe::from_process_environment();
    Authority::claim(&profile_dir, &authority_path, &probe)?.verify(&probe)
}

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(profile_dir), Some(authority_path), None) =
        (arguments.next(), arguments.next(), arguments.next())
    else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match claim(profile_dir, authority_path) {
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
