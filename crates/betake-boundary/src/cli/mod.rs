pub mod broker;
pub mod cases;
pub mod record;
pub mod run;
pub mod skill_hash;

use std::path::Path;

use crate::clock::Day;
use crate::{Repository, Suite, canonical_problem, workers};
use cases::{CASE_FILE, canonical, load};
use run::{failure, run};

pub const HELP_CASE: &str = "help";
pub const WORKER_CAP: usize = 16;

fn skill_problem(repository: &Repository, name: &str) -> Option<String> {
    if name != HELP_CASE {
        return None;
    }
    let index = std::fs::read_to_string(repository.cli_cases().join(HELP_CASE).join("stdout"))
        .unwrap_or_default();
    let skill = std::fs::read_to_string(repository.cli_skill()).unwrap_or_default();
    (!skill.contains(&format!("```text\n{index}```\n"))).then(|| {
        format!(
            "{} does not embed the stdout of case {HELP_CASE}",
            repository.relative(&repository.cli_skill())
        )
    })
}

pub fn check_case(
    repository: &Repository,
    name: &str,
    executable: &Path,
    skill_hash: &str,
    today: Day,
) -> Result<Option<Day>, Vec<String>> {
    let mut problems: Vec<String> = Vec::new();
    problems.extend(canonical_problem(
        repository,
        &repository.cli_cases().join(name).join(CASE_FILE),
        canonical,
        &format!(
            "betake-boundary cli-record --binary {} {name}",
            executable.display()
        ),
    ));
    problems.extend(skill_problem(repository, name));
    let waiting = match load(repository, name) {
        Err(error) => {
            problems.push(error.to_string());
            None
        }
        Ok(case) => match case.waits_until(today) {
            Some(day) => Some(day),
            None => {
                match run(&case, executable, skill_hash) {
                    Err(error) => problems.push(format!(
                        "case {name} could not run on {}: {error}",
                        executable.display()
                    )),
                    Ok(outcome) => problems.extend(failure(&case, &outcome, executable)),
                }
                None
            }
        },
    };
    if problems.is_empty() {
        Ok(waiting)
    } else {
        Err(problems)
    }
}

pub fn suite(
    repository: &Repository,
    names: &[String],
    executable: &Path,
    workers: usize,
    skill_hash: &str,
) -> Suite {
    let today = Day::today();
    let results = workers::map(names, workers, |name| {
        check_case(repository, name, executable, skill_hash, today)
    });
    Suite::gather(names, results)
}
