pub mod cases;
pub mod journal;
pub mod placeholders;
pub mod record;
pub mod run;
pub mod vault;

use crate::cli::cases::canonical;
use crate::clock::Day;
use crate::{Repository, Suite, canonical_problem, workers};
use run::{Launch, failure};

pub const WORKER_CAP: usize = 8;

pub fn check_case(
    repository: &Repository,
    name: &str,
    launch: &Launch<'_>,
) -> Result<Option<Day>, Vec<String>> {
    let mut problems: Vec<String> = Vec::new();
    problems.extend(canonical_problem(
        repository,
        &repository.broker_cases().join(name).join(cases::CASE_FILE),
        canonical,
        &format!(
            "betake-boundary broker-record --binary {} {name}",
            launch.executable.display()
        ),
    ));
    match cases::load(repository, name) {
        Err(error) => problems.push(error.to_string()),
        Ok(case) => match run::run(&case, launch) {
            Err(error) => problems.push(format!(
                "case {name} could not run on {}: {error}",
                launch.executable.display()
            )),
            Ok(outcome) => problems.extend(failure(&case, &outcome, launch.executable)),
        },
    }
    if problems.is_empty() {
        Ok(None)
    } else {
        Err(problems)
    }
}

pub fn suite(
    repository: &Repository,
    names: &[String],
    launch: &Launch<'_>,
    workers: usize,
) -> Suite {
    let results = workers::map(names, workers, |name| check_case(repository, name, launch));
    Suite::gather(names, results)
}
