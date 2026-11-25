#![cfg(test)]

use std::collections::BTreeSet;
use std::path::PathBuf;

use betake_firefox::wire::command::Method;
use betake_firefox::wire::error::{ErrorClass, ExtensionError};
use betake_firefox::wire::event::EventName;
use betake_firefox::wire::json::Object;

const TABLE_OPENINGS: [&str; 3] = [
    "const commandsFor = ",
    "function commandsFor(",
    "function commands(",
];

fn sources() -> Vec<String> {
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../src/betake/firefox_experiment");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "js"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty());
    paths
        .iter()
        .map(|path| std::fs::read_to_string(path).unwrap())
        .collect()
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_word(letter: char) -> bool {
    letter.is_ascii_lowercase() || letter == '_'
}

fn word(text: &str) -> &str {
    text.split(|letter: char| !(is_word(letter) || letter.is_ascii_digit()))
        .next()
        .unwrap_or_default()
}

fn property(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let line = line.strip_prefix("async ").unwrap_or(line);
    let name = word(line);
    let after = line.strip_prefix(name)?.trim_start();
    (name.starts_with(is_word) && after.starts_with(['(', ':'])).then_some(name)
}

fn table<'a>(lines: &[&'a str], at: usize) -> Vec<&'a str> {
    let mut names = Vec::new();
    for line in lines.iter().filter(|line| !line.trim().is_empty()) {
        if indent(line) < at {
            break;
        }
        if indent(line) == at {
            names.extend(property(line));
        }
    }
    names
}

fn commands(source: &str) -> Vec<&str> {
    let lines: Vec<&str> = source.lines().collect();
    let mut names = Vec::new();
    for (number, line) in lines.iter().enumerate() {
        let at = indent(line);
        if !TABLE_OPENINGS
            .iter()
            .any(|opening| line.trim_start().starts_with(opening))
        {
            continue;
        }
        let body = &lines[number + 1..];
        if line.trim_end().ends_with("({") {
            names.extend(table(body, at + 2));
            continue;
        }
        let returned = format!("{}return {{", " ".repeat(at + 2));
        let end = body
            .iter()
            .position(|later| !later.trim().is_empty() && indent(later) <= at)
            .unwrap_or(body.len());
        if let Some(opened) = body[..end]
            .iter()
            .position(|later| later.trim_end() == returned)
        {
            names.extend(table(&body[opened + 1..], at + 4));
        }
    }
    names
}

fn quoted_after<'a>(source: &'a str, opening: &str) -> Vec<&'a str> {
    let mut names = Vec::new();
    let mut rest = source;
    while let Some((before, after)) = rest.split_once(opening) {
        let name = word(after);
        let bounded = !before.ends_with(|last: char| last.is_ascii_alphanumeric() || last == '_');
        let closed = after
            .strip_prefix(name)
            .is_some_and(|tail| tail.starts_with('"'));
        if bounded && closed && !name.is_empty() {
            names.push(name);
        }
        rest = after;
    }
    names
}

fn raised(source: &str) -> Vec<&str> {
    let mut classes = quoted_after(source, "class: \"");
    for raising in source.split("new DriverError(").skip(1) {
        let argument = raising.split([',', ')']).next().unwrap_or_default();
        classes.extend(quoted_after(argument, "\""));
    }
    classes
}

fn gathered<'a>(sources: &'a [String], names: fn(&'a str) -> Vec<&'a str>) -> BTreeSet<&'a str> {
    sources.iter().flat_map(|source| names(source)).collect()
}

#[test]
fn the_commands_are_exactly_the_extension_s_command_tables() {
    let sources = sources();
    let listed: Vec<&str> = sources.iter().flat_map(|source| commands(source)).collect();
    let extension: BTreeSet<&str> = listed.iter().copied().collect();
    let ours: BTreeSet<&str> = Method::ALL.iter().map(|method| method.as_str()).collect();

    assert_eq!(listed.len(), extension.len(), "a command is defined twice");
    assert_eq!(55, ours.len());
    assert_eq!(extension, ours);
}

#[test]
fn the_events_are_exactly_the_events_the_extension_emits() {
    let sources = sources();
    let extension = gathered(&sources, |source| quoted_after(source, "name: \""));
    let ours: BTreeSet<&str> = EventName::ALL.iter().map(|name| name.as_str()).collect();

    assert_eq!(15, ours.len());
    assert_eq!(extension, ours);
}

#[test]
fn every_named_error_class_is_raised_and_the_rest_keep_their_text() {
    let sources = sources();
    let extension = gathered(&sources, raised);
    let ours: BTreeSet<&str> = ErrorClass::ALL.iter().map(|class| class.as_str()).collect();

    assert_eq!(14, ours.len());
    assert!(ours.is_subset(&extension), "{ours:?} are not all raised");
    assert!(extension.len() > ours.len());
    for class in extension.difference(&ours) {
        let payload = Object::new().with("class", *class).into();
        assert_eq!(
            ExtensionError::Other((*class).to_owned()),
            ExtensionError::decode(&payload)
        );
    }
}
