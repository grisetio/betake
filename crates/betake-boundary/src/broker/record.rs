use std::io::Write;

use super::cases::{CASE_FILE, Case, Step, load};
use super::journal::stored_row;
use super::placeholders::{Template, Unpinned};
use super::run::{
    Launch, Observation, Outcome, Seen, SeenKind, differences, recorded, run, tree_value,
};
use crate::cli::cases::{canonical, read_case};
use crate::json::{self, Format, Value};
use crate::process::Status;
use crate::{CaseError, Repository};

pub const RUNS: usize = 2;

enum Failure {
    Case(CaseError),
    Unpinned(Unpinned),
}

impl From<Unpinned> for Failure {
    fn from(error: Unpinned) -> Self {
        Self::Unpinned(error)
    }
}

fn refuse(text: String) -> Failure {
    Failure::Case(CaseError::Recording(text))
}

fn frame(at: &str, seen: &Seen) -> Result<Value, Failure> {
    let message = json::parse(&seen.text).map_err(|error| refuse(format!("{at}: {error}")))?;
    if message.entries().is_none()
        || message.dump(Format::COMPACT_FINITE).ok().as_deref() != Some(seen.text.as_str())
    {
        return Err(refuse(format!(
            "{at} is not compact ASCII JSON, so no frame object reproduces it: {}",
            seen.text
        )));
    }
    Ok(message)
}

fn status_value(status: &Status) -> Value {
    match status {
        Status::Code(code) => Value::int(*code),
        Status::Text(text) => Value::text(text),
    }
}

fn expectation(
    template: &mut Template,
    at: &str,
    step: &Step,
    raw: &Value,
    runs: (&Outcome, &Outcome),
    seen: (&Observation, &Observation),
) -> Result<Value, Failure> {
    let (first, second) = runs;
    match (step, seen) {
        (
            Step::Receive { connection, .. } | Step::Closed { connection },
            (Observation::Seen(left), Observation::Seen(right)),
        ) => {
            if left.kind != right.kind {
                return Err(refuse(format!(
                    "{at} saw {} once and {} once",
                    left.kind.name(),
                    right.kind.name()
                )));
            }
            if left.kind == SeenKind::Closed {
                return Ok(Value::object([("closed", Value::text(connection))]));
            }
            if left.kind != SeenKind::Frame {
                return Err(refuse(
                    format!("{at} saw {} {}", left.kind.name(), left.text)
                        .trim_end()
                        .to_owned(),
                ));
            }
            let pinned = template.value(
                &recorded(&frame(at, left)?, &first.root),
                &recorded(&frame(at, right)?, &second.root),
                "frame",
                at,
            )?;
            let key = if matches!(step, Step::Receive { line: true, .. }) {
                "line"
            } else {
                "frame"
            };
            Ok(Value::object([
                ("receive", Value::text(connection)),
                (key, pinned),
            ]))
        }
        (Step::Journal { query, .. }, (a, b)) => {
            let (Observation::Rows(a), Observation::Rows(b)) = (a, b) else {
                let shown = if matches!(a, Observation::Rows(_)) {
                    b.shown()
                } else {
                    a.shown()
                };
                return Err(refuse(format!("{at}: {shown}")));
            };
            let rows = template.value(
                &recorded(a, &first.root),
                &recorded(b, &second.root),
                "rows",
                at,
            )?;
            let stored: Vec<Value> = rows.items().into_iter().flatten().map(stored_row).collect();
            Ok(Value::object([
                ("journal", Value::text(query.name())),
                ("rows", Value::Array(stored)),
            ]))
        }
        (Step::Files { .. }, (Observation::Tree(a), Observation::Tree(b))) => {
            let pinned = template.tree(a, b, at).map_err(|_| {
                refuse(format!(
                    "{at} saw {} once and {} once",
                    tree_value(a).repr(),
                    tree_value(b).repr()
                ))
            })?;
            Ok(Value::object([("files", tree_value(&pinned))]))
        }
        (Step::Adapter { .. }, (a, b)) => {
            let (Observation::Asked(a), Observation::Asked(b)) = (a, b) else {
                let shown = if matches!(a, Observation::Asked(_)) {
                    b.shown()
                } else {
                    a.shown()
                };
                return Err(refuse(format!("{at}: {shown}")));
            };
            let pinned = template.value(
                &recorded(a, &first.root),
                &recorded(b, &second.root),
                "adapter",
                at,
            )?;
            Ok(Value::object([("adapter", pinned)]))
        }
        (Step::Vault { .. }, (a, b)) => {
            let (Observation::Vault(a), Observation::Vault(b)) = (a, b) else {
                let shown = if matches!(a, Observation::Vault(_)) {
                    b.shown()
                } else {
                    a.shown()
                };
                return Err(refuse(format!("{at}: {shown}")));
            };
            let pinned = template.value(
                &recorded(a, &first.root),
                &recorded(b, &second.root),
                "vault",
                at,
            )?;
            Ok(Value::object([("vault", pinned)]))
        }
        (Step::Exit { .. }, (Observation::Status(a), Observation::Status(b))) => {
            if a != b {
                return Err(refuse(format!("{at} saw {a} once and {b} once")));
            }
            Ok(Value::object([("exit", status_value(a))]))
        }
        (Step::Output { .. }, (Observation::Output(a), Observation::Output(b))) => {
            if a != b {
                return Err(refuse(format!(
                    "{at} saw {} once and {} once",
                    Value::text(a).repr(),
                    Value::text(b).repr()
                )));
            }
            Ok(Value::object([("output", Value::text(a))]))
        }
        (_, (a, b)) => {
            for observed in [a, b] {
                if !matches!(observed, Observation::Nothing) {
                    return Err(refuse(format!("{at}: {}", observed.shown())));
                }
            }
            Ok(raw.clone())
        }
    }
}

