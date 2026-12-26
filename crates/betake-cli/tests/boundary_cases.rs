use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use betake_cli::{DOCTOR_COMMAND, parse_command, render_skill};
use betake_protocol::{Object, Value, decode_payload};
use betake_registry::{Component, Engine, Installed};

const FEWEST_RECORDED_REQUESTS: usize = 30;
const CASE_FILE: &str = "case.json";

fn boundary() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boundary/cli")
}

fn case_names() -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(boundary().join("cases"))? {
        let entry = entry?;
        if entry.path().join(CASE_FILE).is_file() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    names.sort();
    Ok(names)
}

fn case(name: &str) -> Option<Object> {
    let text = fs::read(boundary().join("cases").join(name).join(CASE_FILE)).ok()?;
    decode_payload(&text).ok()
}

fn typed_arguments(case: &Object) -> Option<Vec<String>> {
    let Some(Value::Array(args)) = case.get("args") else {
        return None;
    };
    args.iter()
        .map(|arg| match arg {
            Value::String(text) => text.to_utf8(),
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Array(_)
            | Value::Object(_) => None,
        })
        .collect()
}

fn recorded_request(case: &Object) -> Option<&Object> {
    let Some(Value::Array(connections)) = case.get("connections") else {
        return None;
    };
    connections
        .iter()
        .filter_map(|steps| match steps {
            Value::Array(steps) => Some(steps),
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Object(_) => None,
        })
        .flatten()
        .find_map(|step| {
            let Value::Object(step) = step else {
                return None;
            };
            let Some(Value::Object(received)) = step.get("receive") else {
                return None;
            };
            (received.get("type") == Some(&Value::String("request".into()))).then_some(received)
        })
}

fn in_declared_order(sent: &[String], declared: &[&str]) -> bool {
    let mut declared = declared.iter();
    sent.iter()
        .all(|name| declared.any(|candidate| candidate == name))
}

#[test]
fn the_generated_skill_is_the_checked_in_skill() {
    assert_eq!(
        fs::read_to_string(boundary().join("skill.md")).unwrap(),
        render_skill(Installed::SIGNED_IN)
    );
}

#[test]
fn the_skill_binary_prints_the_checked_in_skill() {
    let mut skill = Command::new(env!("CARGO_BIN_EXE_betake-skill"));
    for variable in Component::ALL
        .iter()
        .filter_map(|component| component.variable())
    {
        skill.env_remove(variable);
    }
    let output = skill.stdin(Stdio::null()).output().unwrap();
    assert_eq!(Some(0), output.status.code());
    assert_eq!(b"", output.stderr.as_slice());
    assert_eq!(
        fs::read(boundary().join("skill.md")).unwrap(),
        output.stdout
    );
}

#[test]
fn every_recorded_request_carries_what_the_parser_builds() {
    let with_lab_engines = Installed::SIGNED_IN.with(Component::Engine(Engine::ChromeForTesting));
    let mut compared = 0;
    for name in case_names().unwrap() {
        let case = case(&name).unwrap_or_else(|| panic!("{name}: the case file is not JSON"));
        if case.get("files").is_some() {
            continue;
        }
        let (Some(arguments), Some(request)) = (typed_arguments(&case), recorded_request(&case))
        else {
            continue;
        };
        let doctor_builds_the_request = arguments
            .first()
            .is_some_and(|command| command == DOCTOR_COMMAND);
        if doctor_builds_the_request {
            continue;
        }
        let parsed = parse_command(&arguments, Installed::SIGNED_IN)
            .unwrap_or_else(|refusal| panic!("{name}: {arguments:?} is refused: {refusal}"));
        for component in [
            Component::Engine(Engine::ChromeForTesting),
            Component::Engine(Engine::WebKit),
        ] {
            assert_eq!(
                Ok(&parsed),
                parse_command(&arguments, with_lab_engines.with(component))
                    .as_ref()
                    .map_err(ToString::to_string),
                "{name}: a lab engine changes the request"
            );
        }
        assert_eq!(
            Some(&Value::String(parsed.command.operation.name().into())),
            request.get("operation"),
            "{name}: operation"
        );
        assert_eq!(
            Some(&Value::Object(parsed.arguments.clone())),
            request.get("arguments"),
            "{name}: arguments"
        );
        assert_eq!(
            request.get("debug") == Some(&Value::Bool(true)),
            parsed.debug,
            "{name}: debug"
        );
        let sent: Vec<String> = parsed
            .arguments
            .iter()
            .map(|(key, _)| key.to_string())
            .collect();
        let declared: Vec<&str> = parsed
            .command
            .request_arguments()
            .map(|argument| argument.name.name())
            .collect();
        assert!(
            in_declared_order(&sent, &declared),
            "{name}: {sent:?} is not in the declared order {declared:?}"
        );
        compared += 1;
    }
    assert!(
        compared >= FEWEST_RECORDED_REQUESTS,
        "only {compared} cases record a request"
    );
}
