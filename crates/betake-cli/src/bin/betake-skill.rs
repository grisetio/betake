use std::io::stdout;
use std::process::ExitCode;

fn main() -> ExitCode {
    ExitCode::from(betake_cli::print(
        &mut stdout().lock(),
        &betake_cli::render_skill(betake_registry::Installed::from_environment()),
    ))
}
