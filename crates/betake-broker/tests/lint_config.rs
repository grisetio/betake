use std::fs;
use std::path::Path;

#[test]
fn the_broker_lint_config_keeps_every_workspace_rule() {
    let broker_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = fs::read_to_string(broker_dir.join("../../clippy.toml")).expect("workspace");
    let broker = fs::read_to_string(broker_dir.join("clippy.toml")).expect("broker");
    let missing: Vec<&str> = workspace
        .lines()
        .filter(|rule| !broker.lines().any(|kept| kept == *rule))
        .collect();
    assert_eq!(Vec::<&str>::new(), missing);
}