pub fn record(repository: &Repository, name: &str, launch: &Launch<'_>) -> Result<bool, CaseError> {
    let case: Case = load(repository, name)?;
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| run(&case, launch));
        let second = scope.spawn(|| run(&case, launch));
        (first.join(), second.join())
    });
    let ran =
        |joined: std::thread::Result<std::io::Result<Outcome>>| -> Result<Outcome, CaseError> {
            match joined {
                Ok(Ok(outcome)) => Ok(outcome),
                Ok(Err(error)) => Err(CaseError::Recording(format!("{name}: {error}"))),
                Err(_) => Err(CaseError::Recording(format!(
                    "{name}: a run of the case panicked"
                ))),
            }
        };
    let (first, second) = (ran(first)?, ran(second)?);
    for outcome in [&first, &second] {
        if let Some(problem) = &outcome.problem {
            return Err(CaseError::Recording(format!(
                "{name}: {problem}\n{}",
                outcome.log
            )));
        }
    }
    let where_ = case.directory.join(CASE_FILE);
    let mut data = read_case(repository, &where_)?;
    let mut template = Template::new(!case.clock);
    let raw_steps = data
        .get("steps")
        .and_then(Value::items)
        .cloned()
        .unwrap_or_default();
    let mut steps = Vec::new();
    for (number, (step, raw)) in case.steps.iter().zip(&raw_steps).enumerate() {
        let (Some(a), Some(b)) = (
            first.observations.get(number),
            second.observations.get(number),
        ) else {
            break;
        };
        let at = format!("{name}: steps[{number}]");
        match expectation(&mut template, &at, step, raw, (&first, &second), (a, b)) {
            Ok(value) => steps.push(value),
            Err(Failure::Case(error)) => return Err(error),
            Err(Failure::Unpinned(error)) => {
                return Err(CaseError::Recording(format!(
                    "{error}; the case must pin it before it can be recorded"
                )));
            }
        }
    }
    if let Value::Object(entries) = &mut data {
        Value::insert(entries, "steps", Value::Array(steps));
    }
    let text = canonical(&data);
    let changed = text != std::fs::read_to_string(&where_).unwrap_or_default();
    if changed {
        std::fs::write(&where_, &text)
            .map_err(|error| CaseError::Recording(format!("{}: {error}", where_.display())))?;
    }
    let rerecorded = load(repository, name)?;
    for outcome in [&first, &second] {
        let left = differences(&rerecorded, outcome);
        if !left.is_empty() {
            let mut lines = vec![format!("{name}: the recording does not match its own run:")];
            lines.extend(left);
            return Err(CaseError::Recording(lines.join("\n")));
        }
    }
    Ok(changed)
}

pub fn record_all(
    names: &[String],
    launch: &Launch<'_>,
    mut record: impl FnMut(&str) -> Result<bool, CaseError>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> u8 {
    let (mut rewritten, mut failed) = (0, 0);
    for name in names {
        match record(name) {
            Err(error) => {
                let _ = writeln!(err, "{error}");
                failed += 1;
            }
            Ok(true) => {
                rewritten += 1;
                let _ = writeln!(out, "{name}: rewrote {CASE_FILE}");
            }
            Ok(false) => {}
        }
    }
    let _ = writeln!(
        out,
        "recorded {} cases from {}, each run {RUNS} times; {rewritten} changed; review with git diff",
        names.len(),
        launch.executable.display()
    );
    u8::from(failed > 0)
}
