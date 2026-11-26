use std::ffi::OsString;
use std::io::{stderr, stdout};
use std::path::Path;
use std::process::ExitCode;

const FORMER_NAME: &str = "live-web";

fn started_as_former_name() -> bool {
    std::env::args_os()
        .next()
        .is_some_and(|started| Path::new(&started).file_name() == Some(FORMER_NAME.as_ref()))
}

fn main() -> ExitCode {
    if started_as_former_name() {
        return ExitCode::from(betake_client::refuse_former_name());
    }
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    ExitCode::from(betake_cli::run(
        &arguments,
        &mut stdout().lock(),
        &mut stderr().lock(),
    ))
}
