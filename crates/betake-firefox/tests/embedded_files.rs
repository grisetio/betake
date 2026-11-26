#![cfg(test)]

use std::path::{Path, PathBuf};
use std::process::Command;

use betake_firefox::{extension, scripts};
use serde_json::Value;

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn the_extension_files_are_the_ones_python_packs_in_its_order() {
    let path = repository().join("fixtures/firefox/extension/files.json");
    let vector: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let recorded: Vec<&str> = vector["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    let embedded: Vec<&str> = extension::FILES.iter().map(|file| file.name).collect();

    assert!(!recorded.is_empty());
    assert_eq!(
        recorded, embedded,
        "list the recorded files in crates/betake-firefox/src/extension.rs"
    );
}

#[test]
fn every_script_python_records_has_a_constant() {
    let mut recorded: Vec<String> =
        std::fs::read_dir(repository().join("fixtures/firefox/scripts"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
    recorded.sort();
    let mut embedded: Vec<String> = scripts::ALL
        .iter()
        .map(|(name, _)| format!("{name}.js"))
        .collect();
    embedded.sort();

    assert_eq!(
        recorded, embedded,
        "list the recorded scripts in crates/betake-firefox/src/scripts.rs"
    );
    assert!(scripts::ALL.iter().all(|(_, source)| source.contains("=>")));
}

#[test]
fn python_reads_the_archive_as_it_reads_its_own() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("experiment.zip");
    std::fs::write(&path, extension::archive()).unwrap();
    let repository = repository();
    let source = repository.join("src");
    let inherited = std::env::var_os("PYTHONPATH").unwrap_or_default();
    let python_path =
        std::env::join_paths(std::iter::once(source).chain(std::env::split_paths(&inherited)))
            .unwrap();

    let compared = Command::new("python")
        .args(["-m", "tests.firefox_embedded"])
        .arg(&path)
        .current_dir(&repository)
        .env("PYTHONPATH", python_path)
        .output()
        .unwrap();

    assert!(
        compared.status.success(),
        "{}",
        String::from_utf8_lossy(&compared.stderr)
    );
}

fn embedded(name: &str) -> &'static str {
    let file = extension::FILES
        .iter()
        .find(|file| file.name == name)
        .unwrap_or_else(|| panic!("{name} is not embedded"));
    std::str::from_utf8(file.content).unwrap()
}

fn calls(script: &str, function: &str) -> bool {
    script
        .match_indices(&format!("{function}("))
        .any(|(at, _)| {
            !script
                .get(..at)
                .unwrap_or_default()
                .chars()
                .next_back()
                .is_some_and(|before| before.is_alphanumeric() || before == '_')
        })
}

#[test]
fn every_api_loaded_at_startup_answers_the_startup_event() {
    let manifest: Value = serde_json::from_str(embedded("manifest.json")).unwrap();
    let apis = manifest["experiment_apis"].as_object().unwrap();
    let mut started = 0;
    for (name, api) in apis {
        let parent = &api["parent"];
        let events = parent["events"].as_array().cloned().unwrap_or_default();
        if events.iter().any(|event| event == "startup") {
            started += 1;
            let script = embedded(parent["script"].as_str().unwrap());
            assert!(calls(script, "onStartup"), "{name}");
        }
    }
    assert!(started > 0);
}
