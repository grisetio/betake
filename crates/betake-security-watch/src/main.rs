use std::ffi::OsString;
use std::io::Write as _;
use std::process::ExitCode;

use betake_security_watch::cli::run;
use betake_security_watch::clock;
use betake_security_watch::fetch::{Environment, PublicFetch};

fn main() -> ExitCode {
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    let environment = Environment::from_variables(|name| std::env::var(name).ok());
    let mut fetch = PublicFetch::new(&environment);
    let result = run(
        &arguments,
        &|name| std::env::var_os(name),
        &mut fetch,
        clock::now,
    );
    let _ = std::io::stdout().write_all(result.stdout.as_bytes());
    let _ = std::io::stderr().write_all(result.stderr.as_bytes());
    ExitCode::from(result.code)
}
