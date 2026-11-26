use std::env;
use std::process::ExitCode;

use betake_broker::{Settings, run};

fn main() -> ExitCode {
    let settings = match Settings::read(env::args_os().skip(1), |name| env::var_os(name)) {
        Ok(settings) => settings,
        Err(error) => {
            eprintln!("betake-broker: {error}");
            return ExitCode::FAILURE;
        }
    };
    match run(&settings) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("betake-broker: {error}");
            ExitCode::FAILURE
        }
    }
}
