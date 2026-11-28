use std::path::{Path, PathBuf};
use std::process::Command;

use crate::text::compiled;
use serde_json::{Value, json};

use super::patchset::{MANIFEST_NAME, Patch, PatchSet, canary_refs, manifest_path, version_tag};
use super::synthetic::{Synthetic, git, run, stem};
use crate::repository;

fn engine_dir() -> PathBuf {
    repository::for_tests().join("engine").join("firefox")
}

fn read_manifest(app: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(manifest_path(app)).unwrap()).unwrap()
}

#[test]
fn independent_gated_patches_pass_alone_and_together() {
    let mut source = Synthetic::new();
    source.add_patch(1, "a.cpp", 5, Some("MOZ_HEADLESS_ONE"));
    source.add_patch(2, "a.cpp", 30, Some("MOZ_HEADLESS_TWO"));
    source.add_patch(3, "b.cpp", 10, Some("MOZ_HEADLESS_THREE"));

    let result = source.check();

    assert_eq!(0, result.code, "{}{}", result.stdout, result.stderr);
    let cases: Vec<&str> = result
        .stdout
        .lines()
        .map(|line| line.split('\t').nth(1).unwrap())
        .collect();
    assert_eq!(3 + 6 + 2, cases.len());
    assert!(cases.contains(&"all in reverse order"));
}

#[test]
fn a_broken_patch_fails_the_check() {
    let mut source = Synthetic::new();
    source.add_patch(1, "a.cpp", 5, Some("MOZ_HEADLESS_ONE"));
    let broken = source.add_patch(2, "b.cpp", 10, Some("MOZ_HEADLESS_TWO"));
    let target = source.patch(&broken);
    let text = std::fs::read_to_string(&target).unwrap();
    std::fs::write(&target, text.replace(" line 9\n", " line nine\n")).unwrap();

    let result = source.check();

    assert_ne!(0, result.code);
    let failed: Vec<&str> = result
        .stdout
        .lines()
        .filter(|line| line.contains("\tFAILED\t"))
        .collect();
    let broken = stem(&broken);
    assert!(
        failed
            .iter()
            .any(|line| line.split('\t').nth(1) == Some(format!("{broken} alone").as_str()))
    );
    assert!(failed.iter().all(|line| line.contains(&broken)));
}

#[test]
fn patches_that_share_context_fail_the_check() {
    let mut source = Synthetic::new();
    source.add_patch(1, "a.cpp", 10, Some("MOZ_HEADLESS_ONE"));
    source.add_patch(2, "a.cpp", 12, Some("MOZ_HEADLESS_TWO"));

    let result = source.check();

    assert_ne!(0, result.code);
    assert!(
        compiled(r"rule\t.*share context in widget/a\.cpp").is_match(&result.stdout),
        "{}",
        result.stdout
    );
}

#[test]
fn an_ungated_patch_fails_the_check() {
    let mut source = Synthetic::new();
    let name = source.add_patch(1, "a.cpp", 5, None);

    let result = source.check();

    assert_ne!(0, result.code);
    assert!(
        result
            .stdout
            .contains(&format!("rule\t{}: declares no Live-Web-Gate", stem(&name)))
    );
}

#[test]
fn a_patch_left_out_of_the_series_is_refused() {
    let mut source = Synthetic::new();
    source.add_patch(1, "a.cpp", 5, Some("MOZ_HEADLESS_ONE"));
    source.add_patch(2, "b.cpp", 5, Some("MOZ_HEADLESS_TWO"));
    std::fs::write(
        source.engine.join("series"),
        format!("{}\n", source.names[0]),
    )
    .unwrap();

    let result = source.check();

    assert_eq!(2, result.code);
    assert!(
        result.stderr.contains("patches missing from series"),
        "{}",
        result.stderr
    );
}

#[test]
fn a_file_missing_at_the_ref_fails_the_patch() {
    let mut source = Synthetic::new();
    source.add_patch(1, "a.cpp", 5, Some("MOZ_HEADLESS_ONE"));
    std::fs::remove_file(source.repository.join("widget").join("a.cpp")).unwrap();

    let result = source.check();

    assert_ne!(0, result.code);
    assert!(result.stdout.contains("missing at"), "{}", result.stdout);
}

