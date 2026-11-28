pub mod host;
pub mod paper;
pub mod search;
pub mod studio;

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::clock;
use crate::fixtures::Response;
use crate::harness::snapshot_ref;
use crate::registry::{CaseContext, CaseError, CaseOutcome, shown};
use crate::run::Completed;

pub fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(_) | Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
    }
}

pub fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn os_error(path: &Path, error: &io::Error) -> CaseError {
    CaseError::error("OSError", format!("{}: {error}", path.display()))
}

pub fn read_file(path: &Path) -> CaseOutcome<Vec<u8>> {
    std::fs::read(path).map_err(|error| os_error(path, &error))
}

pub fn write_file(path: &Path, body: &[u8]) -> CaseOutcome {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| os_error(parent, &error))?;
    }
    std::fs::write(path, body).map_err(|error| os_error(path, &error))
}

pub fn fixture_page(ctx: &CaseContext<'_>, name: &str, body: &[u8]) -> CaseOutcome<String> {
    write_file(&ctx.root.join("fixture-pages").join(name), body)?;
    Ok(ctx.pages.url(name))
}

pub fn upload_file(ctx: &CaseContext<'_>, name: &str, body: &[u8]) -> CaseOutcome<PathBuf> {
    let path = ctx.root.join("uploads").join(name);
    write_file(&path, body)?;
    Ok(path)
}

pub fn path_text(path: &Path) -> String {
    path.display().to_string()
}

pub fn at_ref(content: &str, needle: &str) -> CaseOutcome<String> {
    Ok(format!("@{}", snapshot_ref(content, needle)?))
}

pub fn interactive(ctx: &CaseContext<'_>, session: &str, tab: Option<&str>) -> CaseOutcome<String> {
    let mut arguments = vec!["snapshot", "-i"];
    if let Some(tab) = tab {
        arguments.extend(["--tab", tab]);
    }
    Ok(text(&ctx.session_result(session, &arguments)?["content"]))
}

pub fn tab_list(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Vec<Value>> {
    Ok(items(&ctx.session_result(session, &["tab", "list"])?["tabs"]).to_vec())
}

pub fn assert_succeeded(ctx: &CaseContext<'_>, completed: &Completed) -> CaseOutcome {
    ctx.assert_eq_msg(
        0,
        completed.status,
        &format!("{}{}", completed.stdout, completed.stderr),
    )
}

pub fn assert_has_key(ctx: &CaseContext<'_>, key: &str, object: &Value) -> CaseOutcome {
    if object.get(key).is_some() {
        return Ok(());
    }
    ctx.fail(format!("{} not found in {}", shown(&key), shown(object)))
}

pub fn picked(object: &Value, keys: &[&str]) -> Value {
    let mut picked = serde_json::Map::new();
    for key in keys {
        picked.insert((*key).to_owned(), object[*key].clone());
    }
    Value::Object(picked)
}

pub fn without(object: &Value, dropped: &str) -> Value {
    let mut kept = object.as_object().cloned().unwrap_or_default();
    kept.remove(dropped);
    Value::Object(kept)
}

pub fn deadline_after(timeout: Duration) -> Instant {
    clock::now() + timeout
}

pub fn wait_until(
    timeout: Duration,
    mut condition: impl FnMut() -> CaseOutcome<bool>,
) -> CaseOutcome {
    let deadline = deadline_after(timeout);
    while !condition()? {
        if clock::now() > deadline {
            return Err(CaseError::Failed("condition was not met in time".into()));
        }
        clock::pause(Duration::from_millis(10));
    }
    Ok(())
}

pub fn python_json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(character),
            _ => {
                let mut units = [0_u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
    out
}

pub fn bodiless(status: u16) -> Response {
    Response {
        status,
        headers: vec![("Content-Length".into(), "0".into())],
        body: Vec::new(),
    }
}

fn compared(
    ctx: &CaseContext<'_>,
    holds: bool,
    left: impl std::fmt::Display,
    relation: &str,
    right: impl std::fmt::Display,
    message: &str,
) -> CaseOutcome {
    if holds {
        return Ok(());
    }
    let standard = format!("{left} {relation} {right}");
    if message.is_empty() {
        ctx.fail(standard)
    } else {
        ctx.fail(format!("{standard} : {message}"))
    }
}

pub fn assert_at_least(
    ctx: &CaseContext<'_>,
    actual: f64,
    bound: f64,
    message: &str,
) -> CaseOutcome {
    compared(
        ctx,
        actual >= bound,
        actual,
        "not greater than or equal to",
        bound,
        message,
    )
}

pub fn assert_above(ctx: &CaseContext<'_>, actual: f64, bound: f64, message: &str) -> CaseOutcome {
    compared(
        ctx,
        actual > bound,
        actual,
        "not greater than",
        bound,
        message,
    )
}

pub fn assert_below(ctx: &CaseContext<'_>, actual: f64, bound: f64, message: &str) -> CaseOutcome {
    compared(ctx, actual < bound, actual, "not less than", bound, message)
}

pub fn assert_at_most(
    ctx: &CaseContext<'_>,
    actual: f64,
    bound: f64,
    message: &str,
) -> CaseOutcome {
    compared(
        ctx,
        actual <= bound,
        actual,
        "not less than or equal to",
        bound,
        message,
    )
}

pub fn assert_almost(
    ctx: &CaseContext<'_>,
    expected: f64,
    actual: f64,
    delta: f64,
    message: &str,
) -> CaseOutcome {
    let difference = (expected - actual).abs();
    compared(
        ctx,
        difference <= delta,
        expected,
        "!=",
        format!("{actual} within {delta} delta ({difference} difference)"),
        message,
    )
}

pub fn count_f64(count: usize) -> f64 {
    u32::try_from(count).map_or(f64::MAX, f64::from)
}

pub fn non_space_token(text: &str) -> bool {
    !text.is_empty() && !text.chars().any(char::is_whitespace)
}

pub fn ends_after_token(token: &str, suffix: &str) -> bool {
    token.strip_suffix(suffix).is_some_and(non_space_token)
}

pub fn digits(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|each| each.is_ascii_digit())
}
