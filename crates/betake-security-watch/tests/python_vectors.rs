#[cfg(test)]
mod python_watch {
    use std::ffi::OsString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use betake_security_watch::advisory::{
        Advisory, AdvisoryProblem, advisory_file_url, entry_fixes, listing_url, parse_advisory,
        reports_exploitation,
    };
    use betake_security_watch::cli::run;
    use betake_security_watch::fetch::{Fetch, FetchError};
    use betake_security_watch::hold::{
        SecurityHold, WatchStateProblem, evaluate, parse_watch_state, watch_state_path,
    };
    use betake_security_watch::pydate::{Date, Instant, ParsedInstant};
    use betake_security_watch::pyjson::{JsonError, JsonValue, PyStr, loads_bytes};
    use betake_security_watch::releases::{
        PRODUCT_DETAILS_URL, ReleaseDataProblem, UpstreamRelease, line_releases, running_branch,
    };
    use betake_security_watch::version::{FirefoxVersion, ReleaseLine};

    const PROCESS_CRASH_SCENARIO: &str = "previous-state-huge-integer";
    const UNREACHABLE_PROXY: &str = "http://127.0.0.1:9";

    fn repository() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn vectors() -> JsonValue {
        let path = repository().join("fixtures/security-watch/vectors.json");
        loads_bytes(&fs::read(path).unwrap()).unwrap()
    }

