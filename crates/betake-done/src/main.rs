use std::collections::BTreeMap;
use std::process::ExitCode;

use betake_done::done::{binary_build, check, read_worktree, run_quietly};

fn main() -> ExitCode {
    let root = match std::env::current_dir() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("ci/done cannot read its working directory: {error}");
            return ExitCode::FAILURE;
        }
    };
    let mut environment: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let (build, built) = binary_build(&environment, &root);
    environment.extend(built);
    let worktree = match read_worktree(&root) {
        Ok(worktree) => worktree,
        Err(error) => {
            eprintln!("ci/done cannot read the worktree: {error}");
            return ExitCode::FAILURE;
        }
    };
    let runner = |command: &[String]| run_quietly(&root, &environment, command);
    let (status, lines) = check(&worktree, &runner, None, build.as_deref());
    if status == 0 {
        println!("{}", lines.join("\n"));
        ExitCode::SUCCESS
    } else {
        eprintln!("{}", lines.join("\n"));
        ExitCode::FAILURE
    }
}
