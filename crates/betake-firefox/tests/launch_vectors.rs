#[cfg(test)]
mod vectors {
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::io;
    use std::path::{Path, PathBuf};

    use betake_firefox::addon_files::{read_addons, read_manifest};
    use betake_firefox::app_files::find_app;
    use betake_firefox::clock::Clock;
    use betake_firefox::launch::{
        Area, BROWSER_MODE, Browser, Build, Graphics, LaunchConfig, LaunchConfiguration,
        LaunchError, LaunchFailureCause, MACHINE_IDENTITY_VERSION, MachineIdentity,
        PATCH_GATE_PREFIX, PHISHING_FILTER_LIST, PatchGates, PatchedBuild, Platform,
        PolicyArgument, PrefValue, Prefs, Refusal, Release, Size, UBLOCK_ID, addon_id,
        browser_home_beside, check_startup_report, classify_launch_failure, enabled_addons,
        launch_configuration, plan_launch, policies_document, pref_line, read_release,
        reported_graphics, selected_filter_lists, shipped_filter_lists, ublock_assets,
        ublock_policy_arguments,
    };
    use betake_protocol::{JsonString, Object, decode_payload, encode_frame};
    use rustix::io::Errno;
    use serde_json::Value;

    const ROOT_TOKEN: &str = "$ROOT";
    const FRAME_PREFIX_BYTES: usize = 4;

    struct At(u64);

    impl Clock for At {
        fn unix_millis(&self) -> u64 {
            self.0
        }
    }

