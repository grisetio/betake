#[cfg(test)]
mod ci_tier1 {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const TAGS: &str = "-tags=ts_omit_peerapiserver,ts_omit_portmapper";
    const WORKSPACE_BINARY: &str = "betake-fixture";
    const BUILD_ONLY_BINARY: &str = "betake-done";
    const GOT: &str = "sha256-mibghizKFySgfxI3qp7+PFHpFmzsBmeix5b7tpsV0RY=";
    const BINARY_VARIABLES: &[&str] = &[
        "BETAKE_BIN",
        "BETAKE_BROKER_BIN",
        "BETAKE_FIREFOX_ADAPTER_BIN",
        "BETAKE_BOUNDARY_BIN",
        "BETAKE_DONE_BIN",
        "BETAKE_FAKE_ADAPTER_BIN",
    ];

    static SCRATCHES: AtomicUsize = AtomicUsize::new(0);

    fn repository_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap()
    }

    fn tier1() -> PathBuf {
        repository_root().join("ci/tier1")
    }

    fn skill_text() -> Vec<u8> {
        fs::read(repository_root().join("boundary/cli/skill.md")).unwrap()
    }

    fn license_files() -> Vec<PathBuf> {
        let root = repository_root();
        let mut texts: Vec<PathBuf> = fs::read_dir(root.join("licenses"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        texts.sort();
        let mut files = vec![root.join("LICENSE")];
        files.extend(texts);
        files
    }

    fn mismatch_log() -> String {
        format!(
            "error: hash mismatch in fixed-output derivation '/nix/store/q-betake-tailnet-0.1.0-go-modules-r4.drv':\n         specified: sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n            got:    {GOT}\nerror: Cannot build '/nix/store/p-betake-tailnet-0.1.0.drv'.\n"
        )
    }

    fn metadata(binaries: &[&str]) -> String {
        let targets: Vec<String> = binaries
            .iter()
            .map(|name| format!(r#"{{"name": "{name}", "kind": ["bin"]}}"#))
            .collect();
        format!(
            r#"{{"packages": [{{"targets": [{}, {{"name": "betake_lib", "kind": ["lib"]}}]}}]}}"#,
            targets.join(", ")
        )
    }

    fn write_program(path: &Path, script: &str) {
        fs::write(path, format!("#!/bin/sh\n{script}")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    struct Scratch {
        root: PathBuf,
        programs: PathBuf,
        calls: PathBuf,
        boundary: PathBuf,
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            for entry in walk(&self.root) {
                let _ = fs::set_permissions(&entry, fs::Permissions::from_mode(0o700));
            }
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn walk(root: &Path) -> Vec<PathBuf> {
        let mut found = vec![root.to_path_buf()];
        let _ = fs::set_permissions(root, fs::Permissions::from_mode(0o700));
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    found.extend(walk(&path));
                }
            }
        }
        found
    }

    impl Scratch {
        fn new() -> Self {
            let number = SCRATCHES.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir()
                .join(format!("betake-ci-tier1-{}-{number}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            let root = root.canonicalize().unwrap();
            let programs = root.join("programs");
            fs::create_dir(&programs).unwrap();
            let calls = root.join("calls");
            let stand_in = root.join("stand-in");
            write_program(
                &stand_in,
                &format!(
                    "echo \"$(basename \"$0\") $* BETAKE_BIN=${{BETAKE_BIN-}} BETAKE_BROKER_BIN=${{BETAKE_BROKER_BIN-}} BETAKE_FAKE_ADAPTER_BIN=${{BETAKE_FAKE_ADAPTER_BIN-}}\" >> {calls}\nif [ \"$1\" = skill-hash ] && [ -n \"${{FAKE_SKILL_HASH_FAILS-}}\" ]; then\n  echo \"skill-hash: the hashes differ\" >&2\n  exit 1\nfi\n",
                    calls = calls.display()
                ),
            );
            write_program(
                &programs.join("cargo"),
                &format!(
                    "case \"$1\" in\nmetadata) cat {root}/metadata.json ;;\nbuild)\n  echo \"cargo $*\" >> {calls}\n  mkdir -p \"$CARGO_TARGET_DIR/debug\"\n  while [ \"$#\" -gt 0 ]; do\n    if [ \"$1\" = --bin ]; then\n      cp {stand_in} \"$CARGO_TARGET_DIR/debug/$2\"\n      shift\n    fi\n    shift\n  done\n  ;;\nesac\n",
                    root = root.display(),
                    calls = calls.display(),
                    stand_in = stand_in.display()
                ),
            );
            let tools = root.join("tools");
            fs::create_dir(&tools).unwrap();
            let boundary = tools.join("betake-boundary");
            fs::copy(&stand_in, &boundary).unwrap();
            fs::copy(&stand_in, tools.join("betake-fake-adapter")).unwrap();
            let scratch = Self {
                root,
                programs,
                calls,
                boundary,
            };
            scratch.metadata(&[WORKSPACE_BINARY]);
            scratch.built_with(TAGS);
            scratch
        }

        fn metadata(&self, binaries: &[&str]) {
            fs::write(self.root.join("metadata.json"), metadata(binaries)).unwrap();
        }

        fn metadata_text(&self, text: &str) {
            fs::write(self.root.join("metadata.json"), text).unwrap();
        }

        fn built_with(&self, tags: &str) {
            write_program(
                &self.programs.join("go"),
                &format!(
                    "printf '%s: go1.26.5\\n\\tbuild\\t-compiler=gc\\n\\tbuild\\t%s\\n' \"$3\" '{tags}'\n"
                ),
            );
        }

        fn tier1_command(&self, tier1: &Path, arguments: &[&str]) -> Command {
            let mut command = Command::new("bash");
            command
                .arg(tier1)
                .args(arguments)
                .current_dir(repository_root())
                .env(
                    "PATH",
                    format!(
                        "{}:{}",
                        self.programs.display(),
                        std::env::var("PATH").unwrap_or_default()
                    ),
                )
                .env("GOFLAGS", TAGS)
                .env("CARGO_TARGET_DIR", self.root.join("target"))
                .env_remove("CDPATH")
                .env_remove("FAKE_SKILL_HASH_FAILS");
            for name in BINARY_VARIABLES {
                command.env_remove(name);
            }
            command
        }

        fn run(&self, command: &mut Command) -> (i32, String) {
            let completed = command.output().unwrap();
            (
                completed.status.code().unwrap_or(-1),
                String::from_utf8(completed.stderr).unwrap(),
            )
        }

        fn package(&self, arguments: &[&Path]) -> (i32, String) {
            self.package_with(&tier1(), arguments, &[])
        }

        fn package_with(
            &self,
            tier1: &Path,
            arguments: &[&Path],
            environ: &[(&str, &str)],
        ) -> (i32, String) {
            let mut all = vec!["package".to_owned()];
            all.extend(arguments.iter().map(|path| path.display().to_string()));
            let all: Vec<&str> = all.iter().map(String::as_str).collect();
            let mut command = self.tier1_command(tier1, &all);
            command
                .env("BETAKE_BOUNDARY_BIN", &self.boundary)
                .envs(environ.iter().copied());
            self.run(&mut command)
        }

        fn calls(&self) -> Vec<String> {
            fs::read_to_string(&self.calls)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }

        fn output(&self, name: &str, binaries: &[&str]) -> PathBuf {
            let out = self.root.join(name);
            fs::create_dir_all(out.join("bin")).unwrap();
            for program in binaries {
                write_program(&out.join("bin").join(program), "exit 0\n");
            }
            out
        }

        fn betake_output(&self, binaries: &[&str]) -> PathBuf {
            let out = self.output("betake", binaries);
            let shipped = out.join("share/licenses/betake");
            fs::create_dir_all(&shipped).unwrap();
            for license in license_files() {
                fs::copy(&license, shipped.join(license.file_name().unwrap())).unwrap();
            }
            out
        }

        fn package_output(&self) -> PathBuf {
            self.betake_output(&[WORKSPACE_BINARY])
        }

        fn helper_output(&self) -> PathBuf {
            self.output("tailnet", &["betake-tailnet"])
        }

        fn skill_output_at(&self, skill: &Path) -> PathBuf {
            fs::create_dir_all(skill).unwrap();
            fs::write(skill.join("SKILL.md"), skill_text()).unwrap();
            skill.to_path_buf()
        }

        fn skill_output(&self) -> PathBuf {
            self.skill_output_at(&self.root.join("skill"))
        }

        fn linked_outputs(&self) -> (PathBuf, PathBuf, PathBuf) {
            let out = self.package_output();
            fs::copy(self.root.join("stand-in"), out.join("bin/betake")).unwrap();
            let out_link = self.root.join("result");
            symlink(&out, &out_link).unwrap();
            let skill_link = self.root.join("result-skill");
            symlink(self.skill_output(), &skill_link).unwrap();
            (out_link, self.helper_output(), skill_link)
        }

        fn helper_build_fails_with(&self, log: &str) {
            let betake = self.betake_output(&[]);
            let log_path = self.root.join("log");
            fs::write(&log_path, log).unwrap();
            let outputs = format!(
                r#"[{{"outputs": {{"out": "{}", "skill": "{}"}}}}]"#,
                betake.display(),
                self.skill_output().display()
            );
            write_program(
                &self.programs.join("nix"),
                &format!(
                    "for last; do :; done\ncase \"$last\" in\n'.#default^out,skill') printf '%s\\n' '{outputs}' ;;\n*) cat {} >&2; exit 1 ;;\nesac\n",
                    log_path.display()
                ),
            );
        }
    }

    struct Removed(PathBuf);

    impl Drop for Removed {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn problems(stderr: &str) -> Vec<&str> {
        stderr
            .lines()
            .filter(|line| line.starts_with("package:"))
            .collect()
    }

    #[test]
    fn an_output_that_is_not_a_directory_is_refused() {
        let scratch = Scratch::new();
        let missing = scratch.root.join("missing");
        let regular = scratch.root.join("file");
        fs::write(&regular, b"").unwrap();
        for out in [&missing, &regular] {
            assert_eq!(
                (
                    2,
                    format!(
                        "package: {} is not a directory; pass the package output, or no argument to build it\n",
                        out.display()
                    )
                ),
                scratch.package(&[out])
            );
        }
    }

    #[test]
    fn a_package_output_without_the_helper_output_is_refused() {
        let scratch = Scratch::new();
        assert_eq!(
            (
                2,
                "package: pass the betake-tailnet output after the package output, then the package's skill output, or no argument to build them\n".to_owned()
            ),
            scratch.package(&[&scratch.betake_output(&[])])
        );
    }

    #[test]
    fn a_helper_output_that_is_not_a_directory_is_refused() {
        let scratch = Scratch::new();
        let missing = scratch.root.join("missing");
        assert_eq!(
            (
                2,
                format!(
                    "package: {} is not a directory; pass the betake-tailnet output after the package output, or no argument to build them\n",
                    missing.display()
                )
            ),
            scratch.package(&[&scratch.betake_output(&[]), &missing])
        );
    }

    #[test]
    fn package_and_helper_outputs_without_the_skill_output_are_refused() {
        let scratch = Scratch::new();
        assert_eq!(
            (
                2,
                "package: pass the package's skill output after the betake-tailnet output, or no argument to build them\n".to_owned()
            ),
            scratch.package(&[&scratch.betake_output(&[]), &scratch.output("tailnet", &[])])
        );
    }

    #[test]
    fn a_skill_output_that_is_not_a_directory_is_refused() {
        let scratch = Scratch::new();
        let regular = scratch.root.join("file");
        fs::write(&regular, b"").unwrap();
        assert_eq!(
            (
                2,
                format!(
                    "package: {} is not a directory; pass the package's skill output after the betake-tailnet output, or no argument to build them\n",
                    regular.display()
                )
            ),
            scratch.package(&[
                &scratch.betake_output(&[]),
                &scratch.output("tailnet", &[]),
                &regular
            ])
        );
    }

    #[test]
    fn a_helper_output_without_the_helper_names_it() {
        let scratch = Scratch::new();
        let tailnet = scratch.output("tailnet", &[]);
        assert_eq!(
            (
                1,
                format!(
                    "package: {}/bin lacks betake-tailnet; make nix/tailnet.nix build and install cmd/betake-tailnet\n",
                    tailnet.display()
                )
            ),
            scratch.package(&[&scratch.package_output(), &tailnet, &scratch.skill_output()])
        );
    }

    #[test]
    fn a_helper_built_with_other_tags_names_both() {
        let scratch = Scratch::new();
        scratch.built_with("-tags=ts_omit_portmapper");
        assert_eq!(
            (
                1,
                format!(
                    "package: betake-tailnet was built with -tags=ts_omit_portmapper and GOFLAGS sets {TAGS}; give nix/tailnet.nix the tags of nix/tailnet-tags.nix\n"
                )
            ),
            scratch.package(&[
                &scratch.package_output(),
                &scratch.helper_output(),
                &scratch.skill_output()
            ])
        );
    }

    #[test]
    fn a_helper_built_with_the_dev_shell_tags_passes() {
        let scratch = Scratch::new();
        assert_eq!(
            (0, String::new()),
            scratch.package(&[
                &scratch.package_output(),
                &scratch.helper_output(),
                &scratch.skill_output()
            ])
        );
    }

    #[test]
    fn a_workspace_binary_the_package_lacks_is_named() {
        let scratch = Scratch::new();
        scratch.metadata(&[WORKSPACE_BINARY, "betake-other"]);
        let out = scratch.package_output();
        assert_eq!(
            (
                1,
                format!(
                    "package: the workspace has the binary target betake-other and {}/bin lacks it; make nix/package.nix build and install it\n",
                    out.display()
                )
            ),
            scratch.package(&[&out, &scratch.helper_output(), &scratch.skill_output()])
        );
    }

    #[test]
    fn a_build_only_binary_in_the_package_is_named() {
        let scratch = Scratch::new();
        scratch.metadata(&[WORKSPACE_BINARY, BUILD_ONLY_BINARY]);
        let out = scratch.betake_output(&[WORKSPACE_BINARY, BUILD_ONLY_BINARY]);
        assert_eq!(
            (
                1,
                format!(
                    "package: {}/bin has {BUILD_ONLY_BINARY}, which nix/build-only-binaries lists as build-only; make nix/package.nix remove it\n",
                    out.display()
                )
            ),
            scratch.package(&[&out, &scratch.helper_output(), &scratch.skill_output()])
        );
    }

    #[test]
    fn a_build_only_binary_the_package_leaves_out_passes() {
        let scratch = Scratch::new();
        scratch.metadata(&[WORKSPACE_BINARY, BUILD_ONLY_BINARY]);
        assert_eq!(
            (0, String::new()),
            scratch.package(&[
                &scratch.package_output(),
                &scratch.helper_output(),
                &scratch.skill_output()
            ])
        );
    }

    #[test]
    fn a_license_text_the_package_lacks_or_changes_is_named() {
        let scratch = Scratch::new();
        let out = scratch.package_output();
        let shipped = out.join("share/licenses/betake");
        fs::remove_file(shipped.join("LICENSE")).unwrap();
        fs::write(shipped.join("readability-Apache-2.0.txt"), b"changed\n").unwrap();
        assert_eq!(
            (
                1,
                format!(
                    "package: {}/share/licenses/betake lacks or changes LICENSE licenses/readability-Apache-2.0.txt; make nix/package.nix install LICENSE and licenses/ there\n",
                    out.display()
                )
            ),
            scratch.package(&[&out, &scratch.helper_output(), &scratch.skill_output()])
        );
    }

    #[test]
    fn a_package_without_license_texts_names_each_one() {
        let scratch = Scratch::new();
        let out = scratch.output("betake", &[WORKSPACE_BINARY]);
        let named: Vec<String> = license_files()
            .iter()
            .map(|path| {
                path.strip_prefix(repository_root())
                    .unwrap()
                    .display()
                    .to_string()
            })
            .collect();
        assert_eq!(
            (
                1,
                format!(
                    "package: {}/share/licenses/betake lacks or changes {}; make nix/package.nix install LICENSE and licenses/ there\n",
                    out.display(),
                    named.join(" ")
                )
            ),
            scratch.package(&[&out, &scratch.helper_output(), &scratch.skill_output()])
        );
    }

    #[test]
    fn a_stale_vendor_hash_names_the_value_to_set() {
        let scratch = Scratch::new();
        scratch.helper_build_fails_with(&mismatch_log());
        assert_eq!(
            (
                1,
                format!(
                    "package: the Go modules of tailnet/go.mod and tailnet/go.sum hash to {GOT}; set vendorHash in nix/tailnet.nix to {GOT}\n"
                )
            ),
            scratch.package(&[])
        );
    }

    #[test]
    fn another_helper_build_failure_shows_the_build_log() {
        let scratch = Scratch::new();
        scratch.helper_build_fails_with("error: builder failed\n");
        assert_eq!(
            (1, "error: builder failed\n".to_owned()),
            scratch.package(&[])
        );
    }

    #[test]
    fn without_arguments_the_package_checks_the_outputs_nix_builds() {
        let scratch = Scratch::new();
        let (out, tailnet, skill) = scratch.linked_outputs();
        let outputs = format!(
            r#"[{{"drvPath": "/nix/store/d.drv", "outputs": {{"out": "{}", "skill": "{}"}}}}]"#,
            out.display(),
            skill.display()
        );
        write_program(
            &scratch.programs.join("nix"),
            &format!(
                "echo \"nix $*\" >> {calls}\nfor last; do :; done\ncase \"$last\" in\n'.#default^out,skill') printf '%s\\n' '{outputs}' ;;\n.#betake-tailnet) printf '%s\\n' {tailnet} ;;\nesac\n",
                calls = scratch.calls.display(),
                tailnet = tailnet.display()
            ),
        );
        let (status, stderr) = scratch.package(&[]);
        assert_eq!(
            (0, Vec::<&str>::new()),
            (status, problems(&stderr)),
            "{stderr}"
        );
        let calls = scratch.calls();
        assert!(
            calls.iter().any(|call| call.starts_with(&format!(
                "betake-boundary skill-hash {}/bin/betake {}/SKILL.md",
                out.display(),
                skill.display()
            ))),
            "{calls:?}"
        );
    }

    #[test]
    fn a_linked_skill_output_that_holds_only_skill_md_passes() {
        let scratch = Scratch::new();
        let (out, tailnet, skill) = scratch.linked_outputs();
        let (status, stderr) = scratch.package(&[&out, &tailnet, &skill]);
        assert_eq!(
            (0, Vec::<&str>::new()),
            (status, problems(&stderr)),
            "{stderr}"
        );
    }

    #[test]
    fn the_package_runs_the_boundaries_on_its_own_binaries() {
        let scratch = Scratch::new();
        let (out, tailnet, skill) = scratch.linked_outputs();
        fs::copy(scratch.root.join("stand-in"), out.join("bin/betake-broker")).unwrap();
        let (status, stderr) = scratch.package(&[&out, &tailnet, &skill]);
        assert_eq!(0, status, "{stderr}");
        let fake_adapter = scratch.boundary.with_file_name("betake-fake-adapter");
        assert_eq!(
            vec![
                format!(
                    "betake-boundary skill-hash {out}/bin/betake {skill}/SKILL.md BETAKE_BIN= BETAKE_BROKER_BIN= BETAKE_FAKE_ADAPTER_BIN=",
                    out = out.display(),
                    skill = skill.display()
                ),
                format!(
                    "betake-boundary cli BETAKE_BIN={}/bin/betake BETAKE_BROKER_BIN= BETAKE_FAKE_ADAPTER_BIN=",
                    out.display()
                ),
                format!(
                    "betake-boundary broker BETAKE_BIN= BETAKE_BROKER_BIN={}/bin/betake-broker BETAKE_FAKE_ADAPTER_BIN={}",
                    out.display(),
                    fake_adapter.display()
                ),
            ],
            scratch.calls()
        );
    }

    #[test]
    fn a_skill_hash_the_binary_does_not_send_fails_the_package() {
        let scratch = Scratch::new();
        let (out, tailnet, skill) = scratch.linked_outputs();
        let (status, stderr) = scratch.package_with(
            &tier1(),
            &[&out, &tailnet, &skill],
            &[("FAKE_SKILL_HASH_FAILS", "1")],
        );
        assert_eq!(
            (1, "skill-hash: the hashes differ\n".to_owned()),
            (status, stderr)
        );
    }

    #[test]
    fn a_skill_output_named_with_a_trailing_slash_passes() {
        let scratch = Scratch::new();
        let (out, tailnet, skill) = scratch.linked_outputs();
        let slashed = PathBuf::from(format!("{}/", skill.display()));
        let (status, stderr) = scratch.package(&[&out, &tailnet, &slashed]);
        assert_eq!(
            (0, Vec::<&str>::new()),
            (status, problems(&stderr)),
            "{stderr}"
        );
    }

    #[test]
    fn the_boundary_step_runs_where_the_shebang_interpreter_is_missing() {
        let scratch = Scratch::new();
        let copy = scratch.root.join("tier1");
        let text = fs::read_to_string(tier1()).unwrap();
        let (_, script) = text.split_once('\n').unwrap();
        fs::write(
            &copy,
            format!(
                "#!{} bash\n{script}",
                scratch.root.join("missing/env").display()
            ),
        )
        .unwrap();
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o755)).unwrap();
        let (out, tailnet, skill) = scratch.linked_outputs();
        let (status, stderr) = scratch.package_with(&copy, &[&out, &tailnet, &skill], &[]);
        assert_eq!(0, status, "{stderr}");
        assert!(
            scratch
                .calls()
                .iter()
                .any(|call| call.starts_with("betake-boundary cli ")),
            "{:?}",
            scratch.calls()
        );
    }

    #[test]
    fn a_skill_output_path_with_glob_characters_is_accepted() {
        let scratch = Scratch::new();
        let (out, tailnet, _) = scratch.linked_outputs();
        let skill = scratch.skill_output_at(&scratch.root.join("skill[1]"));
        let (status, stderr) = scratch.package(&[&out, &tailnet, &skill]);
        assert_eq!(
            (0, Vec::<&str>::new()),
            (status, problems(&stderr)),
            "{stderr}"
        );
    }

    #[test]
    fn an_unreadable_skill_directory_fails_the_package_check() {
        let scratch = Scratch::new();
        let (out, tailnet, _) = scratch.linked_outputs();
        let skill = scratch.skill_output_at(&scratch.root.join("unreadable-skill"));
        fs::set_permissions(&skill, fs::Permissions::from_mode(0o111)).unwrap();
        let (status, stderr) = scratch.package(&[&out, &tailnet, &skill]);
        fs::set_permissions(&skill, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(1, status, "{stderr}");
        assert!(
            stderr.contains(&format!("package: could not list {}", skill.display())),
            "{stderr}"
        );
    }

    #[test]
    fn a_relative_skill_output_ignores_cdpath() {
        let scratch = Scratch::new();
        let (out, tailnet, _) = scratch.linked_outputs();
        let relative = PathBuf::from(".work").join(format!(
            "test-cdpath-skill-{}-{}",
            std::process::id(),
            SCRATCHES.fetch_add(1, Ordering::Relaxed)
        ));
        let decoy_root = scratch.root.join("decoy");
        let decoy_skill = scratch.skill_output_at(&decoy_root.join(&relative));
        fs::write(decoy_skill.join("extra.txt"), b"").unwrap();
        let real_skill = Removed(scratch.skill_output_at(&repository_root().join(&relative)));
        let decoy = decoy_root.display().to_string();
        let result = scratch.package_with(
            &tier1(),
            &[&out, &tailnet, &relative],
            &[("CDPATH", &decoy)],
        );
        drop(real_skill);
        let (status, stderr) = result;
        assert_eq!(
            (0, Vec::<&str>::new()),
            (status, problems(&stderr)),
            "{stderr}"
        );
    }

    #[test]
    fn a_linked_skill_output_names_each_file_beside_skill_md() {
        let scratch = Scratch::new();
        let out = scratch.betake_output(&[]);
        let skill = scratch.root.join("result-skill");
        symlink(scratch.skill_output(), &skill).unwrap();
        fs::create_dir(skill.join("notes")).unwrap();
        fs::write(skill.join("notes/draft"), b"").unwrap();
        assert_eq!(
            (
                1,
                format!(
                    "package: the workspace has the binary target {WORKSPACE_BINARY} and {out}/bin lacks it; make nix/package.nix build and install it\npackage: the skill output must hold only SKILL.md, and it also holds:\n{skill}/notes\n{skill}/notes/draft\n",
                    out = out.display(),
                    skill = skill.display()
                )
            ),
            scratch.package(&[&out, &scratch.helper_output(), &skill])
        );
    }

    #[test]
    fn a_skill_output_without_skill_md_names_the_file() {
        let scratch = Scratch::new();
        let skill = scratch.root.join("empty-skill");
        fs::create_dir(&skill).unwrap();
        assert_eq!(
            (
                1,
                format!(
                    "package: {} lacks the file SKILL.md; make nix/package.nix write it with betake-skill\n",
                    skill.display()
                )
            ),
            scratch.package(&[&scratch.package_output(), &scratch.helper_output(), &skill])
        );
    }

    #[test]
    fn a_skill_that_differs_from_the_recorded_one_shows_the_difference() {
        let scratch = Scratch::new();
        let skill = scratch.skill_output();
        let mut changed = skill_text();
        changed.extend_from_slice(b"an added line\n");
        fs::write(skill.join("SKILL.md"), changed).unwrap();
        let (status, stderr) =
            scratch.package(&[&scratch.package_output(), &scratch.helper_output(), &skill]);
        assert_eq!(1, status, "{stderr}");
        let mut lines = stderr.lines();
        assert_eq!(
            Some(
                format!(
                    "package: {}/SKILL.md differs from boundary/cli/skill.md; make nix/package.nix write it with betake-skill and no lab engine installed:",
                    skill.display()
                )
                .as_str()
            ),
            lines.next()
        );
        assert!(lines.any(|line| line == "> an added line"), "{stderr}");
    }

    #[test]
    fn the_boundary_step_builds_its_unset_binaries_in_one_cargo_build() {
        let scratch = Scratch::new();
        let mut command = scratch.tier1_command(&tier1(), &["boundary", "--case", "x"]);
        let (status, stderr) = scratch.run(&mut command);
        assert_eq!(0, status, "{stderr}");
        let debug = scratch.root.join("target/debug");
        assert_eq!(
            vec![
                "cargo build --quiet --locked --bin betake --bin betake-boundary".to_owned(),
                format!(
                    "betake-boundary cli --case x BETAKE_BIN={}/betake BETAKE_BROKER_BIN= BETAKE_FAKE_ADAPTER_BIN=",
                    debug.display()
                ),
            ],
            scratch.calls()
        );
    }

    #[test]
    fn the_broker_boundary_step_builds_its_unset_binaries_in_one_cargo_build() {
        let scratch = Scratch::new();
        let mut command = scratch.tier1_command(&tier1(), &["broker-boundary"]);
        command.env("BETAKE_BROKER_BIN", "/bin/broker");
        let (status, stderr) = scratch.run(&mut command);
        assert_eq!(0, status, "{stderr}");
        let debug = scratch.root.join("target/debug");
        assert_eq!(
            vec![
                "cargo build --quiet --locked --bin betake-fake-adapter --bin betake-boundary"
                    .to_owned(),
                format!(
                    "betake-boundary broker BETAKE_BIN= BETAKE_BROKER_BIN=/bin/broker BETAKE_FAKE_ADAPTER_BIN={}/betake-fake-adapter",
                    debug.display()
                ),
            ],
            scratch.calls()
        );
    }

    #[test]
    fn the_broker_boundary_step_takes_the_fake_adapter_beside_a_named_boundary() {
        let scratch = Scratch::new();
        let mut command = scratch.tier1_command(&tier1(), &["broker-boundary"]);
        command
            .env("BETAKE_BROKER_BIN", "/bin/broker")
            .env("BETAKE_BOUNDARY_BIN", &scratch.boundary);
        let (status, stderr) = scratch.run(&mut command);
        assert_eq!(0, status, "{stderr}");
        assert_eq!(
            vec![format!(
                "betake-boundary broker BETAKE_BIN= BETAKE_BROKER_BIN=/bin/broker BETAKE_FAKE_ADAPTER_BIN={}",
                scratch
                    .boundary
                    .with_file_name("betake-fake-adapter")
                    .display()
            )],
            scratch.calls()
        );
    }

    #[test]
    fn comments_builds_only_when_the_running_gate_has_not_supplied_its_binary() {
        let scratch = Scratch::new();
        let mut command = scratch.tier1_command(&tier1(), &["comments"]);
        assert_eq!((0, String::new()), scratch.run(&mut command));
        command.env("BETAKE_DONE_BIN", scratch.root.join("stand-in"));
        assert_eq!((0, String::new()), scratch.run(&mut command));
        assert_eq!(
            [
                "cargo build --quiet --locked --bin betake-done",
                "betake-done comments BETAKE_BIN= BETAKE_BROKER_BIN= BETAKE_FAKE_ADAPTER_BIN=",
                "stand-in comments BETAKE_BIN= BETAKE_BROKER_BIN= BETAKE_FAKE_ADAPTER_BIN=",
            ],
            scratch.calls().as_slice(),
        );
    }

    #[test]
    fn scripts_checks_only_tracked_scripts_and_propagates_both_linters_failures() {
        let scratch = Scratch::new();
        write_program(
            &scratch.programs.join("shellcheck"),
            "printf '%s\\n' \"$@\" > \"$CALLS\"\nexit \"${SHELLCHECK_STATUS:-0}\"\n",
        );
        write_program(
            &scratch.programs.join("actionlint"),
            "printf '%s\\n' \"$@\" >> \"$CALLS\"\nexit 9\n",
        );
        let repo = scratch.root.join("repo");
        fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(&repo)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        let scripts = [
            (".envrc", "use devenv"),
            ("check with spaces", "#!/usr/bin/env bash"),
            ("release", "#!/bin/sh"),
            ("build", "#!/usr/bin/env sh"),
            ("test.sh", "#!/bin/bash"),
        ];
        for (path, header) in scripts {
            fs::write(repo.join(path), format!("{header}\ntrue\n")).unwrap();
        }
        fs::write(repo.join("data"), "value\n#!/bin/sh\necho $var\n").unwrap();
        git(&["add", "."]);
        fs::write(repo.join("ignored.sh"), "#!/bin/sh\necho $var\n").unwrap();
        let mut command = scratch.tier1_command(&tier1(), &["scripts"]);
        command.current_dir(&repo).env("CALLS", &scratch.calls);
        assert_eq!((0, String::new()), scratch.run(&mut command));
        let mut files = scratch.calls();
        files.sort();
        assert_eq!(
            [
                "--",
                ".envrc",
                "build",
                "check with spaces",
                "release",
                "test.sh"
            ],
            files.as_slice()
        );
        command.env("SHELLCHECK_STATUS", "7");
        assert_eq!((7, String::new()), scratch.run(&mut command));
        command.env_remove("SHELLCHECK_STATUS");
        let workflows = repo.join(".github/workflows");
        fs::create_dir_all(&workflows).unwrap();
        assert_eq!((0, String::new()), scratch.run(&mut command));
        fs::write(workflows.join("ci.yml"), "jobs: invalid\n").unwrap();
        assert_eq!((9, String::new()), scratch.run(&mut command));
        assert_eq!(
            Some(".github/workflows/ci.yml"),
            scratch.calls().last().map(String::as_str)
        );
    }

    fn suites(scratch: &Scratch, arguments: &[&str]) -> Command {
        let mut command = scratch.tier1_command(&tier1(), arguments);
        let runner = "printf '%s\\n' \"$(basename \"$0\") $*\"\nif [ \"$1\" = \"${FAIL_STEP:-}\" ]; then exit 17; fi\n";
        for program in ["go", "cargo", "suite"] {
            write_program(&scratch.programs.join(program), runner);
        }
        write_program(&scratch.programs.join("gofmt"), "exit 0\n");
        for binary in [
            "BETAKE_BIN",
            "BETAKE_BROKER_BIN",
            "BETAKE_FAKE_ADAPTER_BIN",
            "BETAKE_BOUNDARY_BIN",
        ] {
            command.env(binary, scratch.programs.join("suite"));
        }
        command
    }

    #[test]
    fn default_tests_are_terse_and_verbose_tests_show_each_suite_without_filtering() {
        let scratch = Scratch::new();
        let result = suites(&scratch, &["test"]).output().unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(
            result.stdout,
            b"go passed\nrust-test passed\nboundary passed\nbroker-boundary passed\n"
        );
        let result = suites(&scratch, &["test", "--verbose"]).output().unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(result.stdout, b"go -C tailnet vet -race ./...\ngo -C tailnet test -count=1 -race -v ./...\ncargo nextest run --locked --cargo-quiet --success-output immediate --failure-output immediate --status-level all\nsuite cli\nsuite broker\n");
        for args in [
            vec!["test", "--other"],
            vec!["test", "--verbose", "--other"],
        ] {
            assert_eq!(
                (2, "usage: just test [--verbose]\n".to_owned()),
                scratch.run(&mut suites(&scratch, &args))
            );
        }
    }

    #[test]
    fn test_failures_preserve_status_and_show_output_in_both_modes() {
        let scratch = Scratch::new();
        for args in [vec!["test"], vec!["test", "--verbose"]] {
            for step in ["-C", "nextest", "cli", "broker"] {
                let result = suites(&scratch, &args)
                    .env("FAIL_STEP", step)
                    .output()
                    .unwrap();
                assert_eq!(
                    result.status.code(),
                    Some(17),
                    "{args:?} {step}: {result:?}"
                );
                let output = String::from_utf8([result.stdout, result.stderr].concat()).unwrap();
                assert!(output.contains(step), "{output}");
                assert_eq!(
                    step == "broker",
                    output.contains("suite broker"),
                    "{output}"
                );
            }
        }
    }

    #[test]
    fn an_unknown_step_exits_two_and_names_it() {
        let scratch = Scratch::new();
        for step in ["lint", "typecheck", "unit"] {
            let mut command = scratch.tier1_command(&tier1(), &[step]);
            assert_eq!(
                (2, format!("ci/tier1: unknown step {step}\n")),
                scratch.run(&mut command)
            );
        }
        assert!(scratch.calls().is_empty());
    }
    #[test]
    fn nix_outputs_without_a_string_out_and_skill_fail_before_any_check() {
        for outputs in [
            "[]",
            r#"[{"outputs": {"out": "/nix/store/o"}}]"#,
            r#"[{"outputs": {"out": null, "skill": "/nix/store/s"}}]"#,
            r#"[{"outputs": {"out": "/nix/store/o", "skill": 7}}]"#,
        ] {
            let scratch = Scratch::new();
            write_program(
                &scratch.programs.join("nix"),
                &format!(
                    "echo \"nix $*\" >> {calls}\nprintf '%s\\n' '{outputs}'\n",
                    calls = scratch.calls.display()
                ),
            );
            let (status, stderr) = scratch.package(&[]);
            assert_ne!(0, status, "{outputs}: {stderr}");
            assert_eq!(Vec::<&str>::new(), problems(&stderr), "{outputs}");
            assert_eq!(1, scratch.calls().len(), "{outputs}: {:?}", scratch.calls());
        }
    }

    #[test]
    fn workspace_targets_without_a_kind_or_name_fail_the_package() {
        for (metadata, named) in [
            (
                r#"{"packages": [{"targets": [{"name": "betake-fixture"}]}]}"#,
                "missing kind",
            ),
            (
                r#"{"packages": [{"targets": [{"name": "betake-fixture", "kind": null}]}]}"#,
                "missing kind",
            ),
            (
                r#"{"packages": [{"targets": [{"kind": ["bin"]}]}]}"#,
                "missing name",
            ),
            (
                r#"{"packages": [{"targets": [{"name": null, "kind": ["bin"]}]}]}"#,
                "missing name",
            ),
        ] {
            let scratch = Scratch::new();
            scratch.metadata_text(metadata);
            let (status, stderr) = scratch.package(&[
                &scratch.package_output(),
                &scratch.helper_output(),
                &scratch.skill_output(),
            ]);
            assert_ne!(0, status, "{metadata}: {stderr}");
            assert!(stderr.contains(named), "{metadata}: {stderr}");
        }
    }

    #[test]
    fn a_workspace_without_packages_has_no_binary_to_check() {
        let scratch = Scratch::new();
        scratch.metadata_text(r#"{"packages": []}"#);
        assert_eq!(
            (0, String::new()),
            scratch.package(&[
                &scratch.betake_output(&[]),
                &scratch.helper_output(),
                &scratch.skill_output()
            ])
        );
    }
}
