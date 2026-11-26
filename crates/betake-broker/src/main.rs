use std::env;
use std::process::ExitCode;

use betake_broker::{Settings, run};
use betake_installation::Environment;

fn main() -> ExitCode {
    let environment = Environment::of_this_process();
    let settings = match Settings::read(env::args_os().skip(1), &environment) {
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
