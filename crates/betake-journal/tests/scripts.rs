#[cfg(test)]
mod support;

use betake_journal::Journal;
use support::{Python, Scratch, differences, fixtures, read_fixture, run};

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
fn each_journal_continues_what_the_other_wrote() {
    let mut python = Python::start();
    let mut found = Vec::new();
    for path in fixtures() {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let (steps, expected) = read_fixture(&path);
        let mut bounds: Vec<usize> = steps
            .iter()
            .enumerate()
            .filter(|(index, step)| *index > 0 && step["do"] == "open")
            .map(|(index, _)| index)
            .collect();
        bounds.insert(0, 0);
        bounds.push(steps.len());
        for rust_first in [true, false] {
            let scratch = Scratch::new(&name);
            let mut actual = Vec::new();
            for (segment, window) in bounds.windows(2).enumerate() {
                let (start, stop) = (window[0], window[1]);
                if (segment % 2 == 0) == rust_first {
                    actual.extend(run(&steps[start..stop], &scratch.0));
                } else {
                    actual.extend(python.run(&path, &scratch.0, start, stop));
                }
            }
            let order = if rust_first {
                "rust first"
            } else {
                "python first"
            };
            found.extend(differences(
                &format!("{name} ({order})"),
                &expected,
                &actual,
                &steps,
            ));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn a_journal_moves_to_a_blocking_thread() {
    fn sendable<T: Send>() {}
    sendable::<Journal>();
}
