use std::path::Path;
use std::process::Command;

#[test]
fn the_live_worktree_passes_the_comments_command() {
    let output = Command::new(env!("CARGO_BIN_EXE_betake-done"))
        .arg("comments")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}

#[test]
fn invalid_subcommands_never_start_the_full_gate() {
    for args in [vec!["other"], vec!["comments", "extra"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_betake-done"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(output.stderr, b"usage: betake-done [comments]\n");
    }
}
