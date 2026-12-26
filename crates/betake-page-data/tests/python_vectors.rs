#[cfg(test)]
mod python_vectors {
    use std::collections::HashMap;
    use std::fmt::Debug;
    use std::path::PathBuf;
    use std::time::Duration;

    use betake_page_data::data_paths::{PathError, Step, format_path, parse_path};
    use betake_page_data::driver::{EmbeddedDataKind, EmbeddedScript, JsonResponse, MetaTag};
    use betake_page_data::page_content::{
        compact_text, content_window, find_passages, page_text, parse_article, quiet_ms,
        shows_main_text, text_matcher,
    };
    use betake_page_data::page_data::{
        DataError, DataRequest, DataSource, embedded_sources, meta_sources, render_data,
        response_sources,
    };
    use betake_page_data::pyre::PatternError;
    use betake_page_data::redaction::{is_json_type, is_secret_name, redacted_json, safe_url};
    use betake_page_data::response_bodies::{
        BodyEnd, BodyLimits, BodyRead, Responded, ResponseBodies,
    };
    use betake_page_data::text::PyStr;
    use betake_protocol::{Object, Value, decode_payload};

    const SHOWN_FAILURES: usize = 12;
    const SECRET_TOKEN_CHARS: usize = 4;

    fn fixture(name: &str) -> Object {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/page-data")
            .join(name);
        let bytes =
            std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        decode_payload(&bytes).unwrap_or_else(|error| panic!("{}: {error:?}", path.display()))
    }

