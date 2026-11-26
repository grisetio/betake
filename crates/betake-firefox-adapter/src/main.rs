use std::process::ExitCode;

fn main() -> ExitCode {
    match betake_firefox_adapter::run(std::env::args_os().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("betake-firefox-adapter: {error}");
            ExitCode::from(2)
        }
    }
}
