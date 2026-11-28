use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::text::compiled;

use crate::repository;
use crate::scratch::Scratch;

const FAKE_CURL: &str = "#!/bin/sh
while [ $# -gt 0 ]; do
  if [ \"$1\" = -o ]; then
    printf 'not the pinned build' > \"$2\"
  fi
  shift
done
";

fn engine_dir() -> PathBuf {
    repository::for_tests().join("engine").join("firefox")
}

fn fake_tool(directory: &Path, name: &str, script: &str) {
    let tool = directory.join(name);
    std::fs::write(&tool, script).unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn run_build(work: &Path, steps: &[&str], tools: Option<&Path>) -> Output {
    let mut command = Command::new("sh");
    command
        .arg(engine_dir().join("build.sh"))
        .args(steps)
        .env("FIREFOX_WORK", work);
    if let Some(tools) = tools {
        let path = std::env::var("PATH").unwrap_or_default();
        command.env("PATH", format!("{}:{path}", tools.display()));
    }
    command.output().unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_work_directory_in_the_tracked_tree_is_refused() {
    let result = run_build(&engine_dir(), &[], None);

    assert_eq!(Some(2), result.status.code());
    assert!(stderr(&result).contains("inside the tracked tree"));
}

#[test]
fn a_work_directory_outside_the_tree_is_accepted() {
    let scratch = Scratch::new("betake-engine-test-").unwrap();

    let result = run_build(scratch.path(), &[], None);

    assert_eq!(Some(0), result.status.code(), "{}", stderr(&result));
}

#[test]
fn every_mach_step_after_configure_shares_one_build_id() {
    let scratch = Scratch::new("betake-engine-test-").unwrap();
    let work = scratch.path();
    let seen = work.join("seen");
    let mach = work.join("src").join("mach");
    std::fs::create_dir_all(mach.parent().unwrap()).unwrap();
    fake_tool(
        mach.parent().unwrap(),
        "mach",
        &format!(
            "#!/bin/sh\necho \"$2 $MOZ_BUILD_DATE\" >> {}\n",
            seen.display()
        ),
    );
    std::fs::write(work.join("build-date"), "20000101000000\n").unwrap();

    let first = run_build(work, &["configure", "build", "package"], None);
    let later = run_build(work, &["package"], None);

    assert_eq!(
        (Some(0), Some(0)),
        (first.status.code(), later.status.code()),
        "{}{}",
        stderr(&first),
        stderr(&later)
    );
    let text = std::fs::read_to_string(&seen).unwrap();
    let steps: Vec<(&str, &str)> = text
        .lines()
        .map(|line| line.split_once(' ').unwrap())
        .collect();
    assert_eq!(
        vec!["configure", "build", "package", "package"],
        steps.iter().map(|(step, _)| *step).collect::<Vec<_>>()
    );
    let mut build_ids: Vec<&str> = steps.iter().map(|(_, build_id)| *build_id).collect();
    build_ids.dedup();
    assert_eq!(1, build_ids.len(), "{steps:?}");
    assert!(compiled(r"^\d{14}$").is_match(build_ids[0]));
    assert!(!text.contains("20000101000000"));
}

fn assert_task_and_sha256(name: &str) {
    let text = std::fs::read_to_string(engine_dir().join(name)).unwrap();
    let [task, sha256] = text.split_whitespace().collect::<Vec<_>>()[..] else {
        panic!("{name} holds more than a task and a SHA-256");
    };
    assert!(compiled(r"^[A-Za-z0-9_-]{22}$").is_match(task), "{name}");
    assert!(compiled(r"^[0-9a-f]{64}$").is_match(sha256), "{name}");
}

#[test]
fn the_comparison_build_pin_names_a_task_and_a_sha256() {
    assert_task_and_sha256("MOZILLA_BUILD");
}

#[test]
fn each_profile_pin_names_a_task_and_a_sha256() {
    for name in ["PGO_PROFILE", "LINUX_PGO_PROFILE"] {
        assert_task_and_sha256(name);
    }
}

#[test]
fn a_comparison_build_with_another_hash_is_refused() {
    let scratch = Scratch::new("betake-engine-test-").unwrap();
    let root = scratch.path();
    let (tools, work) = (root.join("tools"), root.join("work"));
    std::fs::create_dir_all(&tools).unwrap();
    let unpacked = root.join("unpacked");
    fake_tool(&tools, "curl", FAKE_CURL);
    fake_tool(
        &tools,
        "7zz",
        &format!("#!/bin/sh\ntouch {}\n", unpacked.display()),
    );

    let result = run_build(&work, &["mozilla"], Some(&tools));

    assert_eq!(Some(1), result.status.code(), "{}", stderr(&result));
    assert!(stderr(&result).contains("does not match MOZILLA_BUILD"));
    assert!(!unpacked.exists());
    assert!(!work.join("mozilla-add-on-devel").exists());
    assert!(!work.join("dl").join("mozilla").exists());
}

#[test]
fn no_build_configuration_supplies_a_safe_browsing_key() {
    for name in ["mozconfig", "mozconfig.shippable", "build.sh"] {
        let text = std::fs::read_to_string(engine_dir().join(name)).unwrap();
        assert!(!text.to_lowercase().contains("safebrowsing"), "{name}");
    }
}

#[test]
fn the_build_writes_the_manifest_after_packaging() {
    let script = std::fs::read_to_string(engine_dir().join("build.sh")).unwrap();

    assert!(compiled(r"(?m)^manifest\(\) \{").is_match(&script));
    assert!(script.contains("--app-dir \"$FIREFOX_OBJDIR/dist/firefox\""));
}

#[test]
fn the_build_and_the_check_run_betake_engine() {
    let script = std::fs::read_to_string(engine_dir().join("build.sh")).unwrap();
    let check = std::fs::read_to_string(engine_dir().join("check-patches")).unwrap();

    assert!(script.contains("engine firefox series --engine-dir \"$here\""));
    assert!(script.contains("engine firefox manifest --engine-dir \"$here\""));
    assert!(check.contains("firefox check --engine-dir \"$here\""));
    assert!(!format!("{script}{check}").contains("python"));
}