struct ManifestCase {
    source: Synthetic,
    first: String,
    second: String,
    app_dir: PathBuf,
}

impl ManifestCase {
    fn new() -> Self {
        let mut source = Synthetic::new();
        let first = source.add_patch(1, "a.cpp", 5, Some("MOZ_HEADLESS_ONE"));
        let second = source.add_patch(2, "b.cpp", 5, Some("MOZ_HEADLESS_TWO"));
        let app_dir = source.root().join("dist");
        std::fs::create_dir_all(
            app_dir
                .join("Nightly.app")
                .join("Contents")
                .join("Resources"),
        )
        .unwrap();
        Self {
            source,
            first,
            second,
            app_dir,
        }
    }

    fn apply(&self, names: &[&str]) {
        for name in names {
            let patch = self.source.patch(name).display().to_string();
            git(&self.source.repository, &["am", "-q", &patch]);
        }
    }

    fn write(&self) -> super::synthetic::Ran {
        let engine = self.source.engine_dir();
        let tree = self.source.repository.display().to_string();
        let app_dir = self.app_dir.display().to_string();
        run(&[
            "firefox",
            "manifest",
            "--engine-dir",
            &engine,
            "--source",
            &tree,
            "--tag",
            "FIREFOX_1_0_RELEASE",
            "--revision",
            &self.source.base,
            "--app-dir",
            &app_dir,
        ])
    }

    fn app(&self) -> PathBuf {
        self.app_dir.join("Nightly.app")
    }
}

#[test]
fn the_manifest_lists_exactly_the_applied_patches() {
    let case = ManifestCase::new();
    case.apply(&[&case.second]);

    let result = case.write();

    assert_eq!(0, result.code, "{}", result.stderr);
    assert_eq!(
        manifest_path(&case.app()).display().to_string(),
        result.stdout.trim()
    );
    let patch = Patch::load(&case.source.patch(&case.second)).unwrap();
    let manifest = read_manifest(&case.app());
    assert_eq!(json!("FIREFOX_1_0_RELEASE"), manifest["tag"]);
    assert_eq!(json!(case.source.base), manifest["revision"]);
    assert_eq!(
        json!([{
            "name": patch.name,
            "subject": "Change 2",
            "gates": ["MOZ_HEADLESS_TWO"],
            "sha256": patch.sha256,
            "bugzilla": null,
        }]),
        manifest["patches"]
    );
}

