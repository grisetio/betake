use std::collections::BTreeMap;
use std::process::ExitCode;
use std::sync::OnceLock;

use betake_done::done::{
    StagedBinaries, binary_build, check_with_stage, read_worktree, run_quietly, stage_binaries,
};

fn main() -> ExitCode {
    let root = match std::env::current_dir() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("ci/done cannot read its working directory: {error}");
            return ExitCode::FAILURE;
        }
    };
    let environment: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let (build, built) = binary_build(&environment, &root);
    let worktree = match read_worktree(&root) {
        Ok(worktree) => worktree,
        Err(error) => {
            eprintln!("ci/done cannot read the worktree: {error}");
            return ExitCode::FAILURE;
        }
    };
    let staged: OnceLock<(Option<StagedBinaries>, BTreeMap<String, String>)> = OnceLock::new();
    let runner = |command: &[String]| {
        if let Some((_, binaries)) = staged.get() {
            let mut with_binaries = environment.clone();
            with_binaries.extend(
                binaries
                    .iter()
                    .map(|(variable, path)| (variable.clone(), path.clone())),
            );
            run_quietly(&root, &with_binaries, command)
        } else {
            run_quietly(&root, &environment, command)
        }
    };
    let after_build = || {
        let (guard, paths) = stage_binaries(&built)
            .map_err(|error| format!("ci/done could not stage built binaries: {error}"))?;
        staged
            .set((guard, paths))
            .map_err(|_| "ci/done staged binaries twice".to_owned())
    };
    let (status, lines) = check_with_stage(&worktree, &runner, None, build.as_deref(), after_build);
    if status == 0 {
        println!("{}", lines.join("\n"));
        ExitCode::SUCCESS
    } else {
        eprintln!("{}", lines.join("\n"));
        ExitCode::FAILURE
    }
}