    fn field<'a>(object: &'a Object, name: &str) -> &'a Value {
        object
            .get(name)
            .unwrap_or_else(|| panic!("the vector has no {name}"))
    }

    fn object(value: &Value) -> &Object {
        let Value::Object(object) = value else {
            panic!("expected an object, found {value:?}");
        };
        object
    }

    fn list(value: &Value) -> &[Value] {
        let Value::Array(items) = value else {
            panic!("expected a list, found {value:?}");
        };
        items
    }

    fn objects<'a>(holder: &'a Object, name: &str) -> impl Iterator<Item = &'a Object> {
        list(field(holder, name)).iter().map(object)
    }

    fn string(value: &Value) -> String {
        let Value::String(text) = value else {
            panic!("expected a string, found {value:?}");
        };
        text.to_utf8().expect("plain text")
    }

    fn optional_string(value: &Value) -> Option<String> {
        (*value != Value::Null).then(|| string(value))
    }

    fn integer(value: &Value) -> u64 {
        let Value::Integer(number) = value else {
            panic!("expected an integer, found {value:?}");
        };
        number.as_str().parse().expect("a small integer")
    }

    fn boolean(value: &Value) -> bool {
        let Value::Bool(flag) = value else {
            panic!("expected a boolean, found {value:?}");
        };
        *flag
    }

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(text.get(at..at + 2).expect("hex pair"), 16).expect("hex"))
            .collect()
    }

    fn text(value: &Value) -> PyStr {
        if let Value::String(text) = value {
            return PyStr::from(text);
        }
        PyStr::from_surrogatepass(&hex(&string(field(object(value), "surrogatepass_hex"))))
            .expect("surrogatepass bytes")
    }

    fn blob(value: &Value) -> Vec<u8> {
        if let Value::String(_) = value {
            return string(value).into_bytes();
        }
        hex(&string(field(object(value), "hex")))
    }

    fn optional_blob(value: &Value) -> Option<Vec<u8>> {
        (*value != Value::Null).then(|| blob(value))
    }

    fn secret_tokens(input: &[u8]) -> Vec<&[u8]> {
        input
            .split(|byte| !(byte.is_ascii_alphanumeric() || *byte == b'_' || *byte == b'-'))
            .filter(|token| token.len() >= SECRET_TOKEN_CHARS)
            .collect()
    }

    fn holds(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    #[derive(Default)]
    struct Check {
        compared: usize,
        failures: Vec<String>,
    }

    impl Check {
        fn same<T: PartialEq + Debug>(
            &mut self,
            what: impl Fn() -> String,
            expected: T,
            actual: T,
        ) {
            self.compared += 1;
            if expected != actual {
                self.failures.push(format!(
                    "{}\n  python: {expected:?}\n  rust:   {actual:?}",
                    what()
                ));
            }
        }

        fn keeps_blanked(&mut self, what: &str, input: &[u8], python: &[u8], rust: &[u8]) {
            for token in secret_tokens(input) {
                if !holds(python, token) {
                    self.compared += 1;
                    if holds(rust, token) {
                        self.failures.push(format!(
                            "{what}: Python blanks {:?} but Rust's output holds it",
                            String::from_utf8_lossy(token)
                        ));
                    }
                }
            }
        }

        fn finish(self, area: &str) {
            assert!(self.compared > 0, "{area}: no vectors compared");
            let shown: Vec<&String> = self.failures.iter().take(SHOWN_FAILURES).collect();
            assert!(
                self.failures.is_empty(),
                "{area}: {} of {} comparisons differ from Python:\n{}",
                self.failures.len(),
                self.compared,
                shown
                    .iter()
                    .map(|failure| failure.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
    }

    #[test]
    fn blanking_matches_python() {
        let vectors = fixture("redaction.json");
        let mut check = Check::default();
        for vector in objects(&vectors, "json_types") {
            let declared = optional_string(field(vector, "declared"));
            check.same(
                || format!("is_json_type({declared:?})"),
                boolean(field(vector, "json")),
                is_json_type(declared.as_deref()),
            );
        }
        for vector in objects(&vectors, "secret_names") {
            let name = text(field(vector, "name"));
            check.same(
                || format!("is_secret_name({name:?})"),
                boolean(field(vector, "secret")),
                is_secret_name(&name),
            );
        }
        for vector in objects(&vectors, "redacted_json") {
            let name = string(field(vector, "name"));
            let body = blob(field(vector, "body"));
            let python = optional_blob(field(vector, "content"));
            let rust = redacted_json(&body).ok();
            if let (Some(python), Some(rust)) = (&python, &rust) {
                check.keeps_blanked(&name, &body, python, rust);
            }
            check.same(|| format!("redacted_json {name}"), python, rust);
        }
        for vector in objects(&vectors, "safe_urls") {
            let url = string(field(vector, "url"));
            let python = string(field(vector, "safe"));
            let rust = safe_url(&url);
            check.keeps_blanked(&url, url.as_bytes(), python.as_bytes(), rust.as_bytes());
            check.same(|| format!("safe_url({url:?})"), python, rust);
        }
        check.finish("redaction.json");
    }

    fn page_sources(page: &Object) -> (Vec<DataSource>, Vec<u8>) {
        let mut inputs = Vec::new();
        let responses: Vec<JsonResponse> = objects(page, "responses")
            .map(|item| {
                let content = blob(field(item, "content"));
                inputs.extend_from_slice(&content);
                JsonResponse {
                    sequence: integer(field(item, "sequence")),
                    url: string(field(item, "url")),
                    size: integer(field(item, "size")),
                    content,
                }
            })
            .collect();
        let embedded: Vec<EmbeddedScript> = objects(page, "embedded")
            .map(|item| {
                let script = EmbeddedScript {
                    kind: EmbeddedDataKind::parse(&string(field(item, "kind"))).expect("a kind"),
                    name: string(field(item, "name")),
                    text: string(field(item, "text")),
                };
                inputs.extend_from_slice(script.text.as_bytes());
                script
            })
            .collect();
        let meta: Vec<MetaTag> = objects(page, "meta")
            .map(|item| {
                let tag = MetaTag {
                    name: string(field(item, "name")),
                    content: string(field(item, "content")),
                };
                inputs.extend_from_slice(tag.content.as_bytes());
                inputs.push(b' ');
                tag
            })
            .collect();
        let mut sources = response_sources(&responses);
        sources.extend(embedded_sources(&embedded));
        sources.extend(meta_sources(&meta));
        (sources, inputs)
    }

    fn outcome(result: Result<PyStr, DataError>) -> (String, PyStr) {
        match result {
            Ok(content) => ("content".to_owned(), content),
            Err(DataError::Lookup(message)) => ("lookup".to_owned(), message),
            Err(DataError::Path(error)) => ("path".to_owned(), PyStr::from(error.to_string())),
            Err(DataError::Pattern(PatternError::RepeatTooLarge)) => {
                ("pattern_too_large".to_owned(), PyStr::new())
            }
            Err(DataError::Pattern(PatternError::TooDeep)) => {
                ("pattern_too_deep".to_owned(), PyStr::new())
            }
            Err(DataError::Pattern(
                error @ (PatternError::IncompatibleFlags | PatternError::DigitLimit { .. }),
            )) => ("path".to_owned(), PyStr::from(error.to_string())),
        }
    }

    fn recorded_outcome(request: &Object) -> (String, PyStr) {
        if let Some(content) = request.get("content") {
            return ("content".to_owned(), text(content));
        }
        let message = request.get("message").map(text).unwrap_or_default();
        (string(field(request, "error")), message)
    }

    #[test]
    fn page_data_matches_python() {
        let vectors = fixture("data.json");
        let mut check = Check::default();
        for vector in objects(&vectors, "pages") {
            let name = string(field(vector, "name"));
            let page = object(field(vector, "page"));
            let (sources, inputs) = page_sources(page);
            let listed: Vec<(String, String, PyStr, u64)> = sources
                .iter()
                .map(|source| {
                    (
                        source.id.clone(),
                        source.kind.as_str().to_owned(),
                        source.label.clone(),
                        source.size,
                    )
                })
                .collect();
            let recorded: Vec<(String, String, PyStr, u64)> = objects(vector, "sources")
                .map(|source| {
                    (
                        string(field(source, "id")),
                        string(field(source, "kind")),
                        text(field(source, "label")),
                        integer(field(source, "size")),
                    )
                })
                .collect();
            check.same(|| format!("{name} sources"), recorded, listed);
            let loading = usize::try_from(integer(field(page, "loading"))).expect("a count");
            for request in objects(vector, "requests") {
                let source = optional_string(field(request, "source"));
                let find = optional_string(field(request, "find"));
                let path = optional_string(field(request, "path"));
                let asked = DataRequest {
                    source: source.as_deref(),
                    find: find.as_deref(),
                    path: path.as_deref(),
                    full: boolean(field(request, "full")),
                    loading,
                    skipped: false,
                };
                let python = recorded_outcome(request);
                let rust = outcome(render_data(&sources, asked));
                check.keeps_blanked(
                    &name,
                    &inputs,
                    python.1.surrogatepass_bytes(),
                    rust.1.surrogatepass_bytes(),
                );
                check.same(|| format!("{name} {asked:?}"), python, rust);
            }
        }
        let sizes: Vec<u64> = objects(&vectors, "sizes")
            .map(|vector| integer(field(vector, "size")))
            .collect();
        let sized: Vec<JsonResponse> = sizes
            .iter()
            .enumerate()
            .map(|(index, &size)| JsonResponse {
                sequence: index as u64,
                url: "u".to_owned(),
                size,
                content: b"1".to_vec(),
            })
            .collect();
        let listing = render_data(
            &response_sources(&sized),
            DataRequest {
                source: None,
                find: None,
                path: None,
                full: false,
                loading: 0,
                skipped: false,
            },
        )
        .expect("a listing")
        .to_string_lossy();
        for ((index, vector), line) in objects(&vectors, "sizes").enumerate().zip(listing.lines()) {
            let shown = string(field(vector, "shown"));
            check.same(
                || format!("size {}", sizes.get(index).copied().unwrap_or_default()),
                format!("r{index} response u {shown}: 1"),
                line.to_owned(),
            );
        }
        for vector in objects(&vectors, "paths") {
            let path = string(field(vector, "path"));
            let python = match vector.get("error") {
                Some(error) => Err(text(error)),
                None => Ok((
                    list(field(vector, "steps"))
                        .iter()
                        .map(|step| {
                            if let Value::Integer(index) = step {
                                format!("[{}]", index.as_str())
                            } else {
                                format!("{:?}", text(step))
                            }
                        })
                        .collect::<Vec<_>>(),
                    text(field(vector, "formatted")),
                )),
            };
            let rust = parse_path(&path)
                .map(|steps| {
                    (
                        steps
                            .iter()
                            .map(|step| match step {
                                Step::Index(index) => format!("[{}]", index.as_str()),
                                Step::Key(key) => format!("{key:?}"),
                            })
                            .collect::<Vec<_>>(),
                        format_path(&steps),
                    )
                })
                .map_err(|error: PathError| PyStr::from(error.to_string()));
            check.same(|| format!("parse_path({path:?})"), python, rust);
        }
        for vector in objects(&vectors, "reprs") {
            let value = text(field(vector, "text"));
            check.same(
                || format!("repr({value:?})"),
                text(field(vector, "repr")),
                value.repr(),
            );
        }
        check.finish("data.json");
    }

    #[test]
    fn matchers_match_python() {
        let vectors = fixture("matchers.json");
        let texts: Vec<Vec<u32>> = list(field(&vectors, "texts"))
            .iter()
            .map(|line| text(line).to_code_points())
            .collect();
        let mut check = Check::default();
        for vector in objects(&vectors, "patterns") {
            let pattern = string(field(vector, "pattern"));
            let python = (
                string(field(vector, "outcome")),
                vector.get("matches").map(string),
            );
            let rust = match text_matcher(&pattern) {
                Ok(matcher) => (
                    if matcher.uses_expression() {
                        "expression"
                    } else {
                        "literal"
                    }
                    .to_owned(),
                    Some(
                        texts
                            .iter()
                            .map(|line| if matcher.matches(line) { '1' } else { '0' })
                            .collect(),
                    ),
                ),
                Err(PatternError::RepeatTooLarge) => ("pattern_too_large".to_owned(), None),
                Err(PatternError::TooDeep) => ("pattern_too_deep".to_owned(), None),
                Err(PatternError::IncompatibleFlags | PatternError::DigitLimit { .. }) => {
                    ("incompatible_flags".to_owned(), None)
                }
            };
            check.same(|| format!("text_matcher({pattern:?})"), python, rust);
        }
        check.finish("matchers.json");
    }

    #[test]
    fn page_content_matches_python() {
        let vectors = fixture("content.json");
        let mut check = Check::default();
        for vector in objects(&vectors, "passages") {
            let page = text(field(vector, "text"));
            let pattern = string(field(vector, "pattern"));
            let context = usize::try_from(integer(field(vector, "context"))).expect("a count");
            let python = (
                text(field(vector, "passages")),
                usize::try_from(integer(field(vector, "matches"))).expect("a count"),
            );
            let rust = find_passages(&page, &pattern, context)
                .map(|found| (found.text, found.matches))
                .expect("a pattern");
            check.same(
                || format!("find_passages({pattern:?}, {context})"),
                python,
                rust,
            );
        }
        for vector in objects(&vectors, "compact") {
            let value = text(field(vector, "text"));
            check.same(
                || format!("compact_text({value:?})"),
                text(field(vector, "compact")),
                compact_text(&value),
            );
        }
        for vector in objects(&vectors, "windows") {
            let content = string(field(vector, "text"));
            let start = usize::try_from(integer(field(vector, "start"))).expect("a start");
            let limit = usize::try_from(integer(field(vector, "limit"))).expect("a limit");
            let window = content_window(&content, start, limit);
            check.same(
                || format!("content_window({content:?}, {start}, {limit})"),
                (
                    string(field(vector, "content")),
                    integer(field(vector, "begin")),
                    integer(field(vector, "end")),
                    integer(field(vector, "total_bytes")),
                    boolean(field(vector, "truncated")),
                ),
                (
                    window.content.clone(),
                    window.start as u64,
                    window.end as u64,
                    window.total_bytes as u64,
                    window.truncated(),
                ),
            );
        }
        for vector in objects(&vectors, "articles") {
            let raw = field(vector, "raw");
            let recorded = field(vector, "article");
            let python = (*recorded != Value::Null).then(|| {
                let article = object(recorded);
                let Value::Float(coverage) = field(article, "coverage") else {
                    panic!("coverage is a float in {article:?}");
                };
                let coverage = coverage.get();
                (
                    text(field(article, "title")),
                    text(field(article, "text")),
                    coverage.to_bits(),
                )
            });
            let rust = parse_article(raw)
                .map(|article| (article.title, article.text, article.coverage.to_bits()));
            check.same(|| format!("parse_article({raw:?})"), python, rust);
        }
        for vector in objects(&vectors, "page_texts") {
            let page = string(field(vector, "text"));
            let measured = field(vector, "measured");
            check.same(
                || format!("page_text({page:?}, {measured:?})"),
                optional_string(field(vector, "page_text")),
                page_text(&page, measured).map(|kind| kind.as_str().to_owned()),
            );
        }
        for vector in objects(&vectors, "shows_main_text") {
            let measured = field(vector, "measured");
            check.same(
                || format!("shows_main_text({measured:?})"),
                boolean(field(vector, "shows")),
                shows_main_text(measured),
            );
        }
        for vector in objects(&vectors, "quiet_ms") {
            let measured = field(vector, "measured");
            let python = match field(vector, "quiet_ms") {
                Value::Integer(number) => Some(number.as_str().to_owned()),
                Value::Null => None,
                other @ (Value::Bool(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Array(_)
                | Value::Object(_)) => panic!("quiet_ms is an integer or null, not {other:?}"),
            };
            check.same(
                || format!("quiet_ms({measured:?})"),
                python,
                quiet_ms(measured).map(|number| number.as_str().to_owned()),
            );
        }
        check.finish("content.json");
    }

    fn limits(recorded: &Object) -> BodyLimits {
        let limit = |name: &str, default: usize| {
            recorded.get(name).map_or(default, |value| {
                usize::try_from(integer(value)).expect("a limit")
            })
        };
        let defaults = BodyLimits::default();
        BodyLimits {
            max_body_bytes: limit("max_body_bytes", defaults.max_body_bytes),
            max_bytes: limit("max_bytes", defaults.max_bytes),
            max_entries: limit("max_entries", defaults.max_entries),
            max_reading: limit("max_reading", defaults.max_reading),
            fresh_document: Duration::ZERO,
        }
    }

    struct Pending {
        key: (String, String),
        read: BodyRead<String>,
        body: Option<Vec<u8>>,
        held: bool,
    }

    #[test]
    fn response_bodies_match_python() {
        let vectors = fixture("response-bodies.json");
        let mut check = Check::default();
        for script in objects(&vectors, "scripts") {
            let name = string(field(script, "name"));
            let mut bodies: ResponseBodies<String, String> =
                ResponseBodies::new(limits(object(field(script, "limits"))));
            let mut pending: Vec<Pending> = Vec::new();
            let mut inputs: HashMap<u64, Vec<u8>> = HashMap::new();
            let mut sequence_guess = 0_u64;
            for (number, step) in objects(script, "steps").enumerate() {
                let page = step.get("page").map(string).unwrap_or_default();
                let request = step.get("request").map(string).unwrap_or_default();
                let what = || format!("{name} step {number}");
                match string(field(step, "op")).as_str() {
                    "responded" => {
                        sequence_guess += 1;
                        let url = string(field(step, "url"));
                        let declared = optional_string(field(step, "declared"));
                        let body = optional_blob(field(step, "body"));
                        if let Some(body) = &body {
                            let mut input = body.clone();
                            input.push(b' ');
                            input.extend_from_slice(url.as_bytes());
                            inputs.insert(sequence_guess, input);
                        }
                        let read = bodies.responded(
                            &page,
                            &request,
                            Responded {
                                url: &url,
                                declared: declared.as_deref(),
                                length: if let Value::Integer(length) = field(step, "length") {
                                    Some(length)
                                } else {
                                    None
                                },
                                navigation: boolean(field(step, "navigation")),
                            },
                            Duration::ZERO,
                        );
                        check.same(what, boolean(field(step, "reads")), read.is_some());
                        if let Some(read) = read {
                            let entry = Pending {
                                key: (page, request),
                                read,
                                body,
                                held: boolean(field(step, "held")),
                            };
                            match pending.iter_mut().find(|held| held.key == entry.key) {
                                Some(slot) => *slot = entry,
                                None => pending.push(entry),
                            }
                        }
                    }
                    "started" => {
                        sequence_guess += 1;
                        bodies.started(page, request, Duration::ZERO);
                    }
                    "release" => {
                        for entry in pending
                            .iter_mut()
                            .filter(|entry| entry.key == (page.clone(), request.clone()))
                        {
                            entry.held = false;
                        }
                    }
                    "settle" => {
                        let (released, held): (Vec<Pending>, Vec<Pending>) =
                            pending.drain(..).partition(|entry| !entry.held);
                        pending = held;
                        for entry in released {
                            let end = entry.body.as_deref().map_or(BodyEnd::Lost, BodyEnd::Read);
                            bodies.finish(entry.read, end, Duration::ZERO);
                        }
                    }
                    "request_ended" => bodies.request_ended(&page, &request, Duration::ZERO),
                    "navigated" => bodies.navigated(&page, Duration::ZERO),
                    "forget" => {
                        bodies.forget(&page);
                        pending.retain(|entry| entry.key.0 != page);
                    }
                    "reset" => {
                        bodies.reset();
                        pending.clear();
                    }
                    "observe" => {
                        let python: Vec<(u64, String, u64, Vec<u8>)> = objects(step, "captured")
                            .map(|item| {
                                (
                                    integer(field(item, "sequence")),
                                    string(field(item, "url")),
                                    integer(field(item, "size")),
                                    blob(field(item, "content")),
                                )
                            })
                            .collect();
                        let rust: Vec<(u64, String, u64, Vec<u8>)> = bodies
                            .captured(&page)
                            .into_iter()
                            .map(|item| {
                                (
                                    item.sequence,
                                    item.url.clone(),
                                    item.size,
                                    item.content.clone(),
                                )
                            })
                            .collect();
                        for (python_item, rust_item) in python.iter().zip(&rust) {
                            if let Some(input) = inputs.get(&python_item.0) {
                                let mut python_out = python_item.3.clone();
                                python_out.extend_from_slice(python_item.1.as_bytes());
                                let mut rust_out = rust_item.3.clone();
                                rust_out.extend_from_slice(rust_item.1.as_bytes());
                                check.keeps_blanked(&name, input, &python_out, &rust_out);
                            }
                        }
                        check.same(
                            what,
                            (
                                integer(field(step, "loading")),
                                integer(field(step, "kept_bytes")),
                                python,
                            ),
                            (
                                bodies.loading(&page) as u64,
                                bodies.kept_bytes(&page) as u64,
                                rust,
                            ),
                        );
                    }
                    other => panic!("{name}: unknown op {other}"),
                }
            }
        }
        check.finish("response-bodies.json");
    }
}
