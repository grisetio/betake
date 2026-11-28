mod adapter;
mod json;

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use adapter::{Failure, FakeAdapter};

const USAGE: &str = "usage: betake-fake-adapter <script.json> [--record <path>] [--config <path>]\n       \
betake-fake-adapter --launch-dir <directory> [--config <path>]";
const USAGE_ERROR: u8 = 2;
const FAILED: u8 = 1;

#[derive(Debug, Default)]
struct Options {
    script: Option<PathBuf>,
    launch_dir: Option<PathBuf>,
    record: Option<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
enum UsageError {
    #[error("{0} expects one argument")]
    NoValue(&'static str),
    #[error("unrecognized argument {0:?}")]
    Unrecognized(OsString),
    #[error("give either a script or --launch-dir")]
    NoScript,
}

enum Parsed {
    Run(Options),
    Help,
}

fn long_option(argument: &str) -> Option<(&'static str, Option<String>)> {
    let (name, value) = match argument.split_once('=') {
        Some((name, value)) => (name, Some(value.to_owned())),
        None => (argument, None),
    };
    if name.len() < 3 || !name.starts_with("--") {
        return None;
    }
    ["--help", "--record", "--config", "--launch-dir"]
        .into_iter()
        .find(|option| option.starts_with(name))
        .map(|option| (option, value))
}

fn parse_arguments(arguments: impl IntoIterator<Item = OsString>) -> Result<Parsed, UsageError> {
    let mut options = Options::default();
    let mut positional = Vec::new();
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        let text = argument.to_str().unwrap_or("");
        if text == "--" {
            positional.extend(arguments.by_ref());
            break;
        }
        if text == "-h" {
            return Ok(Parsed::Help);
        }
        let Some((option, inline)) = long_option(text) else {
            if text.starts_with('-') && text.len() > 1 {
                return Err(UsageError::Unrecognized(argument));
            }
            positional.push(argument);
            continue;
        };
        if option == "--help" {
            return Ok(Parsed::Help);
        }
        let value = match inline {
            Some(value) => PathBuf::from(value),
            None => PathBuf::from(arguments.next().ok_or(UsageError::NoValue(option))?),
        };
        match option {
            "--record" => options.record = Some(value),
            "--launch-dir" => options.launch_dir = Some(value),
            _ => {}
        }
    }
    let mut positional = positional.into_iter();
    options.script = positional.next().map(PathBuf::from);
    if let Some(extra) = positional.next() {
        return Err(UsageError::Unrecognized(extra));
    }
    match (&options.script, &options.launch_dir) {
        (Some(_), None) | (None, Some(_)) => Ok(Parsed::Run(options)),
        (Some(script), Some(_)) => Err(UsageError::Unrecognized(script.clone().into())),
        (None, None) => Err(UsageError::NoScript),
    }
}

fn run(script: &Path, record: Option<&Path>) -> Result<i128, Failure> {
    let script = json::parse(&std::fs::read(script)?)?;
    let record = record.map(File::create).transpose()?;
    let stdout = io::stdout().lock();
    let mut stdin = io::stdin().lock();
    FakeAdapter::new(script, stdout, record)?.serve(&mut stdin)
}

struct Ended(PathBuf);

impl Drop for Ended {
    fn drop(&mut self) {
        let _ = OpenOptions::new().create(true).append(true).open(&self.0);
    }
}

fn claim_launch(directory: &Path) -> io::Result<u64> {
    let mut launch = 1;
    loop {
        let claimed = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(directory.join(format!("asked-{launch}.jsonl")));
        match claimed {
            Ok(_) => return Ok(launch),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => launch += 1,
            Err(error) => return Err(error),
        }
    }
}

fn run_launch(directory: &Path, record: Option<&Path>) -> Result<i128, Failure> {
    let launch = claim_launch(directory)?;
    let _ended = Ended(directory.join(format!("ended-{launch}")));
    let mut scripted = launch;
    while scripted > 1 && !directory.join(format!("script-{scripted}.json")).is_file() {
        scripted -= 1;
    }
    let asked = directory.join(format!("asked-{launch}.jsonl"));
    run(
        &directory.join(format!("script-{scripted}.json")),
        Some(record.unwrap_or(&asked)),
    )
}

fn main() -> ExitCode {
    let options = match parse_arguments(std::env::args_os().skip(1)) {
        Ok(Parsed::Run(options)) => options,
        Ok(Parsed::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("{USAGE}\nbetake-fake-adapter: {error}");
            return ExitCode::from(USAGE_ERROR);
        }
    };
    let served = match (&options.launch_dir, &options.script) {
        (Some(directory), _) => run_launch(directory, options.record.as_deref()),
        (None, Some(script)) => run(script, options.record.as_deref()),
        (None, None) => Ok(i128::from(USAGE_ERROR)),
    };
    match served {
        Ok(code) => ExitCode::from(u8::try_from(code & 0xff).unwrap_or(FAILED)),
        Err(error) => {
            eprintln!("betake-fake-adapter: {error}");
            ExitCode::from(FAILED)
        }
    }
}
