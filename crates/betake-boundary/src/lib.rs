pub mod broker;
pub mod cli;
pub mod clock;
pub mod difflib;
pub mod frames;
pub mod json;
pub mod process;
pub mod scratch;
pub mod stand_in;
pub mod workers;

mod independence;

use std::fmt::Display;
use std::path::{Path, PathBuf};

use thiserror::Error;

use clock::Day;
use json::{Text, Value};

#[derive(Debug, Error)]
pub enum CaseError {
    #[error("{at}: {problem}")]
    Invalid { at: String, problem: String },
    #[error("{0}")]
    Recording(String),
}

impl CaseError {
    pub fn invalid(at: &str, problem: impl Display) -> Self {
        Self::Invalid {
            at: at.to_owned(),
            problem: problem.to_string(),
        }
    }
}

#[derive(Debug, Error)]
#[error(
    "{variable} is unset and no --binary was given; run devenv shell -- ci/tier1 {step}, which builds {binary} with cargo, or set {variable} to a {binary} binary"
)]
pub struct BinaryMissing {
    pub variable: &'static str,
    pub step: &'static str,
    pub binary: &'static str,
}

pub fn binary(named: Option<PathBuf>, missing: BinaryMissing) -> Result<PathBuf, BinaryMissing> {
    let named = named
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| {
            std::env::var_os(missing.variable)
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
        })
        .ok_or(missing)?;
    Ok(std::path::absolute(&named).unwrap_or(named))
}

pub fn py_list(items: &[String]) -> String {
    let shown: Vec<String> = items
        .iter()
        .map(|item| Text::from(item.as_str()).repr())
        .collect();
    format!("[{}]", shown.join(", "))
}

#[derive(Debug, Clone)]
pub struct Repository {
    root: PathBuf,
}

impl Repository {
    pub fn at(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn cli_cases(&self) -> PathBuf {
        self.root.join("boundary/cli/cases")
    }

    pub fn cli_skill(&self) -> PathBuf {
        self.root.join("boundary/cli/skill.md")
    }

    pub fn broker_cases(&self) -> PathBuf {
        self.root.join("boundary/broker/cases")
    }

    pub fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned()
    }
}

pub fn canonical_problem(
    repository: &Repository,
    where_: &Path,
    canonical: fn(&Value) -> String,
    rewrite: &str,
) -> Option<String> {
    let text = std::fs::read_to_string(where_).ok()?;
    let data = json::parse(&text).ok()?;
    (text != canonical(&data)).then(|| {
        format!(
            "{} is not in canonical form; rewrite it with {rewrite}",
            repository.relative(where_)
        )
    })
}

#[derive(Debug, Default)]
pub struct Suite {
    pub passed: usize,
    pub waiting: Vec<(String, Day)>,
    pub failed: Vec<(String, Vec<String>)>,
}

impl Suite {
    pub fn gather(names: &[String], results: Vec<Result<Option<Day>, Vec<String>>>) -> Self {
        let mut suite = Self::default();
        for (name, result) in names.iter().zip(results) {
            match result {
                Ok(None) => suite.passed += 1,
                Ok(Some(day)) => suite.waiting.push((name.clone(), day)),
                Err(problems) => suite.failed.push((name.clone(), problems)),
            }
        }
        suite
    }

    pub fn report(&self, kind: &str, executable: &Path, rerun: &str) -> (String, bool) {
        let total = self.passed + self.waiting.len() + self.failed.len();
        let mut lines: Vec<String> = self
            .failed
            .iter()
            .flat_map(|(_, problems)| problems.iter().cloned())
            .collect();
        let mut summary = if self.failed.is_empty() {
            format!(
                "{} {kind} cases pass on {}",
                self.passed,
                executable.display()
            )
        } else {
            let names: Vec<&str> = self.failed.iter().map(|(name, _)| name.as_str()).collect();
            format!(
                "{} of {total} {kind} cases fail on {}; rerun them with {rerun} {}",
                self.failed.len(),
                executable.display(),
                names.join(" ")
            )
        };
        if !self.waiting.is_empty() {
            let waiting: Vec<String> = self
                .waiting
                .iter()
                .map(|(name, day)| format!("{name} from {day}"))
                .collect();
            summary.push_str(&format!(
                "; {} not yet due: {}",
                self.waiting.len(),
                waiting.join(", ")
            ));
        }
        lines.push(summary);
        (lines.join("\n\n"), self.failed.is_empty())
    }
}