#[test]
fn the_manifest_keeps_the_order_of_application() {
    let case = ManifestCase::new();
    case.apply(&[&case.second, &case.first]);

    let result = case.write();

    assert_eq!(0, result.code, "{}", result.stderr);
    let names: Vec<Value> = read_manifest(&case.app())["patches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|patch| patch["name"].clone())
        .collect();
    assert_eq!(
        vec![json!(stem(&case.second)), json!(stem(&case.first))],
        names
    );
}

#[test]
fn a_change_outside_the_series_is_refused() {
    let case = ManifestCase::new();
    case.apply(&[&case.first]);
    std::fs::write(
        case.source.repository.join("widget").join("b.cpp"),
        "local edit\n",
    )
    .unwrap();
    git(
        &case.source.repository,
        &["commit", "-q", "-a", "-m", "local edit"],
    );

    let result = case.write();

    assert_eq!(2, result.code);
    assert!(
        result.stderr.contains("matches no patch"),
        "{}",
        result.stderr
    );
}

#[test]
fn uncommitted_changes_are_refused() {
    let case = ManifestCase::new();
    case.apply(&[&case.first]);
    std::fs::write(
        case.source.repository.join("widget").join("b.cpp"),
        "local edit\n",
    )
    .unwrap();

    let result = case.write();

    assert_eq!(2, result.code);
    assert!(result.stderr.contains("uncommitted"), "{}", result.stderr);
}

struct TreeCase {
    case: ManifestCase,
    tree: PathBuf,
}

impl TreeCase {
    fn new() -> Self {
        let case = ManifestCase::new();
        let tree = case.source.root().join("unpacked");
        Self { case, tree }
    }

    fn unpack_with(&self, names: &[&str]) {
        crate::files::copy_tree(
            &self.case.source.repository.join("widget"),
            &self.tree.join("widget"),
        )
        .unwrap();
        for name in names {
            let status = Command::new("patch")
                .args(["-s", "-p1", "--fuzz=0", "-i"])
                .arg(self.case.source.patch(name))
                .current_dir(&self.tree)
                .status()
                .unwrap();
            assert!(status.success());
        }
    }

    fn write(&self) -> super::synthetic::Ran {
        let engine = self.case.source.engine_dir();
        let tree = self.tree.display().to_string();
        let app_dir = self.case.app_dir.display().to_string();
        run(&[
            "firefox",
            "tree-manifest",
            "--engine-dir",
            &engine,
            "--source",
            &tree,
            "--app-dir",
            &app_dir,
        ])
    }
}

#[test]
fn a_tree_patched_without_git_gets_the_series_manifest() {
    let tree = TreeCase::new();
    tree.unpack_with(&[&tree.case.second, &tree.case.first]);

    let result = tree.write();

    assert_eq!(0, result.code, "{}", result.stderr);
    let engine = tree.case.source.engine_dir();
    let series = run(&["firefox", "series-manifest", "--engine-dir", &engine]);
    assert_eq!(
        serde_json::from_str::<Value>(&series.stdout).unwrap(),
        read_manifest(&tree.case.app())
    );
    assert_eq!(
        manifest_path(&tree.case.app()).display().to_string(),
        result.stdout.trim()
    );
}

#[test]
fn a_tree_missing_a_patch_gets_no_manifest() {
    let tree = TreeCase::new();
    tree.unpack_with(&[&tree.case.first]);

    let result = tree.write();

    assert_eq!(2, result.code);
    assert!(
        result
            .stderr
            .contains(&format!("does not carry {}", stem(&tree.case.second))),
        "{}",
        result.stderr
    );
    assert!(!manifest_path(&tree.case.app()).exists());
}

#[test]
fn a_linux_install_gets_the_manifest_beside_its_executable() {
    let tree = TreeCase::new();
    tree.unpack_with(&[&tree.case.first, &tree.case.second]);
    std::fs::remove_dir_all(&tree.case.app_dir).unwrap();
    std::fs::create_dir_all(&tree.case.app_dir).unwrap();
    std::fs::write(tree.case.app_dir.join("firefox"), b"").unwrap();

    let result = tree.write();

    assert_eq!(0, result.code, "{}", result.stderr);
    assert_eq!(
        tree.case.app_dir.join(MANIFEST_NAME).display().to_string(),
        result.stdout.trim()
    );
}

#[test]
fn the_driver_reads_the_manifest_the_build_writes() {
    let root = repository::for_tests();
    let read = |path: &str| std::fs::read_to_string(root.join(path)).unwrap();
    let experiment = read("src/betake/firefox_experiment/parent.js");
    let adapter = read("crates/betake-firefox/src/launch/platform.rs");
    let resources = read("crates/betake-firefox/src/preparation/platform.rs");

    assert_eq!(
        Path::new("Nightly.app/Contents/Resources").join(MANIFEST_NAME),
        manifest_path(Path::new("Nightly.app"))
    );
    assert_eq!(
        Path::new("firefox").join(MANIFEST_NAME),
        manifest_path(Path::new("firefox"))
    );
    assert!(resources.contains("\"Contents/Resources\""));
    assert!(adapter.contains(&format!("PATCH_MANIFEST: &str = \"{MANIFEST_NAME}\"")));
    assert!(experiment.contains(&format!("\"{MANIFEST_NAME}\"")));
}

#[test]
fn canary_checks_the_beta_and_the_current_esr_tags() {
    let details = json!({
        "LATEST_FIREFOX_DEVEL_VERSION": "160.0b3",
        "FIREFOX_ESR": "153.6.0esr",
        "FIREFOX_ESR_NEXT": "",
    });

    assert_eq!(
        vec!["FIREFOX_160_0b3_RELEASE", "FIREFOX_153_6_0esr_RELEASE"],
        canary_refs(&details).unwrap()
    );
}

#[test]
fn canary_prefers_the_next_esr_while_one_exists() {
    let details = json!({
        "LATEST_FIREFOX_DEVEL_VERSION": "176.0b1",
        "FIREFOX_ESR": "153.12.0esr",
        "FIREFOX_ESR_NEXT": "175.0esr",
    });

    assert_eq!(
        "FIREFOX_175_0esr_RELEASE",
        canary_refs(&details).unwrap()[1]
    );
}

#[test]
fn an_unrecognised_version_is_refused() {
    assert_eq!(
        "unrecognised Firefox version '160.0-rc'",
        version_tag("160.0-rc").unwrap_err().to_string()
    );
}

#[test]
fn the_series_keeps_the_rules() {
    let patch_set = PatchSet::load(&engine_dir()).unwrap();

    assert_eq!(Vec::<String>::new(), patch_set.rule_violations());
    assert!(!patch_set.patches.is_empty());
}

#[test]
fn the_pin_names_a_tag_and_its_commit() {
    let (tag, revision) = PatchSet::load(&engine_dir()).unwrap().pinned().unwrap();

    assert!(compiled(r"^FIREFOX_\d+_\d+(_\d+)?(esr)?_RELEASE$").is_match(&tag));
    assert!(compiled(r"^[0-9a-f]{40}$").is_match(&revision));
}

#[test]
fn the_pin_follows_the_rapid_release_line() {
    let (tag, _) = PatchSet::load(&engine_dir()).unwrap().pinned().unwrap();

    assert!(!tag.to_lowercase().contains("esr"));
}

#[test]
fn every_patch_is_format_patch_output_with_a_zero_commit() {
    let numbered = compiled(r"^\d{4}-");
    for patch in PatchSet::load(&engine_dir()).unwrap().patches {
        assert!(
            std::fs::read_to_string(&patch.path)
                .unwrap()
                .starts_with("From 0000000000000000000000000000000000000000 "),
            "{}",
            patch.name
        );
        assert!(numbered.is_match(&patch.name), "{}", patch.name);
    }
}

#[test]
fn the_series_manifest_is_a_format_one_document_of_the_pinned_series() {
    let engine = engine_dir().display().to_string();

    let result = run(&["firefox", "series-manifest", "--engine-dir", &engine]);

    assert_eq!(0, result.code, "{}", result.stderr);
    let document: Value = serde_json::from_str(&result.stdout).unwrap();
    let patch_set = PatchSet::load(&engine_dir()).unwrap();
    let (tag, revision) = patch_set.pinned().unwrap();
    assert_eq!(json!(1), document["format"]);
    assert_eq!(
        (json!(tag), json!(revision)),
        (document["tag"].clone(), document["revision"].clone())
    );
    assert_eq!(
        patch_set
            .patches
            .iter()
            .map(|patch| json!([patch.name, patch.sha256, patch.gates]))
            .collect::<Vec<_>>(),
        document["patches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|patch| json!([patch["name"], patch["sha256"], patch["gates"]]))
            .collect::<Vec<_>>()
    );
}

#[test]
fn the_series_lists_each_patch_path_in_order() {
    let source = {
        let mut source = Synthetic::new();
        source.add_patch(2, "b.cpp", 5, Some("MOZ_HEADLESS_TWO"));
        source.add_patch(1, "a.cpp", 5, Some("MOZ_HEADLESS_ONE"));
        source
    };
    let engine = source.engine_dir();

    let result = run(&["firefox", "series", "--engine-dir", &engine]);

    assert_eq!(0, result.code, "{}", result.stderr);
    let listed: Vec<String> = source
        .names
        .iter()
        .map(|name| source.patch(name).display().to_string())
        .collect();
    assert_eq!(listed, result.stdout.lines().collect::<Vec<_>>());
}

#[test]
fn a_usage_mistake_names_the_usage_in_one_line() {
    let result = run(&["firefox", "manifest", "--source", "x"]);

    assert_eq!(2, result.code);
    assert_eq!(
        "betake-engine firefox manifest: --tag is required; usage: betake-engine firefox manifest --source DIR --tag TAG --revision REVISION --app-dir DIR [--engine-dir DIR]\n",
        result.stderr
    );
}
