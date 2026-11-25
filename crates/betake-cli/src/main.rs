use std::ffi::OsString;
use std::io::{stderr, stdout};
use std::process::ExitCode;

fn main() -> ExitCode {
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    ExitCode::from(betake_cli::run(
        &arguments,
        &mut stdout().lock(),
        &mut stderr().lock(),
    ))
}
