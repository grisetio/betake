use std::io::Read as _;
use std::path::Path;
use std::process::ExitCode;

#[path = "../tests/preparation/support.rs"]
mod support;

const USAGE: &str = "usage: preparation_step <root> < step.json";

fn run() -> Result<String, String> {
    let mut arguments = std::env::args_os().skip(1);
    let (Some(root), None) = (arguments.next(), arguments.next()) else {
        return Err(USAGE.to_owned());
    };
    let mut step = String::new();
    std::io::stdin()
        .read_to_string(&mut step)
        .map_err(|error| error.to_string())?;
    let step = serde_json::from_str(&step).map_err(|error| error.to_string())?;
    Ok(support::run_step(Path::new(&root), &step)?.to_string())
}

fn main() -> ExitCode {
    match run() {
        Ok(result) => {
            println!("{result}");
            ExitCode::SUCCESS
        }
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::FAILURE
        }
    }
}
