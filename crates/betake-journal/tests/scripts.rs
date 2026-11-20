mod support;

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use betake_journal::Journal;
use serde_json::{Value as Json, json};
use support::{Scratch, differences, fixtures, read_fixture, repository, run};

#[test]
fn the_rust_journal_replays_every_recorded_python_script() {
    let mut found = Vec::new();
    for path in fixtures() {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let (steps, expected) = read_fixture(&path);
        let scratch = Scratch::new(&name);
        found.extend(differences(&name, &expected, &run(&steps, &scratch.0), &steps));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

struct Python {
    child: std::process::Child,
    output: BufReader<std::process::ChildStdout>,
}

impl Python {
    fn start() -> Python {
        let root = repository();
        let mut child = Command::new("python")
            .args(["-m", "tests.journal_scripts"])
            .current_dir(&root)
            .env("PYTHONPATH", root.join("src"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the cross-continuation test runs the Python journal through python on PATH");
        let output = BufReader::new(child.stdout.take().unwrap());
        Python { child, output }
    }

    fn run(&mut self, fixture: &std::path::Path, root: &std::path::Path, start: usize, stop: usize) -> Vec<Json> {
        let request = json!({"fixture": fixture, "root": root, "start": start, "stop": stop});
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }
}

impl Drop for Python {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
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
            let order = if rust_first { "rust first" } else { "python first" };
            found.extend(differences(&format!("{name} ({order})"), &expected, &actual, &steps));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn a_journal_moves_to_a_blocking_thread() {
    fn sendable<T: Send>() {}
    sendable::<Journal>();
}