    fn field<'a>(value: &'a JsonValue, name: &str) -> &'a JsonValue {
        value.get(name).unwrap_or_else(|| panic!("{name} missing"))
    }

    fn list(value: &JsonValue) -> &[JsonValue] {
        let JsonValue::List(items) = value else {
            panic!("not a list: {value:?}")
        };
        items
    }

    fn pystr(value: &JsonValue) -> &PyStr {
        let JsonValue::Str(text) = value else {
            panic!("not text: {value:?}")
        };
        text
    }

    fn text(value: &JsonValue) -> String {
        pystr(value).to_utf8().unwrap()
    }

    fn optional_text(value: &JsonValue) -> Option<String> {
        (*value != JsonValue::Null).then(|| text(value))
    }

    fn flag(value: &JsonValue) -> bool {
        let JsonValue::Bool(flag) = value else {
            panic!("not a flag: {value:?}")
        };
        *flag
    }

    fn integer(value: &JsonValue) -> i64 {
        let JsonValue::Int(digits) = value else {
            panic!("not an integer: {value:?}")
        };
        digits.parse().unwrap()
    }

    fn utf8_surrogatepass(text: &PyStr) -> Vec<u8> {
        let mut bytes = Vec::new();
        let units = text.units();
        let mut index = 0;
        while let Some(&unit) = units.get(index) {
            let mut point = u32::from(unit);
            if (0xd800..0xdc00).contains(&unit)
                && let Some(&low) = units.get(index + 1)
                && (0xdc00..0xe000).contains(&low)
            {
                point = 0x1_0000 + ((point - 0xd800) << 10) + (u32::from(low) - 0xdc00);
                index += 1;
            }
            index += 1;
            match point {
                0..0x80 => bytes.push(point as u8),
                0x80..0x800 => {
                    bytes.extend([0xc0 | (point >> 6) as u8, 0x80 | (point & 0x3f) as u8])
                }
                0x800..0x1_0000 => bytes.extend([
                    0xe0 | (point >> 12) as u8,
                    0x80 | ((point >> 6) & 0x3f) as u8,
                    0x80 | (point & 0x3f) as u8,
                ]),
                _ => bytes.extend([
                    0xf0 | (point >> 18) as u8,
                    0x80 | ((point >> 12) & 0x3f) as u8,
                    0x80 | ((point >> 6) & 0x3f) as u8,
                    0x80 | (point & 0x3f) as u8,
                ]),
            }
        }
        bytes
    }

    enum Body {
        Bytes(Vec<u8>),
        Status(u16),
    }

    fn body(value: &JsonValue) -> Body {
        if let Some(relative) = value.get("fixture") {
            return Body::Bytes(
                fs::read(repository().join("fixtures").join(text(relative))).unwrap(),
            );
        }
        if let Some(source) = value.get("text") {
            return Body::Bytes(utf8_surrogatepass(pystr(source)));
        }
        if let Some(code) = value.get("status") {
            return Body::Status(u16::try_from(integer(code)).unwrap());
        }
        if let Some(spec) = value.get("fill") {
            let mut bytes = text(field(spec, "head")).into_bytes();
            bytes.extend(std::iter::repeat_n(
                b'x',
                usize::try_from(integer(field(spec, "count"))).unwrap(),
            ));
            bytes.extend(text(field(spec, "tail")).into_bytes());
            return Body::Bytes(bytes);
        }
        let hex = text(field(value, "hex"));
        Body::Bytes(
            (0..hex.len())
                .step_by(2)
                .map(|index| u8::from_str_radix(hex.get(index..index + 2).unwrap(), 16).unwrap())
                .collect(),
        )
    }

    fn bytes(value: &JsonValue) -> Vec<u8> {
        match body(value) {
            Body::Bytes(bytes) => bytes,
            Body::Status(code) => panic!("a status {code} is not a document"),
        }
    }

    fn line(value: &JsonValue) -> ReleaseLine {
        ReleaseLine::parse(&text(value)).unwrap()
    }

    fn version(value: &JsonValue) -> FirefoxVersion {
        FirefoxVersion::parse(&text(value)).unwrap()
    }

    fn instant(value: &JsonValue) -> Instant {
        match Instant::from_isoformat(pystr(value)) {
            Some(ParsedInstant::Aware(parsed)) => parsed.instant(),
            other => panic!("not an aware instant: {other:?}"),
        }
    }

    fn date(value: &JsonValue) -> Date {
        Date::from_isoformat(pystr(value)).unwrap()
    }

    fn str_value(value: &str) -> JsonValue {
        JsonValue::Str(PyStr::from(value))
    }

    fn crash_value(name: &str) -> JsonValue {
        JsonValue::Object(vec![(PyStr::from("crash"), str_value(name))])
    }

    fn refused_value() -> JsonValue {
        JsonValue::Object(vec![(PyStr::from("refused"), JsonValue::Bool(true))])
    }

    struct Mismatches(Vec<String>);

    impl Mismatches {
        fn check(
            &mut self,
            section: &str,
            case: &dyn std::fmt::Debug,
            expected: &JsonValue,
            actual: &JsonValue,
        ) {
            if expected != actual {
                self.0.push(format!(
                    "{section}: {case:?}\n    python: {expected:?}\n    rust:   {actual:?}"
                ));
            }
        }

        fn finish(self) {
            let count = self.0.len();
            for mismatch in self.0.iter().take(40) {
                eprintln!("{mismatch}");
            }
            assert_eq!(0, count, "{count} vectors differ from the Python watch");
        }
    }

    fn texts(values: &[String]) -> JsonValue {
        JsonValue::List(values.iter().map(|value| str_value(value)).collect())
    }

    fn advisory_outcome(result: Result<Advisory, AdvisoryProblem>) -> JsonValue {
        match result {
            Err(AdvisoryProblem::Refused) => refused_value(),
            Err(AdvisoryProblem::Crash(crash)) => crash_value(&crash.to_string()),
            Ok(advisory) => {
                let announced = advisory.announced.map_or(JsonValue::Null, |announced| {
                    let kind = match announced {
                        betake_security_watch::advisory::Announced::Date(_) => "date",
                        betake_security_watch::advisory::Announced::DateTime { .. } => "timestamp",
                    };
                    JsonValue::Object(vec![(PyStr::from(kind), str_value(&announced.isoformat()))])
                });
                JsonValue::Object(vec![
                    (PyStr::from("announced"), announced),
                    (
                        PyStr::from("fixed_in"),
                        JsonValue::List(
                            advisory
                                .fixed_in
                                .iter()
                                .map(|entry| JsonValue::Str(entry.to_pystr()))
                                .collect(),
                        ),
                    ),
                    (
                        PyStr::from("exploited"),
                        JsonValue::List(
                            advisory
                                .exploited
                                .iter()
                                .cloned()
                                .map(JsonValue::Str)
                                .collect(),
                        ),
                    ),
                ])
            }
        }
    }

    fn expected_advisory(case: &JsonValue) -> JsonValue {
        if case.get("refused").is_some() {
            return refused_value();
        }
        if let Some(crash) = case.get("crash") {
            return crash_value(&text(crash));
        }
        JsonValue::Object(vec![
            (PyStr::from("announced"), field(case, "announced").clone()),
            (PyStr::from("fixed_in"), field(case, "fixed_in").clone()),
            (PyStr::from("exploited"), field(case, "exploited").clone()),
        ])
    }

    fn releases_value(result: Result<Vec<UpstreamRelease>, ReleaseDataProblem>) -> JsonValue {
        match result {
            Ok(releases) => JsonValue::List(
                releases
                    .iter()
                    .map(|release| {
                        JsonValue::List(vec![
                            str_value(&release.version.to_string()),
                            str_value(&release.published_on.isoformat()),
                        ])
                    })
                    .collect(),
            ),
            Err(ReleaseDataProblem::Refused) => refused_value(),
            Err(ReleaseDataProblem::Crash(crash)) => crash_value(&crash.to_string()),
        }
    }

    struct Recorder<'a> {
        responses: &'a JsonValue,
        requests: Vec<String>,
    }

    impl Fetch for Recorder<'_> {
        fn fetch(&mut self, url: &str) -> Result<Vec<u8>, FetchError> {
            self.requests.push(url.to_owned());
            match self.responses.get(url).map(body) {
                None => Err(FetchError::Refused { status: Some(404) }),
                Some(Body::Status(code)) => Err(FetchError::Refused { status: Some(code) }),
                Some(Body::Bytes(bytes)) => Ok(bytes),
            }
        }
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "betake-security-watch-{name}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn outcome_value(
        code: u8,
        stdout: &str,
        stderr: &str,
        crash: Option<String>,
    ) -> Vec<(PyStr, JsonValue)> {
        match crash {
            Some(name) => vec![
                (PyStr::from("crash"), str_value(&name)),
                (PyStr::from("exit"), JsonValue::Int(code.to_string())),
                (PyStr::from("stdout"), str_value(stdout)),
                (
                    PyStr::from("stderr_names_crash"),
                    JsonValue::Bool(stderr.contains(&name)),
                ),
            ],
            None => vec![
                (PyStr::from("exit"), JsonValue::Int(code.to_string())),
                (PyStr::from("stdout"), str_value(stdout)),
                (PyStr::from("stderr"), str_value(stderr)),
            ],
        }
    }

    #[test]
    fn the_built_watch_crashes_as_the_python_watch() {
        let vectors = vectors();
        let scenario = list(field(&vectors, "watches"))
            .iter()
            .find(|watch| text(field(watch, "name")) == PROCESS_CRASH_SCENARIO)
            .unwrap();
        let [step] = list(field(scenario, "steps")) else {
            panic!("{PROCESS_CRASH_SCENARIO} has one step")
        };
        let [expected] = list(field(scenario, "outcomes")) else {
            panic!("{PROCESS_CRASH_SCENARIO} has one outcome")
        };
        let scratch = Scratch::new("process-crash");
        let data_dir = scratch.0.join("data");
        fs::create_dir(&data_dir).unwrap();
        fs::write(watch_state_path(&data_dir), bytes(field(step, "previous"))).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_betake-security-watch"))
            .env_clear()
            .env("BETAKE_DATA_DIR", &data_dir)
            .env("https_proxy", UNREACHABLE_PROXY)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            Some(integer(field(expected, "exit"))),
            output.status.code().map(i64::from),
            "{stderr}"
        );
        assert_eq!(
            text(field(expected, "stdout")),
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(stderr.contains(&text(field(expected, "crash"))), "{stderr}");
    }

    #[test]
    fn the_rust_watch_decides_as_the_python_watch() {
        let vectors = vectors();
        let mut mismatches = Mismatches(Vec::new());

        for case in list(field(&vectors, "versions")) {
            let source = pystr(field(case, "text")).to_utf8().unwrap();
            let actual = FirefoxVersion::parse(&source)
                .map_or(JsonValue::Null, |parsed| str_value(&parsed.to_string()));
            mismatches.check("versions", &source, field(case, "version"), &actual);
        }

        let mut ordered: Vec<FirefoxVersion> = list(field(&vectors, "versions"))
            .iter()
            .filter_map(|case| FirefoxVersion::parse(&text(field(case, "text"))).ok())
            .collect();
        ordered.sort();
        ordered.dedup();
        let shown: Vec<String> = ordered.iter().map(ToString::to_string).collect();
        mismatches.check(
            "version_order",
            &"",
            field(&vectors, "version_order"),
            &texts(&shown),
        );

        for case in list(field(&vectors, "statements")) {
            let statement = text(field(case, "text"));
            let actual = reports_exploitation(&statement)
                .map_or_else(|crash| crash_value(&crash.to_string()), JsonValue::Bool);
            mismatches.check("statements", &statement, field(case, "exploited"), &actual);
        }

        for case in list(field(&vectors, "advisories")) {
            let name = text(field(case, "name"));
            let source = String::from_utf8(bytes(field(case, "source"))).unwrap();
            let actual = advisory_outcome(parse_advisory(&name, &source));
            mismatches.check(
                "advisories",
                &(&name, &source.chars().take(160).collect::<String>()),
                &expected_advisory(case),
                &actual,
            );
        }

        for case in list(field(&vectors, "fixes")) {
            let name = text(field(case, "advisory"));
            let source = fs::read_to_string(
                repository().join(format!("fixtures/mozilla-security-advisories/{name}.yml")),
            )
            .unwrap();
            let advisory = parse_advisory(&name, &source).unwrap();
            let actual = advisory
                .fixes(line(field(case, "line")), &version(field(case, "version")))
                .map_or_else(|crash| crash_value(&crash.to_string()), JsonValue::Bool);
            mismatches.check(
                "fixes",
                &(&name, text(field(case, "version"))),
                field(case, "fixes"),
                &actual,
            );
        }

        for case in list(field(&vectors, "fixed_in")) {
            let entry = text(field(case, "entry"));
            let actual = entry_fixes(
                &entry,
                line(field(case, "line")),
                &version(field(case, "version")),
            )
            .map_or_else(|crash| crash_value(&crash.to_string()), JsonValue::Bool);
            mismatches.check(
                "fixed_in",
                &(
                    &entry,
                    text(field(case, "line")),
                    text(field(case, "version")),
                ),
                field(case, "fixes"),
                &actual,
            );
        }

        for case in list(field(&vectors, "advisory_urls")) {
            if let Some(url) = case.get("listing_2026") {
                mismatches.check(
                    "advisory_urls",
                    &"listing",
                    url,
                    &str_value(&listing_url(2026)),
                );
            }
            if let Some(name) = case.get("name") {
                let actual = str_value(&advisory_file_url(&text(name)).unwrap());
                mismatches.check("advisory_urls", &text(name), field(case, "url"), &actual);
            }
            if let Some(url) = case.get("product_details") {
                mismatches.check(
                    "advisory_urls",
                    &"product details",
                    url,
                    &str_value(PRODUCT_DETAILS_URL),
                );
            }
        }

        for case in list(field(&vectors, "product_details")) {
            let document = bytes(field(case, "document"));
            let since = date(field(case, "since"));
            for release_line in ReleaseLine::ALL {
                let actual = match loads_bytes(&document) {
                    Ok(parsed) => releases_value(line_releases(&parsed, release_line, since)),
                    Err(JsonError::TooDeep) => crash_value("RecursionError"),
                    Err(
                        JsonError::Malformed | JsonError::Undecodable | JsonError::IntegerTooLong,
                    ) => refused_value(),
                };
                let shown: String = String::from_utf8_lossy(&document)
                    .chars()
                    .take(160)
                    .collect();
                mismatches.check(
                    "product_details",
                    &(release_line.as_str(), shown),
                    field(case, release_line.as_str()),
                    &actual,
                );
            }
        }

        for case in list(field(&vectors, "branches")) {
            let releases: Vec<UpstreamRelease> = list(field(case, "releases"))
                .iter()
                .map(|pair| {
                    let parts = list(pair);
                    UpstreamRelease {
                        version: version(&parts[0]),
                        published_on: date(&parts[1]),
                    }
                })
                .collect();
            let branch = running_branch(
                line(field(case, "line")),
                &version(field(case, "running")),
                &releases,
            );
            let newest = branch
                .newest
                .map_or(JsonValue::Null, |newest| str_value(&newest.to_string()));
            let ahead: Vec<String> = branch.ahead.iter().map(ToString::to_string).collect();
            mismatches.check(
                "branches.newest",
                &text(field(case, "running")),
                field(case, "newest"),
                &newest,
            );
            mismatches.check(
                "branches.ahead",
                &text(field(case, "running")),
                field(case, "ahead"),
                &texts(&ahead),
            );
        }

        for case in list(field(&vectors, "hold_files")) {
            let payload = bytes(field(case, "payload"));
            let actual = match parse_watch_state(&payload) {
                Ok(state) => JsonValue::Object(vec![(
                    PyStr::from("rewritten"),
                    str_value(&state.to_text()),
                )]),
                Err(WatchStateProblem::Refused) => refused_value(),
                Err(WatchStateProblem::Crash(crash)) => crash_value(&crash.to_string()),
            };
            let expected = if let Some(rewritten) = case.get("rewritten") {
                JsonValue::Object(vec![(PyStr::from("rewritten"), rewritten.clone())])
            } else if case.get("refused").is_some() {
                refused_value()
            } else {
                crash_value(&text(field(case, "crash")))
            };
            let shown: String = String::from_utf8_lossy(&payload)
                .chars()
                .take(200)
                .collect();
            mismatches.check("hold_files", &shown, &expected, &actual);
        }

        for case in list(field(&vectors, "evaluations")) {
            let state = optional_text(field(case, "state"))
                .map(|state| parse_watch_state(state.as_bytes()).unwrap());
            let standing = evaluate(
                line(field(case, "line")),
                &version(field(case, "running")),
                state.as_ref(),
                instant(field(case, "now")),
                flag(field(case, "state_current")),
            );
            let label = (text(field(case, "running")), text(field(case, "now")));
            mismatches.check(
                "evaluations.status",
                &label,
                field(case, "status"),
                &standing.status(),
            );
            let warning = standing.warning().unwrap_or(JsonValue::Null);
            mismatches.check(
                "evaluations.warning",
                &label,
                field(case, "warning"),
                &warning,
            );
        }

        for (index, case) in list(field(&vectors, "hold_sequences")).iter().enumerate() {
            let scratch = Scratch::new(&format!("hold-{index}"));
            let path = watch_state_path(&scratch.0);
            let mut hold = SecurityHold::new(
                path.clone(),
                version(field(case, "running")),
                ReleaseLine::Rapid,
            );
            for step in list(field(case, "steps")) {
                let action = text(field(step, "action"));
                let payload = optional_text(field(step, "payload"));
                match action.as_str() {
                    "replace" => {
                        let next = scratch.0.join("next");
                        fs::write(&next, payload.unwrap()).unwrap();
                        fs::rename(&next, &path).unwrap();
                    }
                    "write" => fs::write(&path, payload.unwrap()).unwrap(),
                    "remove" => fs::remove_file(&path).unwrap(),
                    "directory" => fs::create_dir(&path).unwrap(),
                    _ => {}
                }
                let standing = hold.standing(instant(field(step, "now"))).unwrap();
                let label = (index, &action, text(field(step, "now")));
                mismatches.check(
                    "hold_sequences.status",
                    &label,
                    field(step, "status"),
                    &standing.status(),
                );
                let warning = standing.warning().unwrap_or(JsonValue::Null);
                mismatches.check(
                    "hold_sequences.warning",
                    &label,
                    field(step, "warning"),
                    &warning,
                );
            }
        }

        for (index, scenario) in list(field(&vectors, "watches")).iter().enumerate() {
            let name = text(field(scenario, "name"));
            let scratch = Scratch::new(&format!("watch-{index}"));
            let data_dir = scratch.0.join("data");
            let path = watch_state_path(&data_dir);
            let steps = list(field(scenario, "steps"));
            let outcomes = list(field(scenario, "outcomes"));
            for (number, (step, expected)) in steps.iter().zip(outcomes).enumerate() {
                if let Some(previous) = step
                    .get("previous")
                    .filter(|value| **value != JsonValue::Null)
                {
                    let _ = fs::create_dir(&data_dir);
                    fs::write(&path, bytes(previous)).unwrap();
                }
                let release_line = step
                    .get("line")
                    .filter(|value| matches!(value, JsonValue::Str(_)))
                    .map(text);
                let data_value = data_dir.clone().into_os_string();
                let variable = |variable_name: &str| -> Option<OsString> {
                    match variable_name {
                        "BETAKE_DATA_DIR" => Some(data_value.clone()),
                        "BETAKE_FIREFOX_RELEASE_LINE" => release_line.clone().map(OsString::from),
                        _ => None,
                    }
                };
                let mut recorder = Recorder {
                    responses: field(step, "responses"),
                    requests: Vec::new(),
                };
                let now = instant(field(step, "now"));
                let result = run(&[], &variable, &mut recorder, || now);
                let mut actual = outcome_value(
                    result.code,
                    &result.stdout,
                    &result.stderr,
                    result.crash.map(|crash| crash.to_string()),
                );
                actual.push((PyStr::from("requests"), texts(&recorder.requests)));
                let state = fs::read_to_string(&path).ok();
                actual.push((
                    PyStr::from("state"),
                    state.map_or(JsonValue::Null, |state| str_value(&state)),
                ));
                mismatches.check(
                    "watches",
                    &(&name, number),
                    expected,
                    &JsonValue::Object(actual),
                );
            }
        }

        for case in list(field(&vectors, "entry")) {
            let arguments: Vec<OsString> = list(field(case, "argv"))
                .iter()
                .map(|argument| OsString::from(text(argument)))
                .collect();
            let environment = field(case, "env");
            let variable = |name: &str| {
                environment
                    .get(name)
                    .map(|value| OsString::from(text(value)))
            };
            let empty = JsonValue::Object(Vec::new());
            let mut recorder = Recorder {
                responses: &empty,
                requests: Vec::new(),
            };
            let now = instant(&str_value("2026-10-28T12:00:00+00:00"));
            let result = run(&arguments, &variable, &mut recorder, || now);
            let actual = JsonValue::Object(outcome_value(
                result.code,
                &result.stdout,
                &result.stderr,
                result.crash.map(|crash| crash.to_string()),
            ));
            let mut expected_fields = vec![];
            for key in ["crash", "exit", "stdout", "stderr", "stderr_names_crash"] {
                if let Some(value) = case.get(key) {
                    expected_fields.push((PyStr::from(key), value.clone()));
                }
            }
            let expected = JsonValue::Object(expected_fields);
            mismatches.check(
                "entry",
                &(list(field(case, "argv")).len(), environment),
                &expected,
                &actual,
            );
        }

        mismatches.finish();
    }
}
