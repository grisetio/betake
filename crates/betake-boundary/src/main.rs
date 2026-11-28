use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use betake_boundary::broker::{self, run::Launch};
use betake_boundary::cli::{self, record, run, skill_hash};
use betake_boundary::{BinaryMissing, Repository, binary, stand_in, workers};

const USAGE: &str = "usage: betake-boundary cli [--binary BETAKE] [--workers N] [CASE...]
       betake-boundary cli-record [--binary BETAKE] [CASE...]
       betake-boundary broker [--binary BETAKE_BROKER] [--workers N] [CASE...]
       betake-boundary broker-record [--binary BETAKE_BROKER] [CASE...]
       betake-boundary skill-hash BETAKE SKILL_FILE
Run it from the repository root; it reads the cases under boundary/.";
const USAGE_ERROR: u8 = 2;
const FAILED: u8 = 1;

#[derive(Debug, Default)]
struct Options {
    binary: Option<PathBuf>,
    workers: Option<usize>,
    names: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
enum UsageError {
    #[error("{0} expects a value")]
    NoValue(&'static str),
    #[error("--workers expects a positive number, not {0:?}")]
    Workers(String),
    #[error("unrecognized argument {0:?}")]
    Unrecognized(OsString),
    #[error("{0}")]
    Missing(#[from] BinaryMissing),
    #[error("no such cases: {0}")]
    Unknown(String),
    #[error("{0}")]
    Repository(String),
}

fn parse(
    arguments: impl IntoIterator<Item = OsString>,
    takes_workers: bool,
) -> Result<Options, UsageError> {
    let mut options = Options::default();
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        let Some(text) = argument.to_str().map(str::to_owned) else {
            return Err(UsageError::Unrecognized(argument));
        };
        let (name, inline) = match text.split_once('=') {
            Some((name, value)) if name.starts_with("--") => {
                (name.to_owned(), Some(value.to_owned()))
            }
            _ => (text.clone(), None),
        };
        match name.as_str() {
            "--" => {
                for rest in arguments.by_ref() {
                    options
                        .names
                        .push(rest.into_string().map_err(UsageError::Unrecognized)?);
                }
            }
            "--binary" => {
                let value = inline
                    .map(OsString::from)
                    .or_else(|| arguments.next())
                    .ok_or(UsageError::NoValue("--binary"))?;
                options.binary = Some(PathBuf::from(value));
            }
            "--workers" if takes_workers => {
                let value = inline
                    .or_else(|| arguments.next().and_then(|value| value.into_string().ok()))
                    .ok_or(UsageError::NoValue("--workers"))?;
                let count = value
                    .parse::<usize>()
                    .ok()
                    .filter(|count| *count > 0)
                    .ok_or(UsageError::Workers(value))?;
                options.workers = Some(count);
            }
            _ if text.starts_with('-') && text.len() > 1 => {
                return Err(UsageError::Unrecognized(argument));
            }
            _ => options.names.push(text),
        }
    }
    Ok(options)
}

fn repository() -> Result<Repository, UsageError> {
    let root = std::env::current_dir().map_err(|error| {
        UsageError::Repository(format!("the working directory cannot be read: {error}"))
    })?;
    let repository = Repository::at(&root);
    if !repository.cli_cases().is_dir() || !repository.broker_cases().is_dir() {
        return Err(UsageError::Repository(format!(
            "{} holds no boundary/cli/cases or boundary/broker/cases; run betake-boundary from the repository root",
            root.display()
        )));
    }
    Ok(repository)
}

fn chosen(names: Vec<String>, known: Vec<String>) -> Result<Vec<String>, UsageError> {
    if names.is_empty() {
        return Ok(known);
    }
    let mut unknown: Vec<String> = names
        .iter()
        .filter(|name| !known.contains(name))
        .cloned()
        .collect();
    unknown.sort();
    unknown.dedup();
    if unknown.is_empty() {
        Ok(names)
    } else {
        Err(UsageError::Unknown(unknown.join(", ")))
    }
}

const CLI_MISSING: BinaryMissing = BinaryMissing {
    variable: run::BINARY_VARIABLE,
    step: "boundary",
    binary: "betake",
};

fn cli_suite(arguments: Vec<OsString>) -> Result<u8, UsageError> {
    let options = parse(arguments, true)?;
    let repository = repository()?;
    let executable = binary(options.binary, CLI_MISSING)?;
    let names = chosen(
        options.names,
        cli::cases::case_names(&repository.cli_cases()),
    )?;
    let hash = run::skill_hash(&repository.cli_skill()).map_err(|error| {
        UsageError::Repository(format!(
            "{}: {error}",
            repository.relative(&repository.cli_skill())
        ))
    })?;
    let suite = cli::suite(
        &repository,
        &names,
        &executable,
        workers::count(options.workers, cli::WORKER_CAP),
        &hash,
    );
    let (report, passed) = suite.report(
        "CLI",
        &executable,
        &format!("betake-boundary cli --binary {}", executable.display()),
    );
    println!("{report}");
    Ok(if passed { 0 } else { FAILED })
}

fn cli_record(arguments: Vec<OsString>) -> Result<u8, UsageError> {
    let options = parse(arguments, false)?;
    let repository = repository()?;
    let executable = binary(options.binary, CLI_MISSING)?;
    let names = chosen(
        options.names,
        cli::cases::case_names(&repository.cli_cases()),
    )?;
    let hash = run::skill_hash(&repository.cli_skill())
        .map_err(|error| UsageError::Repository(error.to_string()))?;
    Ok(record::record_all(
        &names,
        &executable,
        |name| record::record(&repository, name, &executable, &hash),
        &mut io::stdout(),
        &mut io::stderr(),
    ))
}

const BROKER_MISSING: BinaryMissing = BinaryMissing {
    variable: broker::run::BINARY_VARIABLE,
    step: "broker-boundary",
    binary: "betake-broker",
};

fn broker_suite(arguments: Vec<OsString>) -> Result<u8, UsageError> {
    let options = parse(arguments, true)?;
    let repository = repository()?;
    let executable = binary(options.binary, BROKER_MISSING)?;
    let names = chosen(options.names, broker::cases::case_names(&repository))?;
    let fake_adapter = broker::run::fake_adapter();
    let launch = Launch {
        executable: &executable,
        fake_adapter: fake_adapter.as_deref(),
        ready: broker::run::READY,
    };
    let suite = broker::suite(
        &repository,
        &names,
        &launch,
        workers::count(options.workers, broker::WORKER_CAP),
    );
    let (report, passed) = suite.report(
        "broker",
        &executable,
        &format!("betake-boundary broker --binary {}", executable.display()),
    );
    println!("{report}");
    Ok(if passed { 0 } else { FAILED })
}

fn broker_record(arguments: Vec<OsString>) -> Result<u8, UsageError> {
    let options = parse(arguments, false)?;
    let repository = repository()?;
    let executable = binary(options.binary, BROKER_MISSING)?;
    let names = chosen(options.names, broker::cases::case_names(&repository))?;
    let fake_adapter = broker::run::fake_adapter();
    let launch = Launch {
        executable: &executable,
        fake_adapter: fake_adapter.as_deref(),
        ready: broker::run::READY,
    };
    Ok(broker::record::record_all(
        &names,
        &launch,
        |name| broker::record::record(&repository, name, &launch),
        &mut io::stdout(),
        &mut io::stderr(),
    ))
}

fn skill(arguments: &[OsString]) -> u8 {
    let [executable, skill] = arguments else {
        eprintln!("{}", skill_hash::USAGE);
        return USAGE_ERROR;
    };
    match skill_hash::mismatch(&PathBuf::from(executable), &PathBuf::from(skill)) {
        Ok(None) => 0,
        Ok(Some(problem)) => {
            eprintln!("{problem}");
            FAILED
        }
        Err(error) => {
            eprintln!(
                "package: the skill hash of {} could not be checked: {error}",
                PathBuf::from(executable).display()
            );
            FAILED
        }
    }
}

fn main() -> ExitCode {
    let mut arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    if arguments.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(USAGE_ERROR);
    }
    let command = arguments.remove(0);
    let ran = match command.to_str() {
        Some("cli") => cli_suite(arguments),
        Some("cli-record") => cli_record(arguments),
        Some("skill-hash") => Ok(skill(&arguments)),
        Some("broker") => broker_suite(arguments),
        Some("broker-record") => broker_record(arguments),
        Some("stand-in") => match stand_in::main(&arguments) {
            Ok(code) => Ok(code),
            Err(error) => {
                eprintln!("betake-boundary stand-in: {error}");
                Ok(FAILED)
            }
        },
        Some("-h" | "--help" | "help") => {
            println!("{USAGE}");
            Ok(0)
        }
        _ => Err(UsageError::Unrecognized(command)),
    };
    let _ = io::stdout().flush();
    match ran {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("betake-boundary: {error}\n{USAGE}");
            ExitCode::from(USAGE_ERROR)
        }
    }
}
