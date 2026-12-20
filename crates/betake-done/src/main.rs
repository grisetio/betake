use std::collections::BTreeMap;
use std::process::ExitCode;
use std::sync::OnceLock;

use betake_done::done::{
    StagedBinaries, binary_build, check_with_stage, read_worktree, run_quietly, stage_binaries,
    target_dir,
};

fn main() -> ExitCode {
    let root = match std::env::current_dir() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("ci/done cannot read its working directory: {error}");
            return ExitCode::FAILURE;
        }
    };
    let mut args = std::env::args_os().skip(1);
    if let Some(command) = args.next() {
        if command != "comments" || args.next().is_some() {
            eprintln!("usage: betake-done [comments]");
            return ExitCode::from(2);
        }
        match betake_done::comments::check(&root) {
            Ok(problems) if problems.is_empty() => return ExitCode::SUCCESS,
            Ok(problems) => eprintln!("{}", problems.join("\n")),
            Err(error) => eprintln!("{error}"),
        }
        return ExitCode::FAILURE;
    }
    let mut environment: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    if let Ok(exe) = std::env::current_exe()
        && let Some(path) = exe.to_str()
    {
        environment.insert("BETAKE_DONE_BIN".to_owned(), path.to_owned());
    }
    let (build, built) = binary_build(&environment, &root);
    let stage_parent = target_dir(&environment, &root);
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
        let (guard, paths) = stage_binaries(&built, &stage_parent)?;
        let _ = staged.set((guard, paths));
        Ok(())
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
