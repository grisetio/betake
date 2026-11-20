use std::path::PathBuf;

use betake_registry::dump;

fn fixture(name: &str) -> Option<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/registry")
        .join(name);
    std::fs::read_to_string(path).ok()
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
