use std::path::PathBuf;

use betake_protocol::{JsonString, Object, Value, decode_payload};
use betake_registry::{DataPathSyntax, Operation, dump, python_text};

const LAST_CODE_POINT: u32 = 0x10_ffff;

struct EveryPath;

impl DataPathSyntax for EveryPath {
    fn check(&self, _: &JsonString) -> Result<(), String> {
        Ok(())
    }
}

fn fixture(name: &str) -> Option<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/registry")
        .join(name);
    std::fs::read_to_string(path).ok()
}

fn checks() -> Option<Object> {
    decode_payload(fixture("checks.json")?.as_bytes()).ok()
}

fn items(value: Option<&Value>) -> Option<&[Value]> {
    if let Some(Value::Array(items)) = value {
        Some(items)
    } else {
        None
    }
}

fn number(value: &Value) -> Option<u32> {
    if let Value::Integer(integer) = value {
        integer.as_str().parse().ok()
    } else {
        None
    }
}

fn ranges(member: fn(u32) -> bool) -> Vec<(u32, u32)> {
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for code_point in (0..=LAST_CODE_POINT).filter(|code_point| member(*code_point)) {
        match ranges.last_mut() {
            Some((_, last)) if *last + 1 == code_point => *last = code_point,
            Some(_) | None => ranges.push((code_point, code_point)),
        }
    }
    ranges
}

fn recorded_ranges(checks: &Object, name: &str) -> Option<Vec<(u32, u32)>> {
    items(checks.get(name))?
        .iter()
        .map(|pair| {
            let [first, last] = items(Some(pair))? else {
                return None;
            };
            Some((number(first)?, number(last)?))
        })
        .collect()
}

#[test]
fn the_dump_is_the_python_registry() {
    let recorded = fixture("registry.json").unwrap();
    let dumped = dump();
    let first_difference = recorded
        .lines()
        .zip(dumped.lines())
        .enumerate()
        .find(|(_, (python, rust))| python != rust);
    if let Some((line, (python, rust))) = first_difference {
        panic!(
            "line {}: Python has {python:?}, Rust has {rust:?}",
            line + 1
        );
    }
    assert_eq!(recorded.lines().count(), dumped.lines().count());
    assert_eq!(recorded, dumped);
}

#[test]
fn decimal_and_space_are_what_python_reads() {
    let checks = checks().unwrap();
    assert_eq!(
        recorded_ranges(&checks, "decimal").unwrap(),
        ranges(python_text::is_decimal)
    );
    assert_eq!(
        recorded_ranges(&checks, "space").unwrap(),
        ranges(python_text::is_space)
    );
}

#[test]
fn each_operation_refuses_what_python_refuses() {
    let checks = checks().unwrap();
    let cases = items(checks.get("cases")).unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let Value::Object(case) = case else {
            panic!("expected a case, found {case:?}");
        };
        let (Some(Value::String(operation)), Some(Value::Object(arguments))) =
            (case.get("operation"), case.get("arguments"))
        else {
            panic!("case without an operation and arguments: {case:?}");
        };
        let expected = match case.get("refusal") {
            Some(Value::String(refusal)) => refusal.to_utf8(),
            Some(Value::Null) => None,
            other => panic!("expected a refusal or null, found {other:?}"),
        };
        let operation = Operation::named(&operation.to_string()).unwrap();
        let refused = operation
            .command()
            .check(arguments, &EveryPath)
            .err()
            .map(|refusal| refusal.to_string());
        assert_eq!(expected, refused, "{operation:?} {arguments:?}");
    }
}
