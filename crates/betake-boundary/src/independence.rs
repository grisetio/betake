#[cfg(test)]
mod tests {
    const PRODUCT_CRATES: [&str; 5] = [
        "betake-protocol",
        "betake-adapter-protocol",
        "betake-broker",
        "betake-cli",
        "betake-client",
    ];

    fn dependency_names(manifest: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut in_dependencies = false;
        for line in manifest.lines().map(str::trim) {
            if line.starts_with('[') {
                in_dependencies = line.trim_matches(['[', ']']).ends_with("dependencies");
                continue;
            }
            if in_dependencies && let Some((name, _)) = line.split_once('=') {
                names.push(name.trim().trim_matches('"').to_owned());
            }
        }
        names
    }

    #[test]
    fn the_runner_depends_on_no_betake_crate() {
        let manifest = include_str!("../Cargo.toml");
        let names = dependency_names(manifest);
        assert!(names.contains(&"rustix".to_owned()), "{names:?}");
        let betake: Vec<&String> = names
            .iter()
            .filter(|name| name.starts_with("betake"))
            .collect();
        assert!(
            betake.is_empty(),
            "betake-boundary must judge betake from outside, and depends on {betake:?}"
        );
        for product in PRODUCT_CRATES {
            assert!(!manifest.contains(product), "Cargo.toml names {product}");
        }
    }

    #[test]
    fn a_dependency_on_a_product_crate_is_caught() {
        let names = dependency_names(
            "[dependencies]\nthiserror.workspace = true\n\n[dev-dependencies]\nbetake-protocol = { path = \"../betake-protocol\" }\n",
        );
        assert!(names.iter().any(|name| name.starts_with("betake")));
    }
}
