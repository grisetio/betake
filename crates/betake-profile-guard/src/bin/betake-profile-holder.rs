use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

use rustix::fs::{FlockOperation, Mode, OFlags, fcntl_lock, open};

const LOCK: &str = "--lock";

fn hold(mut arguments: impl Iterator<Item = OsString>) -> io::Result<()> {
    let _locked = match arguments.next() {
        Some(flag) if flag == LOCK => {
            let path = arguments.next().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "--lock expects a path")
            })?;
            let descriptor = open(
                path.as_os_str(),
                OFlags::RDWR | OFlags::CREATE | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?;
            fcntl_lock(&descriptor, FlockOperation::NonBlockingLockExclusive)?;
            Some(descriptor)
        }
        Some(_) | None => None,
    };
    let mut stdout = io::stdout().lock();
    stdout.write_all(b"ready\n")?;
    stdout.flush()?;
    io::copy(&mut io::stdin().lock(), &mut io::sink())?;
    Ok(())
}

fn main() -> ExitCode {
    match hold(std::env::args_os().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("betake-profile-holder: {error}");
            ExitCode::FAILURE
        }
    }
}
