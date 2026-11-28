#[cfg(test)]
mod support;

use betake_journal::Journal;
use support::{Scratch, differences, fixtures, read_fixture, run};

#[test]
fn the_rust_journal_replays_every_recorded_python_script() {
    let mut found = Vec::new();
    for path in fixtures() {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let (steps, expected) = read_fixture(&path);
        let scratch = Scratch::new(&name);
        found.extend(differences(
            &name,
            &expected,
            &run(&steps, &scratch.0),
            &steps,
        ));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn a_journal_moves_to_a_blocking_thread() {
    fn sendable<T: Send>() {}
    sendable::<Journal>();
}
