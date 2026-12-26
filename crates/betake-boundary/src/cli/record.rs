use std::io::Write;
use std::path::Path;

use super::cases::{
    CASE_FILE, Case, StreamMode, canonical, case_names, comparable, frame_text, load, read_case,
};
use super::run::{Outcome, recorded, run, values_on};
use crate::clock::Day;
use crate::json::{self, Value};
use crate::process::Status;
use crate::{CaseError, Repository};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recorded {
    Changed(Vec<&'static str>),
    Waiting(Day),
}

fn write_stream(case: &Case, stream: super::cases::Stream, data: &[u8]) -> Result<bool, CaseError> {
    let path = case.stream_path(stream);
    let failed =
        |error: std::io::Error| CaseError::Recording(format!("{}: {error}", path.display()));
    if path.exists() && std::fs::read(&path).map_err(failed)? == data {
        return Ok(false);
    }
    if data.is_empty() && path.file_name().is_some_and(|name| name == stream.name()) {
        if !path.exists() {
            return Ok(false);
        }
        std::fs::remove_file(&path).map_err(failed)?;
        return Ok(true);
    }
    std::fs::write(&path, data).map_err(failed)?;
    Ok(true)
}

fn recorded_frame(
    case: &Case,
    index: usize,
    number: usize,
    text: &str,
    outcome: &Outcome,
) -> Result<Value, CaseError> {
    let at = format!(
        "{}: frame {} on connection {}",
        case.name,
        number + 1,
        index + 1
    );
    let message = json::parse(text)
        .map_err(|_| CaseError::Recording(format!("{at} cannot be recorded: {text}")))?;
    if message.entries().is_none() || frame_text(&message) != text {
        return Err(CaseError::Recording(format!(
            "{at} is not compact ASCII JSON, so no receive object reproduces it: {text}"
        )));
    }
    let replaced = String::from_utf8_lossy(&recorded(text.as_bytes(), &values_on(outcome, index)))
        .into_owned();
    json::parse(&comparable(&replaced))
        .map_err(|_| CaseError::Recording(format!("{at} cannot be recorded: {replaced}")))
}

fn recorded_connections(
    case: &Case,
    data: &Value,
    outcome: &Outcome,
) -> Result<Vec<Value>, CaseError> {
    let scripted: Vec<Value> = data
        .get("connections")
        .and_then(Value::items)
        .cloned()
        .unwrap_or_default();
    let mut rewritten = Vec::new();
    for (index, messages) in outcome.connections.iter().enumerate() {
        let mut steps: Vec<Value> = scripted
            .get(index)
            .and_then(Value::items)
            .cloned()
            .unwrap_or_default();
        for (number, text) in messages.iter().enumerate() {
            if number == steps.len() {
                steps.push(Value::object([("send", Value::Array(Vec::new()))]));
            }
            let mut step = vec![(
                "receive".to_owned(),
                recorded_frame(case, index, number, text, outcome)?,
            )];
            if let Some(existing) = steps.get(number).and_then(Value::entries) {
                step.extend(existing.iter().filter(|(key, _)| key != "receive").cloned());
            }
            if let Some(slot) = steps.get_mut(number) {
                *slot = Value::Object(step);
            }
        }
        rewritten.push(Value::Array(steps));
    }
    rewritten.extend(scripted.into_iter().skip(outcome.connections.len()));
    Ok(rewritten)
}

pub fn record_outcome(
    repository: &Repository,
    case: &Case,
    outcome: &Outcome,
) -> Result<Vec<&'static str>, CaseError> {
    let where_ = case.directory.join(CASE_FILE);
    let mut data = read_case(repository, &where_)?;
    let exit = match &outcome.exit {
        Status::Code(code) => Value::int(*code),
        Status::Text(text) => Value::text(text),
    };
    let connections = if !outcome.connections.is_empty() || data.get("connections").is_some() {
        Some(recorded_connections(case, &data, outcome)?)
    } else {
        None
    };
    if let Value::Object(entries) = &mut data {
        Value::insert(entries, "exit", exit);
        if let Some(connections) = connections {
            Value::insert(entries, "connections", Value::Array(connections));
        }
    }
    let text = canonical(&data);
    let mut changed = Vec::new();
    for stream in super::cases::Stream::ALL {
        if case.mode(stream) == StreamMode::Pipe
            && write_stream(
                case,
                stream,
                &recorded(outcome.stream(stream), &outcome.values),
            )?
        {
            changed.push(stream.name());
        }
    }
    let current = std::fs::read_to_string(&where_).unwrap_or_default();
    if text != current {
        std::fs::write(&where_, text)
            .map_err(|error| CaseError::Recording(format!("{}: {error}", where_.display())))?;
        changed.push(CASE_FILE);
    }
    Ok(changed)
}

pub fn record(
    repository: &Repository,
    name: &str,
    executable: &Path,
    skill_hash: &str,
) -> Result<Recorded, CaseError> {
    let case = load(repository, name)?;
    if let Some(day) = case.waits_until(Day::today()) {
        return Ok(Recorded::Waiting(day));
    }
    let outcome = run(&case, executable, skill_hash).map_err(|error| {
        CaseError::Recording(format!(
            "case {name} could not run on {}: {error}",
            executable.display()
        ))
    })?;
    record_outcome(repository, &case, &outcome).map(Recorded::Changed)
}

pub fn unknown(repository: &Repository, names: &[String]) -> Vec<String> {
    let known = case_names(&repository.cli_cases());
    let mut unknown: Vec<String> = names
        .iter()
        .filter(|name| !known.contains(name))
        .cloned()
        .collect();
    unknown.sort();
    unknown.dedup();
    unknown
}

pub fn record_all(
    names: &[String],
    executable: &Path,
    mut record: impl FnMut(&str) -> Result<Recorded, CaseError>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> u8 {
    let (mut ran, mut rewritten, mut waiting, mut failed) = (0, 0, 0, 0);
    for name in names {
        match record(name) {
            Err(error) => {
                let _ = writeln!(err, "{error}");
                failed += 1;
            }
            Ok(Recorded::Waiting(day)) => {
                let _ = writeln!(out, "{name}: runs from {day}, so it was not recorded");
                waiting += 1;
            }
            Ok(Recorded::Changed(changed)) => {
                ran += 1;
                if !changed.is_empty() {
                    rewritten += 1;
                    let _ = writeln!(out, "{name}: rewrote {}", changed.join(", "));
                }
            }
        }
    }
    let mut parts = vec![
        format!("recorded {ran} cases from {}", executable.display()),
        format!("{rewritten} changed"),
    ];
    if waiting > 0 {
        parts.push(format!("{waiting} not yet due"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    parts.push("review with git diff".to_owned());
    let _ = writeln!(out, "{}", parts.join("; "));
    u8::from(failed > 0)
}