    fn repository() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn vectors(name: &str) -> Value {
        let path = repository().join("fixtures/firefox/launch").join(name);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn ordered(text: &str) -> betake_protocol::Value {
        let wrapped = decode_payload(format!("{{\"value\":{text}}}").as_bytes()).unwrap();
        wrapped.get("value").unwrap().clone()
    }

    fn encoded(value: &betake_protocol::Value) -> String {
        let mut wrapped = Object::new();
        wrapped.insert("value", value.clone());
        let frame = encode_frame(&wrapped).unwrap();
        String::from_utf8(frame[FRAME_PREFIX_BYTES..].to_vec()).unwrap()
    }

    fn plain(value: &betake_protocol::Value) -> Value {
        let wrapped: Value = serde_json::from_str(&encoded(value)).unwrap();
        wrapped["value"].clone()
    }

    fn member<'a>(value: &'a betake_protocol::Value, key: &str) -> &'a betake_protocol::Value {
        let betake_protocol::Value::Object(object) = value else {
            panic!("{key} is read from {value:?}")
        };
        object.get(key).unwrap()
    }

    fn ordered_cases(name: &str) -> Vec<betake_protocol::Value> {
        let path = repository().join("fixtures/firefox/launch").join(name);
        let vectors = decode_payload(&std::fs::read(path).unwrap()).unwrap();
        let Some(betake_protocol::Value::Array(cases)) = vectors.get("cases") else {
            panic!("{name} records no cases")
        };
        cases.clone()
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(test: &str) -> Self {
            let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
                .join("launch-vectors")
                .join(test);
            if path.exists() {
                std::fs::remove_dir_all(&path).unwrap();
            }
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn case(&self, index: usize) -> PathBuf {
            let root = self.0.join(index.to_string());
            std::fs::create_dir(&root).unwrap();
            root
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn cases<'a>(vectors: &'a Value, section: &str) -> &'a [Value] {
        let cases = vectors[section].as_array().unwrap();
        assert!(!cases.is_empty(), "{section}");
        cases
    }

    fn text(value: &Value) -> &str {
        value.as_str().unwrap()
    }

    fn texts(value: &Value) -> Vec<String> {
        let items = value.as_array().unwrap();
        items.iter().map(|item| text(item).to_owned()).collect()
    }

    fn whole(value: &Value) -> u32 {
        u32::try_from(value.as_u64().unwrap()).unwrap()
    }

    fn rooted(recorded: &str, root: &Path) -> String {
        recorded.replace(ROOT_TOKEN, root.to_str().unwrap())
    }

    fn write_file(root: &Path, name: &str, content: &[u8]) {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn write_files(root: &Path, files: &Value) {
        for (name, content) in files.as_object().unwrap() {
            write_file(root, name, text(content).as_bytes());
        }
    }

    fn bytes(hex: &str) -> Vec<u8> {
        hex.as_bytes()
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    fn platform(name: &Value) -> Platform {
        match text(name) {
            "darwin" => Platform::MacOs,
            "linux" => Platform::Linux,
            other => panic!("unknown platform {other}"),
        }
    }

    fn release(recorded: &Value) -> Release {
        Release {
            version: text(&recorded["version"]).to_owned(),
            build_id: text(&recorded["build_id"]).to_owned(),
        }
    }

    fn identity(record: &Value) -> Option<MachineIdentity> {
        if record.is_null() {
            return None;
        }
        let identity = MachineIdentity {
            screen: Size {
                width: whole(&record["screen"]["width"]),
                height: whole(&record["screen"]["height"]),
            },
            available: Area {
                left: whole(&record["available"]["left"]),
                top: whole(&record["available"]["top"]),
                width: whole(&record["available"]["width"]),
                height: whole(&record["available"]["height"]),
            },
            pixel_ratio: whole(&record["pixel_ratio"]),
            colour_depth: whole(&record["colour_depth"]),
            hdr: record["hdr"].as_bool().unwrap(),
            refresh_rate: whole(&record["refresh_rate"]),
            graphics: record["graphics"].as_object().map(|graphics| {
                Graphics::new(text(&graphics["vendor"]), text(&graphics["renderer"])).unwrap()
            }),
            fonts: texts(&record["fonts"]),
            logical_cores: whole(&record["logical_cores"]),
            time_zone: text(&record["time_zone"]).to_owned(),
            languages: texts(&record["languages"]),
        };
        assert_eq!(*record, plain(&identity.record()));
        Some(identity)
    }

    fn gates(recorded: &Value) -> PatchGates {
        match recorded.as_object() {
            None => PatchGates::default(),
            Some(gates) => PatchGates::new(
                gates
                    .iter()
                    .map(|(name, value)| (name.clone(), text(value).to_owned())),
            )
            .unwrap(),
        }
    }

    fn build(name: &Value, patch_gates: &Value, machine: &Value) -> Build {
        resolved_build(name, patch_gates, machine, || Ok(PathBuf::new())).unwrap()
    }

    fn resolved_build(
        name: &Value,
        patch_gates: &Value,
        machine: &Value,
        app: impl FnOnce() -> Result<PathBuf, LaunchError>,
    ) -> Result<Build, LaunchError> {
        match text(name) {
            "signed" => {
                assert!(machine.is_null(), "a signed build presents no identity");
                Ok(Build::Signed)
            }
            "patched" => Ok(Build::Patched(Box::new(PatchedBuild {
                app: app()?,
                gates: gates(patch_gates),
                identity: identity(machine),
            }))),
            other => panic!("unknown build {other}"),
        }
    }

    fn prefs(recorded: &Value) -> Prefs {
        let mut prefs = Prefs::new();
        for pair in recorded.as_array().unwrap() {
            let value = match &pair[1] {
                Value::Bool(flag) => PrefValue::Bool(*flag),
                Value::Number(number) => PrefValue::Integer(number.as_i64().unwrap()),
                Value::String(text) => PrefValue::Text(text.clone()),
                other @ (Value::Null | Value::Array(_) | Value::Object(_)) => {
                    panic!("not a pref value: {other}")
                }
            };
            prefs.set(text(&pair[0]), value);
        }
        prefs
    }

    fn policy_arguments(recorded: &Value) -> Vec<PolicyArgument> {
        let pairs = recorded.as_array().unwrap();
        pairs
            .iter()
            .map(|pair| PolicyArgument::new(text(&pair[0]), text(&pair[1])))
            .collect()
    }

    fn assert_failure(error: &LaunchError, expected: &Value, root: &Path, name: &str) {
        assert_eq!(
            rooted(text(&expected["detail"]), root),
            error.to_string(),
            "{name}"
        );
        assert_eq!(
            text(&expected["cause"]),
            classify_launch_failure(error).as_str(),
            "{name}"
        );
    }

    fn assert_outcome<T>(
        outcome: Result<T, LaunchError>,
        expected: &Value,
        root: &Path,
        name: &str,
    ) -> Option<T> {
        match (outcome, expected.as_object()) {
            (Ok(value), None) => Some(value),
            (Err(error), Some(_)) => {
                assert_failure(&error, expected, root, name);
                None
            }
            (Ok(_), Some(_)) => panic!("{name}: Python refuses with {expected}"),
            (Err(error), None) => panic!("{name}: {error}"),
        }
    }

    #[test]
    fn the_patch_gates_are_pythons() {
        let vectors = vectors("plans.json");
        let defaults: BTreeMap<String, String> = PatchGates::default()
            .iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        let recorded: BTreeMap<String, String> = vectors["default_patch_gates"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, value)| (name.clone(), text(value).to_owned()))
            .collect();

        assert_eq!(recorded, defaults);
        assert_eq!(text(&vectors["patch_gate_prefix"]), PATCH_GATE_PREFIX);
        for gate in cases(&vectors, "patch_gate_names") {
            let name = text(&gate["name"]);
            let accepted = PatchGates::new([(name.to_owned(), "1".to_owned())]).is_ok();
            assert_eq!(gate["accepted"].as_bool().unwrap(), accepted, "{name}");
        }
    }

    #[test]
    fn every_plan_is_the_one_python_makes() {
        let vectors = vectors("plans.json");
        let clock = At(vectors["now_ms"].as_u64().unwrap());
        let scratch = Scratch::new("plans");
        let in_order = ordered_cases("plans.json");

        for (index, case) in cases(&vectors, "cases").iter().enumerate() {
            let name = text(&case["name"]);
            let root = scratch.case(index);
            write_files(&root, &case["files"]);
            let recorded = &case["config"];
            let platform = platform(&recorded["platform"]);
            let browser_dir = root.join(text(&recorded["browser_dir"]));
            let addon_paths: Vec<PathBuf> = texts(&recorded["addon_paths"])
                .iter()
                .map(|path| root.join(path))
                .collect();
            let inherited = case["environ"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, value)| (OsString::from(name), OsString::from(text(value))));

            let planned = resolved_build(
                &recorded["build"],
                &recorded["patch_gates"],
                &recorded["identity"],
                || find_app(&browser_dir, platform),
            )
            .and_then(|build| {
                let config = LaunchConfig {
                    platform,
                    build,
                    profile_dir: root.join(text(&recorded["profile_dir"])),
                    browser_home: root.join(text(&recorded["browser_home"])),
                    extra_prefs: prefs(&recorded["extra_prefs"]),
                    refuse_nonlocal_connections: recorded["refuse_nonlocal_connections"]
                        .as_bool()
                        .unwrap(),
                };
                let addons =
                    read_addons(&addon_paths, recorded["disable_addons"].as_bool().unwrap())?;
                plan_launch(
                    &config,
                    addons,
                    &root.join(text(&vectors["channel"])),
                    inherited,
                    &clock,
                )
            });

            let Some(launch) = assert_outcome(planned, &case["error"], &root, name) else {
                continue;
            };
            let expected = &case["launch"];
            let arguments: Vec<OsString> = texts(&expected["arguments"])
                .iter()
                .map(|argument| rooted(argument, &root).into())
                .collect();
            let environment: BTreeMap<OsString, OsString> = expected["environment"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, value)| (name.into(), rooted(text(value), &root).into()))
                .collect();
            let user_js: Vec<String> = launch
                .prefs
                .iter()
                .map(|(name, value)| pref_line(name, value))
                .collect();
            assert_eq!(arguments, launch.arguments, "{name}");
            assert_eq!(environment, launch.environment, "{name}");
            assert_eq!(texts(&expected["user_js"]), user_js, "{name}");
            assert_eq!(
                user_js
                    .iter()
                    .map(|line| format!("{line}\n"))
                    .collect::<String>(),
                launch.prefs.user_js(),
                "{name}"
            );
            assert_eq!(
                expected["web_serial"].as_bool().unwrap(),
                launch.web_serial,
                "{name}"
            );
            assert_eq!(
                encoded(member(member(&in_order[index], "launch"), "policies")),
                encoded(&betake_protocol::Value::Object(launch.policies)),
                "{name}"
            );
        }
    }

    #[test]
    fn the_home_beside_a_profile_is_where_python_puts_it() {
        let vectors = vectors("plans.json");
        let beside: Vec<&Value> = cases(&vectors, "cases")
            .iter()
            .map(|case| &case["config"])
            .filter(|config| !text(&config["browser_home"]).contains('/'))
            .collect();

        assert!(!beside.is_empty());
        for config in beside {
            assert_eq!(
                Some(PathBuf::from(text(&config["browser_home"]))),
                browser_home_beside(Path::new(text(&config["profile_dir"])))
            );
        }
    }

    #[test]
    fn each_platform_is_laid_out_as_python_lays_it_out() {
        let vectors = vectors("platforms.json");
        let app = Path::new("APP");

        for (name, layout) in vectors["layouts"].as_object().unwrap() {
            let platform = platform(&Value::String(name.clone()));
            let path = |key: &str| PathBuf::from(text(&layout[key]));
            assert_eq!(path("executable"), platform.executable(app), "{name}");
            assert_eq!(path("resources"), platform.resources(app), "{name}");
            assert_eq!(path("distribution"), platform.distribution(app), "{name}");
            assert_eq!(path("application_ini"), platform.application_ini(app));
            assert_eq!(path("patch_manifest"), platform.patch_manifest(app));
            assert_eq!(
                layout["user_defaults_in_arguments"].as_bool().unwrap(),
                platform.user_defaults_in_arguments(),
                "{name}"
            );
            assert_eq!(
                layout["copies_app"].as_bool().unwrap(),
                platform.copies_app(),
                "{name}"
            );
            assert_eq!(
                layout["frame_rate_pref"].as_str(),
                platform.frame_rate_pref(),
                "{name}"
            );
        }
        let host = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        assert_eq!(platform(&vectors["named"][host]), Platform::current());
    }

    #[test]
    fn the_app_found_in_a_browser_directory_is_the_one_python_finds() {
        let vectors = vectors("platforms.json");
        let scratch = Scratch::new("apps");

        for (index, case) in cases(&vectors, "apps").iter().enumerate() {
            let name = text(&case["name"]);
            let root = scratch.case(index);
            write_files(&root, &case["files"]);

            let found = find_app(
                &root.join(text(&case["browser_dir"])),
                platform(&case["platform"]),
            );

            if let Some(app) = assert_outcome(found, &case["error"], &root, name) {
                assert_eq!(PathBuf::from(rooted(text(&case["app"]), &root)), app);
            }
        }
    }

    #[test]
    fn a_release_is_read_as_python_reads_it() {
        let vectors = vectors("platforms.json");
        let scratch = Scratch::new("releases");

        for (index, case) in cases(&vectors, "releases").iter().enumerate() {
            let name = text(&case["name"]);
            let root = scratch.case(index);
            let app = root.join(text(&vectors["release_app"]));
            std::fs::create_dir(&app).unwrap();
            if let Some(hex) = case["ini_hex"].as_str() {
                std::fs::write(Platform::Linux.application_ini(&app), bytes(hex)).unwrap();
            }

            let read = read_release(&app, Platform::Linux);

            if let Some(read) = assert_outcome(read, &case["error"], &root, name) {
                assert_eq!(release(&case["release"]), read, "{name}");
            }
        }
    }

    #[test]
    fn a_startup_report_passes_or_fails_as_it_does_in_python() {
        let vectors = vectors("startup-reports.json");
        let release = release(&vectors["release"]);

        for case in cases(&vectors, "cases") {
            let name = text(&case["name"]);
            let report = ordered(text(&case["report_json"]));

            let checked = check_startup_report(
                &report,
                &build(&case["build"], &Value::Null, &Value::Null),
                &release,
                whole(&case["expected_pid"]),
                case["web_serial"].as_bool().unwrap(),
            );

            if let Some(patches) = assert_outcome(checked, &case["error"], Path::new(""), name) {
                let patches = patches.map_or(betake_protocol::Value::Null, |patches| {
                    betake_protocol::Value::Object(patches)
                });
                assert_eq!(case["patches"], plain(&patches), "{name}");
            }
        }
    }

    #[test]
    fn the_graphics_a_browser_reports_are_kept_as_python_keeps_them() {
        let vectors = vectors("graphics.json");

        for case in cases(&vectors, "cases") {
            let name = text(&case["name"]);

            let graphics = reported_graphics(&ordered(text(&case["report_json"])));

            let expected = case["graphics"]
                .as_object()
                .map(|graphics| (text(&graphics["vendor"]), text(&graphics["renderer"])));
            assert_eq!(
                expected,
                graphics
                    .as_ref()
                    .map(|graphics| (graphics.vendor(), graphics.renderer())),
                "{name}"
            );
        }
    }

    fn configured(case: &Value, build: &Build) -> LaunchConfiguration {
        let name = text(&case["name"]);
        let patches = ordered(text(&case["patches_json"]));
        let patches = match &patches {
            betake_protocol::Value::Object(patches) => Some(patches),
            betake_protocol::Value::Null => None,
            other @ (betake_protocol::Value::Bool(_)
            | betake_protocol::Value::Integer(_)
            | betake_protocol::Value::Float(_)
            | betake_protocol::Value::String(_)
            | betake_protocol::Value::Array(_)) => panic!("{name}: {other:?}"),
        };
        let browser = if case["running"].as_bool().unwrap() {
            Browser::Running { patches }
        } else {
            Browser::Stopped
        };
        let addon_ids = texts(&case["addon_ids"]);
        launch_configuration(
            build,
            &release(&case["release"]),
            addon_ids.iter().map(String::as_str),
            browser,
        )
    }

    #[test]
    fn a_launch_configuration_and_its_digest_are_pythons() {
        let vectors = vectors("launch-configurations.json");

        assert_eq!(
            vectors["identity_version"].as_i64(),
            Some(MACHINE_IDENTITY_VERSION)
        );
        for case in cases(&vectors, "cases") {
            let name = text(&case["name"]);

            let configuration = configured(
                case,
                &build(&case["build"], &Value::Null, &case["identity"]),
            );

            let expected = &case["configuration"];
            assert_eq!(BROWSER_MODE, configuration.browser_mode, "{name}");
            assert_eq!(
                text(&expected["browser_mode"]),
                configuration.browser_mode.as_str(),
                "{name}"
            );
            assert_eq!(
                text(&expected["browser_build"]),
                configuration.browser_build,
                "{name}"
            );
            assert_eq!(texts(&expected["addons"]), configuration.addons, "{name}");
            assert_eq!(
                text(&expected["identity_digest"]),
                configuration.identity_digest,
                "{name}"
            );
        }
    }

    #[test]
    fn fonts_given_in_any_order_give_the_digest_python_gives() {
        let vectors = vectors("launch-configurations.json");
        let mut reordered = 0;

        for case in cases(&vectors, "cases") {
            let name = text(&case["name"]);
            let Build::Patched(mut patched) =
                build(&case["build"], &Value::Null, &case["identity"])
            else {
                continue;
            };
            let Some(identity) = patched
                .identity
                .as_mut()
                .filter(|identity| identity.fonts.len() > 1)
            else {
                continue;
            };
            identity.fonts.reverse();
            reordered += 1;

            let configuration = configured(case, &Build::Patched(patched));

            assert_eq!(
                text(&case["configuration"]["identity_digest"]),
                configuration.identity_digest,
                "{name}"
            );
        }
        assert!(reordered > 0);
    }

    fn errno(name: &str) -> Errno {
        match name {
            "EROFS" => Errno::ROFS,
            "EACCES" => Errno::ACCESS,
            "EPERM" => Errno::PERM,
            "ENOENT" => Errno::NOENT,
            "ENOTDIR" => Errno::NOTDIR,
            "ENOSPC" => Errno::NOSPC,
            "EDQUOT" => Errno::DQUOT,
            "EMFILE" => Errno::MFILE,
            "ENFILE" => Errno::NFILE,
            "ENOMEM" => Errno::NOMEM,
            "EAGAIN" => Errno::AGAIN,
            "EADDRINUSE" => Errno::ADDRINUSE,
            "ETIMEDOUT" => Errno::TIMEDOUT,
            "EIO" => Errno::IO,
            "EEXIST" => Errno::EXIST,
            "EINVAL" => Errno::INVAL,
            other => panic!("unknown errno {other}"),
        }
    }

    fn kind(name: &str) -> io::ErrorKind {
        match name {
            "permission_denied" => io::ErrorKind::PermissionDenied,
            "not_found" => io::ErrorKind::NotFound,
            "not_a_directory" => io::ErrorKind::NotADirectory,
            "timed_out" => io::ErrorKind::TimedOut,
            "already_exists" => io::ErrorKind::AlreadyExists,
            "other" => io::ErrorKind::Other,
            other => panic!("unknown kind {other}"),
        }
    }

    fn cause(name: &str) -> LaunchFailureCause {
        let named = LaunchFailureCause::ALL
            .iter()
            .find(|cause| cause.as_str() == name);
        *named.unwrap()
    }

    fn refusal(name: &str) -> Refusal {
        let refusals = [
            Refusal::ProfileInUse,
            Refusal::IdentityIncompatible,
            Refusal::SecurityUpdatePending,
        ];
        let named = refusals
            .into_iter()
            .find(|refusal| refusal.cause().as_str() == name);
        named.unwrap()
    }

    fn os_error(kind: io::ErrorKind, source: Option<LaunchError>) -> LaunchError {
        LaunchError::Os(match source {
            Some(source) => io::Error::new(kind, source),
            None => io::Error::from(kind),
        })
    }

    fn raised(link: &Value, source: Option<LaunchError>) -> LaunchError {
        let detail = String::from("private detail");
        let link = link.as_object().unwrap();
        let (variety, named) = link.iter().next().unwrap();
        let named = text(named);
        match (variety.as_str(), source) {
            ("os", None) => {
                LaunchError::Os(io::Error::from_raw_os_error(errno(named).raw_os_error()))
            }
            ("os", source @ Some(_)) => os_error(
                io::Error::from_raw_os_error(errno(named).raw_os_error()).kind(),
                source,
            ),
            ("os_kind", source) => os_error(kind(named), source),
            ("failed", source) => LaunchError::Failed {
                detail,
                source: source.map(Box::new),
            },
            ("check", None) => LaunchError::Check {
                cause: cause(named),
                detail,
            },
            ("refused", None) => LaunchError::Refused {
                refusal: refusal(named),
                detail,
            },
            ("timeout", None) if named == "builtin" => os_error(io::ErrorKind::TimedOut, None),
            ("timeout", None) => LaunchError::TimedOut,
            (other, _) => panic!("the link {other} carries no source"),
        }
    }

    #[test]
    fn a_failure_is_given_the_cause_python_gives_it() {
        let vectors = vectors("failure-causes.json");
        let schema: Value = serde_json::from_str(
            &std::fs::read_to_string(repository().join("schema/adapter.json")).unwrap(),
        )
        .unwrap();
        let causes: Vec<&str> = LaunchFailureCause::ALL
            .iter()
            .map(|cause| cause.as_str())
            .collect();

        assert_eq!(texts(&vectors["causes"]), causes);
        assert_eq!(
            texts(&schema["types"]["LaunchFailureCause"]["values"]),
            causes
        );
        for chain in cases(&vectors, "chains") {
            let name = text(&chain["name"]);
            let links = chain["links"].as_array().unwrap();
            let error = links
                .iter()
                .rev()
                .fold(None, |source, link| Some(raised(link, source)))
                .unwrap();

            assert_eq!(
                text(&chain["cause"]),
                classify_launch_failure(&error).as_str(),
                "{name}"
            );
        }
    }

    #[test]
    fn a_policies_document_is_the_one_python_writes() {
        let vectors = vectors("policies.json");
        let in_order = ordered_cases("policies.json");

        for (case, case_in_order) in cases(&vectors, "cases").iter().zip(&in_order) {
            let name = text(&case["name"]);

            let document = policies_document(&policy_arguments(&case["arguments"])).unwrap();

            assert_eq!(
                encoded(member(case_in_order, "document")),
                encoded(&betake_protocol::Value::Object(document)),
                "{name}"
            );
        }
    }

    #[test]
    fn an_addon_is_named_by_the_gecko_id_python_reads() {
        let vectors = vectors("addons.json");
        let scratch = Scratch::new("manifests");

        for (index, case) in cases(&vectors, "manifests").iter().enumerate() {
            let name = text(&case["name"]);
            let root = scratch.case(index);
            let addon = root.join(text(&vectors["addon_directory"]));
            std::fs::create_dir(&addon).unwrap();
            if let Some(manifest) = case["manifest"].as_str() {
                write_file(&addon, "manifest.json", manifest.as_bytes());
            }

            let id = read_manifest(&addon)
                .and_then(|manifest| addon_id(&addon, &manifest))
                .map_err(LaunchError::from);

            if let Some(id) = assert_outcome(id, &case["error"], &root, name) {
                assert_eq!(text(&case["id"]), id, "{name}");
            }
        }
    }

    #[test]
    fn ublock_filter_lists_are_selected_as_python_selects_them() {
        let vectors = vectors("addons.json");
        let scratch = Scratch::new("asset-lists");
        let lists = |recorded: &Value| -> Vec<JsonString> {
            let names = texts(recorded);
            names.iter().map(|name| name.as_str().into()).collect()
        };

        assert_eq!(text(&vectors["ublock_id"]), UBLOCK_ID);
        assert_eq!(text(&vectors["phishing_filter_list"]), PHISHING_FILTER_LIST);
        for (index, case) in cases(&vectors, "asset_lists").iter().enumerate() {
            let name = text(&case["name"]);
            let root = scratch.case(index);
            let ublock = root.join(text(&vectors["ublock_directory"]));
            std::fs::create_dir_all(&ublock).unwrap();
            assert_eq!(
                ublock.join(text(&vectors["assets_in_addon"])),
                ublock_assets(&ublock)
            );
            if let Some(assets) = case["assets"].as_str() {
                write_file(
                    &ublock,
                    text(&vectors["assets_in_addon"]),
                    assets.as_bytes(),
                );
            }
            let manifest = serde_json::json!({"applications": {"gecko": {"id": UBLOCK_ID}}});
            let addons =
                enabled_addons([(ublock.clone(), Ok(manifest.to_string().into_bytes()))]).unwrap();

            let outcome = shipped_filter_lists(&ublock, std::fs::read(ublock_assets(&ublock)))
                .and_then(|shipped| {
                    let addons =
                        addons.with_ublock_assets(std::fs::read(ublock_assets(&ublock)))?;
                    Ok((
                        selected_filter_lists(&shipped),
                        ublock_policy_arguments(&addons)?,
                        shipped,
                    ))
                });

            let outcome = assert_outcome(outcome, &case["error"], &root, name);
            if let Some((selected, arguments, shipped)) = outcome {
                assert_eq!(lists(&case["shipped"]), shipped, "{name}");
                assert_eq!(lists(&case["selected"]), selected, "{name}");
                assert_eq!(policy_arguments(&case["arguments"]), arguments, "{name}");
            }
        }
    }

    #[test]
    fn the_addons_a_launch_enables_are_the_ones_python_enables() {
        let vectors = vectors("addons.json");
        let scratch = Scratch::new("enabled");

        for (index, case) in cases(&vectors, "enabled").iter().enumerate() {
            let name = text(&case["name"]);
            let root = scratch.case(index);
            write_files(&root, &case["files"]);
            let paths: Vec<PathBuf> = texts(&case["paths"])
                .iter()
                .map(|path| root.join(path))
                .collect();

            let enabled = read_addons(&paths, case["disabled"].as_bool().unwrap());

            if let Some(enabled) = assert_outcome(enabled, &case["error"], &root, name) {
                let expected: Vec<(String, PathBuf)> = case["addons"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|pair| (text(&pair[0]).to_owned(), root.join(text(&pair[1]))))
                    .collect();
                let named: Vec<(String, PathBuf)> = enabled
                    .iter()
                    .map(|(id, path)| (id.to_owned(), path.to_owned()))
                    .collect();
                assert_eq!(expected, named, "{name}");
            }
        }
    }
}
