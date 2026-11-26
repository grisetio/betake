use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs::{self, DirBuilder};
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use betake_artifacts::{ArtifactId, ArtifactStore, Captures, Downloads, Layout, Looks, Wall};
use betake_installation::{DataDir, Environment, RuntimeDir, Settings, Sources, Variable};
use betake_journal::{
    Context, DATABASE_NAME, Event, Journal, Kind as EventKind, Query, QueryLimit, QueryPage,
    Request, RequestOperation, RequestPhase, RequestStage, RetentionPolicy, Scope, Timestamp, Uuid,
    Value as Projected, WorkspaceId,
};
use betake_machine::{
    Area, ColourDepth, MachineSetup, MeasuredDisplay, MeasuredMachine, Size, identity_path,
    reset_time_zone_path,
};
use betake_private_fs::PrivateDir;
use betake_profile_guard::{Authority, ProfileGuardError, SystemProbe};
use betake_security_watch::fetch::{Fetch, FetchError};
use betake_security_watch::hold::watch_state_path;
use betake_security_watch::pydate::Instant;
use betake_security_watch::releases::PRODUCT_DETAILS_URL;
use betake_security_watch::version::ReleaseLine;
use betake_security_watch::watch::run_watch;
use serde_json::{Value, json};

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

const NOW: i64 = 1_767_323_045_000_000;
const HOUR: i64 = 60 * 60 * 1_000_000;
const DAY: i64 = 24 * HOUR;
const TAILNET_STATE_FILE: &str = "tailscaled.state";
const PROFILE_IN_USE: &str = "refused: profile_in_use";
const WORKSPACE: &str = "workspace-33333333-3333-4333-8333-333333333333";
const BROKER: &str = "11111111-1111-4111-8111-111111111111";
const TRACES: [&str; 2] = [
    "22222222-2222-4222-8222-222222222222",
    "44444444-4444-4444-8444-444444444444",
];
const WATCH_MOMENTS: [i64; 3] = [
    1_793_188_800_000_000,
    1_793_210_400_000_000,
    1_793_275_200_000_000,
];
const PRODUCT_DETAILS: &str = "mozilla-product-details/firefox.json";
static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileKind {
    Journal,
    MachineIdentity,
    SecurityWatch,
    ProfileAuthority,
    TailnetState,
    ArtifactStores,
}

impl FileKind {
    const ALL: [Self; 6] = [
        Self::Journal,
        Self::MachineIdentity,
        Self::SecurityWatch,
        Self::ProfileAuthority,
        Self::TailnetState,
        Self::ArtifactStores,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Journal => "journal",
            Self::MachineIdentity => "machine-identity",
            Self::SecurityWatch => "security-watch",
            Self::ProfileAuthority => "profile-authority",
            Self::TailnetState => "tailnet",
            Self::ArtifactStores => "artifacts",
        }
    }

    fn directories(self, installation: &Installation) -> Vec<PathBuf> {
        let data = installation.data();
        match self {
            Self::Journal => vec![data.journal_dir()],
            Self::ProfileAuthority => vec![data.firefox_profile_dir()],
            Self::TailnetState => vec![data.tailnet_state_dir()],
            Self::ArtifactStores => vec![data.capture_dir(), data.look_dir(), data.download_dir()],
            Self::MachineIdentity | Self::SecurityWatch => Vec::new(),
        }
    }

    fn files(self, installation: &Installation) -> Vec<PathBuf> {
        let data = installation.data();
        match self {
            Self::Journal => vec![data.journal_dir().join(DATABASE_NAME)],
            Self::MachineIdentity => vec![data.machine_identity_path()],
            Self::SecurityWatch => vec![watch_state_path(data.path())],
            Self::ProfileAuthority => vec![installation.runtime().firefox_profile_authority_path()],
            Self::TailnetState => vec![data.tailnet_state_dir().join(TAILNET_STATE_FILE)],
            Self::ArtifactStores => Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Writer {
    Python,
    Rust,
}

const ORDERS: [[Writer; 2]; 2] = [
    [Writer::Rust, Writer::Python],
    [Writer::Python, Writer::Rust],
];

type Versions = BTreeMap<&'static str, i64>;

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn private_directory(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

struct Installation {
    root: PathBuf,
    environment: BTreeMap<String, String>,
    settings: Settings<()>,
}

fn path_text(path: &Path) -> Outcome<String> {
    Ok(path
        .to_str()
        .ok_or("the scratch path is not UTF-8")?
        .to_owned())
}

impl Installation {
    fn new(name: &str) -> Outcome<Self> {
        let base = std::env::temp_dir();
        let base = if base.is_absolute() {
            base
        } else {
            std::env::current_dir()?.join(base)
        };
        let root = base.join(format!(
            "betake-both-directions-{}-{}-{name}",
            std::process::id(),
            NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed)
        ));
        private_directory(&root)?;
        let (data, runtime) = (root.join("data"), root.join("runtime"));
        private_directory(&data)?;
        private_directory(&runtime)?;
        let environment = BTreeMap::from([
            (Variable::DataDir.name().to_owned(), path_text(&data)?),
            (Variable::RuntimeDir.name().to_owned(), path_text(&runtime)?),
            (
                Variable::FirefoxPatchedBrowserDir.name().to_owned(),
                path_text(&root.join("browser"))?,
            ),
            (
                Variable::TailnetHelper.name().to_owned(),
                path_text(&root.join("betake-tailnet"))?,
            ),
        ]);
        let sources = Sources {
            registrable_site: &|_| None,
            read_file: &|_| Err(io::ErrorKind::NotFound.into()),
            load_identity: &|_| Ok(()),
            search_engines: &[],
        };
        let settings = Settings::from_env(&environment.iter().collect::<Environment>(), &sources)?;
        Ok(Self {
            root,
            environment,
            settings,
        })
    }

    fn data(&self) -> &DataDir {
        &self.settings.data_dir
    }

    fn runtime(&self) -> &RuntimeDir {
        &self.settings.runtime_dir
    }

    fn spawn_python(&self, kind: FileKind, request: Value) -> Outcome<(Child, Vec<u8>)> {
        let Value::Object(mut fields) = request else {
            return Err("a Python request is an object".into());
        };
        fields.insert("kind".into(), json!(kind.name()));
        fields.insert("environment".into(), json!(self.environment));
        let mut line = Value::Object(fields).to_string().into_bytes();
        line.push(b'\n');
        let child = Command::new("python")
            .args(["-m", "tests.disk_steps"])
            .current_dir(repository())
            .env("PYTHONPATH", repository().join("src"))
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        Ok((child, line))
    }

    fn python(&self, kind: FileKind, request: Value) -> Outcome<Value> {
        let (mut child, line) = self.spawn_python(kind, request)?;
        let written = match child.stdin.take() {
            Some(mut stdin) => stdin.write_all(&line),
            None => Err(io::ErrorKind::BrokenPipe.into()),
        };
        let output = child.wait_with_output()?;
        if !output.status.success() {
            return Err(format!(
                "python {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        written?;
        Ok(serde_json::from_slice(&output.stdout)?)
    }
}

struct PythonHolder(Child);

impl PythonHolder {
    fn start(
        installation: &Installation,
        kind: FileKind,
        request: Value,
    ) -> Outcome<(Self, Value)> {
        let (child, line) = installation.spawn_python(kind, request)?;
        let mut holder = Self(child);
        holder
            .0
            .stdin
            .as_mut()
            .ok_or("python has no stdin")?
            .write_all(&line)?;
        let mut reply = String::new();
        BufReader::new(holder.0.stdout.take().ok_or("python has no stdout")?)
            .read_line(&mut reply)?;
        if reply.is_empty() {
            let status = holder.stop()?;
            let mut stderr = String::new();
            if let Some(mut pipe) = holder.0.stderr.take() {
                pipe.read_to_string(&mut stderr)?;
            }
            return Err(format!("the Python holder stopped with {status}: {stderr}").into());
        }
        let reply = serde_json::from_str(&reply)?;
        Ok((holder, reply))
    }

    fn stop(&mut self) -> io::Result<ExitStatus> {
        drop(self.0.stdin.take());
        self.0.wait()
    }
}

impl Drop for PythonHolder {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

impl Drop for Installation {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn versions_in(text: &str, field: &'static str) -> Outcome<Versions> {
    let document: Value = serde_json::from_str(text)?;
    let version = document[field]
        .as_i64()
        .ok_or_else(|| format!("no whole {field} in {text}"))?;
    Ok(Versions::from([(field, version)]))
}

fn both_directions(
    kind: FileKind,
    steps: usize,
    step: impl Fn(Writer, &Installation, usize) -> Outcome<Value>,
    written: impl Fn(&Installation) -> Outcome<Versions>,
) -> Outcome {
    let python_writes = {
        let installation = Installation::new(kind.name())?;
        step(Writer::Python, &installation, 0)?;
        written(&installation)?
    };
    let mut observed = Vec::new();
    for order in ORDERS {
        let installation = Installation::new(kind.name())?;
        let mut seen = Vec::new();
        for index in 0..steps {
            let writer = order[index % order.len()];
            seen.push(step(writer, &installation, index)?);
            if writer == Writer::Rust {
                no_newer_than_python(kind, &written(&installation)?, &python_writes)?;
            }
        }
        observed.push(seen);
    }
    assert_eq!(
        observed[0],
        observed[1],
        "{}: Python first and Rust first saw different files",
        kind.name()
    );
    Ok(())
}

fn no_newer_than_python(kind: FileKind, rust: &Versions, python: &Versions) -> Outcome {
    for (field, written) in rust {
        let read = python
            .get(field)
            .ok_or_else(|| format!("{}: Python has written no {field} yet", kind.name()))?;
        assert!(
            written <= read,
            "{}: Rust wrote {field} {written}, newer than the {read} Python writes, so the Python that runs again on this data directory cannot read it",
            kind.name()
        );
    }
    Ok(())
}

fn journal_request(trace: &str) -> Value {
    json!({
        "event": "request",
        "context": {"broker": BROKER, "scope": WORKSPACE, "trace": trace},
        "phase": "accepted",
        "operation": "page.snapshot",
    })
}

fn journal_steps(index: usize) -> Vec<Value> {
    let now = NOW + i64::try_from(index).unwrap_or(0) * HOUR;
    let open = json!({"do": "open", "now": now});
    let query = json!({"do": "query", "workspace": WORKSPACE});
    let close = json!({"do": "close"});
    match TRACES.get(index) {
        Some(trace) => vec![
            open,
            query,
            json!({"do": "append", "now": now, "event": journal_request(trace)}),
            close,
        ],
        None => vec![open, query, close],
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Outcome<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("no text {key} in {value}").into())
}

fn parsed_uuid(value: &Value, key: &str) -> Outcome<Uuid> {
    Uuid::parse(text(value, key)?).ok_or_else(|| format!("no uuid {key} in {value}").into())
}

fn request_event(spec: &Value) -> Outcome<Event> {
    let context = &spec["context"];
    let phase = RequestPhase::parse(text(spec, "phase")?).ok_or("no request phase")?;
    Ok(Event::new(
        Context {
            broker: parsed_uuid(context, "broker")?,
            scope: Scope::Workspace(WorkspaceId::new(text(context, "scope")?)?),
            trace: Some(parsed_uuid(context, "trace")?),
            generation: None,
        },
        EventKind::Request(Request {
            operation: RequestOperation::new(text(spec, "operation")?)?,
            stage: RequestStage::new(phase, None, None, None, None)?,
        }),
    )?)
}

fn projected(value: &Projected) -> Value {
    match value {
        Projected::Integer(integer) => json!(integer),
        Projected::Text(text) => json!(text),
    }
}

fn page_json(page: &QueryPage) -> Value {
    json!({
        "records": page.records.iter().map(|record| {
            record.projection().iter().map(|(name, value)| json!([name, projected(value)])).collect::<Value>()
        }).collect::<Value>(),
        "retained_range": [page.retained_range.oldest_sequence, page.retained_range.newest_sequence],
        "size": page.approximate_size_bytes,
        "pruning_occurred": page.pruning_occurred,
        "health": page.health.as_str(),
    })
}

fn rust_journal(directory: &Path, steps: &[Value]) -> Outcome<Value> {
    let mut journal: Option<Journal> = None;
    let mut now = Timestamp::from_unix_micros(NOW)?;
    let mut results = Vec::new();
    for step in steps {
        if let Some(micros) = step.get("now").and_then(Value::as_i64) {
            now = Timestamp::from_unix_micros(micros)?;
        }
        let result = match text(step, "do")? {
            "open" => {
                journal = Some(Journal::open(directory, now, RetentionPolicy::default())?);
                json!({"ok": true})
            }
            "query" => {
                let query = Query {
                    limit: QueryLimit::default(),
                    before_sequence: None,
                    since: None,
                    operation: None,
                    failed_only: false,
                    trace_id: None,
                };
                let workspace = WorkspaceId::new(text(step, "workspace")?)?;
                let opened = journal.as_mut().ok_or("the journal is not open")?;
                page_json(&opened.query(&workspace, &query)?)
            }
            "append" => {
                let event = request_event(&step["event"])?;
                let opened = journal.as_mut().ok_or("the journal is not open")?;
                json!({"sequence": opened.append(&event, &[], now)?.sequence})
            }
            "close" => {
                journal.take().ok_or("the journal is not open")?.close();
                json!({"ok": true})
            }
            other => return Err(format!("no journal step {other}").into()),
        };
        results.push(result);
    }
    Ok(Value::Array(results))
}

fn journal_versions(installation: &Installation) -> Outcome<Versions> {
    let read = installation.python(FileKind::Journal, json!({"steps": []}))?;
    let mut versions = Versions::new();
    for field in ["schema_version", "user_version"] {
        let version = read["versions"][field]
            .as_i64()
            .ok_or_else(|| format!("no journal {field} in {read}"))?;
        versions.insert(field, version);
    }
    Ok(versions)
}

fn journal_step(writer: Writer, installation: &Installation, index: usize) -> Outcome<Value> {
    let steps = journal_steps(index);
    match writer {
        Writer::Python => {
            Ok(installation.python(FileKind::Journal, json!({"steps": steps}))?["results"].take())
        }
        Writer::Rust => rust_journal(&installation.data().journal_dir(), &steps),
    }
}

fn machine_spec(index: usize) -> Value {
    let display = json!({
        "screen": {"width": 2560, "height": 1440},
        "available": {"left": 0, "top": 25, "width": 2560, "height": 1415},
        "pixel_ratio": 2,
        "colour_depth": 24,
        "hdr": false,
        "refresh_rate": 120,
    });
    [
        json!({"display": null, "fonts": ["Noto Serif", "DejaVu Sans"], "logical_cores": 4, "time_zone": "UTC", "languages": ["en-US"]}),
        json!({"display": display, "fonts": ["Noto Serif", "DejaVu Sans", "Fira Mono"], "logical_cores": 8, "time_zone": "Europe/Paris", "languages": ["fr-FR", "en-US"]}),
        json!({"display": display, "fonts": ["DejaVu Sans"], "logical_cores": 8, "time_zone": "Europe/Berlin", "languages": ["de-DE"]}),
    ]
    .get(index)
    .cloned()
    .unwrap_or(Value::Null)
}

fn number(value: &Value, key: &str) -> Outcome<u64> {
    value[key]
        .as_u64()
        .ok_or_else(|| format!("no number {key} in {value}").into())
}

fn names(value: &Value, key: &str) -> Outcome<Vec<String>> {
    value[key]
        .as_array()
        .ok_or_else(|| format!("no list {key} in {value}"))?
        .iter()
        .map(|name| Ok(name.as_str().ok_or("not a name")?.to_owned()))
        .collect()
}

fn measured(spec: &Value) -> Outcome<MeasuredMachine> {
    let display = &spec["display"];
    let (screen, available) = (&display["screen"], &display["available"]);
    Ok(MeasuredMachine {
        display: if display.is_null() {
            None
        } else {
            Some(MeasuredDisplay {
                screen: Size::new(number(screen, "width")?, number(screen, "height")?)?,
                available: Area::new(
                    number(available, "left")?,
                    number(available, "top")?,
                    number(available, "width")?,
                    number(available, "height")?,
                )?,
                pixel_ratio: number(display, "pixel_ratio")?,
                colour_depth: ColourDepth::new(number(display, "colour_depth")?)?,
                hdr: display["hdr"].as_bool().ok_or("no hdr flag")?,
                refresh_rate: u32::try_from(number(display, "refresh_rate")?)?,
            })
        },
        fonts: names(spec, "fonts")?,
        logical_cores: u32::try_from(number(spec, "logical_cores")?)?,
        time_zone: text(spec, "time_zone")?.to_owned(),
        languages: names(spec, "languages")?,
    })
}

fn machine_step(writer: Writer, installation: &Installation, index: usize) -> Outcome<Value> {
    let spec = machine_spec(index);
    match writer {
        Writer::Python => installation.python(FileKind::MachineIdentity, json!({"measured": spec})),
        Writer::Rust => {
            reset_time_zone_path(Some(vec![repository().join("fixtures/machine/zoneinfo")]));
            let machine = measured(&spec)?;
            let mut setup =
                MachineSetup::new(installation.data().path(), Some(repository()), move || {
                    Ok(machine.clone())
                });
            let report = setup.apply()?;
            let previous = report
                .previous()
                .map(|identity| serde_json::from_slice::<Value>(&identity.encoded()))
                .transpose()?;
            Ok(json!({
                "previous": previous,
                "stored": fs::read_to_string(installation.data().machine_identity_path())?,
            }))
        }
    }
}

fn machine_versions(installation: &Installation) -> Outcome<Versions> {
    versions_in(
        &fs::read_to_string(installation.data().machine_identity_path())?,
        "version",
    )
}

struct Recorded(BTreeMap<String, String>);

impl Fetch for Recorded {
    fn fetch(&mut self, url: &str) -> Result<Vec<u8>, FetchError> {
        let name = self
            .0
            .get(url)
            .ok_or(FetchError::Refused { status: Some(404) })?;
        fs::read(repository().join("fixtures").join(name))
            .map_err(|_| FetchError::Refused { status: None })
    }
}

fn watch_responses(index: usize) -> BTreeMap<String, String> {
    match index {
        1 => BTreeMap::new(),
        _ => BTreeMap::from([(PRODUCT_DETAILS_URL.to_owned(), PRODUCT_DETAILS.to_owned())]),
    }
}

fn carried(stored: &Value) -> Outcome {
    let document: Value = serde_json::from_str(text(stored, "stored")?)?;
    let releases = document["releases"].as_array().ok_or("no releases list")?;
    assert!(
        !releases.is_empty(),
        "the watch carried no releases: {document}"
    );
    assert!(
        !document["releases_checked_at"].is_null(),
        "the watch lost its last check: {document}"
    );
    assert!(
        !document["releases_failed_at"].is_null(),
        "the watch hid its failed check: {document}"
    );
    Ok(())
}

fn watch_step(writer: Writer, installation: &Installation, index: usize) -> Outcome<Value> {
    let stored = watch_written(writer, installation, index)?;
    if index == 1 {
        carried(&stored)?;
    }
    Ok(stored)
}

fn watch_written(writer: Writer, installation: &Installation, index: usize) -> Outcome<Value> {
    let at = *WATCH_MOMENTS.get(index).ok_or("no moment for this watch")?;
    let responses = watch_responses(index);
    let data = installation.data().path();
    match writer {
        Writer::Python => installation.python(
            FileKind::SecurityWatch,
            json!({"line": ReleaseLine::Rapid.as_str(), "at": at, "responses": responses}),
        ),
        Writer::Rust => {
            run_watch(data, ReleaseLine::Rapid, &mut Recorded(responses), || {
                Instant::from_unix_micros(at)
            })?;
            Ok(json!({"stored": fs::read_to_string(watch_state_path(data))?}))
        }
    }
}

fn watch_versions(installation: &Installation) -> Outcome<Versions> {
    versions_in(
        &fs::read_to_string(watch_state_path(installation.data().path()))?,
        "format",
    )
}

fn mode(path: &Path) -> io::Result<u32> {
    Ok(fs::symlink_metadata(path)?.mode() & 0o7777)
}

fn modes(installation: &Installation) -> Outcome<Value> {
    let state = installation.data().tailnet_state_dir();
    [
        installation.data().path().to_owned(),
        state.clone(),
        state.join(TAILNET_STATE_FILE),
    ]
    .iter()
    .map(|path| Ok(json!(format!("{:o}", mode(path)?))))
    .collect()
}

fn tailnet_step(writer: Writer, installation: &Installation, index: usize) -> Outcome<Value> {
    let data = installation.data().path();
    let state = installation.data().tailnet_state_dir();
    let tailnet = installation
        .settings
        .tailnet()
        .ok_or("the installation names no tailnet helper")?;
    assert_eq!(state, tailnet.state_dir);
    let action = if index == 0 { "prepare" } else { "check" };
    match writer {
        Writer::Python => {
            let checked = installation.python(FileKind::TailnetState, json!({"action": action}))?;
            assert_eq!(
                json!(fs::canonicalize(&state)?),
                checked["checked"],
                "Python refused the tailnet state"
            );
            assert_eq!(
                json!(true),
                checked["configured"],
                "Python finds no tailnet state"
            );
        }
        Writer::Rust => {
            PrivateDir::ensure(data)?;
            if index == 0 {
                PrivateDir::ensure(&state)?.replace(TAILNET_STATE_FILE, b"{}")?;
            }
            PrivateDir::verify(&state)?.read(TAILNET_STATE_FILE)?;
        }
    }
    modes(installation)
}

fn no_versions(_: &Installation) -> Outcome<Versions> {
    Ok(Versions::new())
}

fn at(micros: i64) -> Wall {
    Wall::from_micros(micros)
}

fn listed<L: Layout>(store: &mut ArtifactStore<L>, now: i64) -> Outcome<Vec<ArtifactId>> {
    let mut ids: Vec<ArtifactId> = store
        .artifacts(at(now))?
        .into_iter()
        .map(|artifact| artifact.id)
        .collect();
    ids.sort();
    Ok(ids)
}

fn stored_modes(path: &Path, index: usize) -> Outcome {
    let mut files = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?.path();
        assert!(
            fs::symlink_metadata(&entry)?.is_file(),
            "{}",
            entry.display()
        );
        files.push((entry.clone(), mode(&entry)?));
    }
    if index < 2 {
        assert_eq!(0o700, mode(path)?, "{}", path.display());
        assert_eq!(index + 1, files.len(), "{files:?}");
        for (file, file_mode) in &files {
            assert_eq!(0o600, *file_mode, "{}", file.display());
        }
    } else {
        assert!(files.is_empty(), "the purged store keeps {files:?}");
    }
    Ok(())
}

fn artifact_step<L: Layout>(
    path: &Path,
    store: &str,
    part: Option<&str>,
    writer: Writer,
    installation: &Installation,
    index: usize,
) -> Outcome<Value> {
    let python = |steps: Value| {
        installation.python(
            FileKind::ArtifactStores,
            json!({"store": store, "steps": steps}),
        )
    };
    let observed = match (writer, index) {
        (Writer::Python, 0) => {
            python(json!([
                {"op": "open", "at": NOW},
                {"op": "write", "at": NOW, "name": part, "content": "first"},
            ]))?;
            Value::Null
        }
        (Writer::Python, 1) => {
            let results = python(json!([
                {"op": "open", "at": NOW + HOUR},
                {"op": "next-expiry", "at": NOW + HOUR},
                {"op": "write", "at": NOW + HOUR, "name": part, "content": "second"},
            ]))?;
            json!({"next_expiry": results[1]})
        }
        (Writer::Python, _) => {
            let results = python(json!([
                {"op": "open", "at": NOW + HOUR},
                {"op": "next-expiry", "at": NOW + HOUR},
                {"op": "expire", "at": NOW + DAY},
                {"op": "next-expiry", "at": NOW + DAY},
                {"op": "purge"},
            ]))?;
            json!({"next_expiry": [results[1], results[3]], "expired": results[2], "purged": results[4]})
        }
        (Writer::Rust, step) => {
            let name = L::name_from_part(part).ok_or("not a name for this store")?;
            let opened = if step == 0 { NOW } else { NOW + HOUR };
            let mut opened_store = ArtifactStore::<L>::open(path, at(opened))?;
            match step {
                0 => {
                    opened_store.write(b"first", ["a".repeat(32).parse()?], name, at(NOW))?;
                    Value::Null
                }
                1 => {
                    let found = listed(&mut opened_store, NOW + HOUR)?;
                    let next = opened_store.until_next_expiry(at(NOW + HOUR))?;
                    opened_store.write(
                        b"second",
                        ["b".repeat(32).parse()?],
                        name,
                        at(NOW + HOUR),
                    )?;
                    assert_eq!(1, found.len(), "Rust lists {found:?} in {}", path.display());
                    json!({"next_expiry": next.map(|left| left.as_secs_f64())})
                }
                _ => {
                    let first = opened_store.until_next_expiry(at(NOW + HOUR))?;
                    let expired = opened_store.expire(at(NOW + DAY))?;
                    let second = opened_store.until_next_expiry(at(NOW + DAY))?;
                    let purged = opened_store.purge()?;
                    json!({
                        "next_expiry": [first.map(|left| left.as_secs_f64()), second.map(|left| left.as_secs_f64())],
                        "expired": expired,
                        "purged": purged,
                    })
                }
            }
        }
    };
    stored_modes(path, index)?;
    Ok(observed)
}

fn artifacts_step(writer: Writer, installation: &Installation, index: usize) -> Outcome<Value> {
    let data = installation.data();
    Ok(json!([
        artifact_step::<Captures>(
            &data.capture_dir(),
            "captures",
            None,
            writer,
            installation,
            index
        )?,
        artifact_step::<Looks>(&data.look_dir(), "looks", None, writer, installation, index)?,
        artifact_step::<Downloads>(
            &data.download_dir(),
            "downloads",
            Some("statement-2026-03.csv"),
            writer,
            installation,
            index,
        )?,
    ]))
}

fn rust_claim(installation: &Installation) -> Result<Authority, ProfileGuardError> {
    Authority::claim(
        &installation.data().firefox_profile_dir(),
        &installation.runtime().firefox_profile_authority_path(),
        &SystemProbe::from_process_environment(),
    )
}

fn stored_authority(installation: &Installation) -> Outcome<String> {
    Ok(fs::read_to_string(
        installation.runtime().firefox_profile_authority_path(),
    )?)
}

fn pid_in(record: &str) -> Outcome<u64> {
    let document: Value = serde_json::from_str(record)?;
    document["pid"]
        .as_u64()
        .ok_or_else(|| format!("no pid in {record}").into())
}

fn without_owner(record: &str) -> Outcome<Value> {
    let mut document: Value = serde_json::from_str(record)?;
    let fields = document
        .as_object_mut()
        .ok_or("the record is not an object")?;
    fields.remove("pid");
    fields.remove("process_start");
    Ok(document)
}

#[test]
fn the_journal_continues_in_both_directions() {
    both_directions(FileKind::Journal, 3, journal_step, journal_versions).unwrap();
}

#[test]
fn the_machine_identity_continues_in_both_directions() {
    both_directions(FileKind::MachineIdentity, 3, machine_step, machine_versions).unwrap();
}

#[test]
fn the_security_watch_state_continues_in_both_directions() {
    both_directions(FileKind::SecurityWatch, 3, watch_step, watch_versions).unwrap();
}

#[test]
fn the_tailnet_state_keeps_its_modes_in_both_directions() {
    both_directions(FileKind::TailnetState, 3, tailnet_step, no_versions).unwrap();
}

#[test]
fn the_artifact_stores_continue_in_both_directions() {
    both_directions(FileKind::ArtifactStores, 3, artifacts_step, no_versions).unwrap();
}

#[test]
fn the_profile_authority_record_continues_in_both_directions() {
    let reference = Installation::new("profile-authority-python").unwrap();
    let written_by_python = reference
        .python(FileKind::ProfileAuthority, json!({}))
        .unwrap();
    let installation = Installation::new(FileKind::ProfileAuthority.name()).unwrap();
    let authority_path = installation.runtime().firefox_profile_authority_path();
    let python = |request: Value| {
        installation
            .python(FileKind::ProfileAuthority, request)
            .unwrap()
    };
    let rust_pid = u64::from(std::process::id());

    let taken_by_rust = rust_claim(&installation).unwrap();
    let written_by_rust = stored_authority(&installation).unwrap();
    no_newer_than_python(
        FileKind::ProfileAuthority,
        &versions_in(&written_by_rust, "version").unwrap(),
        &versions_in(text(&written_by_python, "stored").unwrap(), "version").unwrap(),
    )
    .unwrap();
    let while_rust_holds = python(json!({}));
    let after_rust_is_gone = python(json!({"gone_pid": rust_pid}));
    drop(taken_by_rust);
    let left_by_python = stored_authority(&installation).unwrap();
    let retaken_by_rust = rust_claim(&installation).unwrap();
    let written_again = stored_authority(&installation).unwrap();
    drop(retaken_by_rust);
    let released = !authority_path.exists();

    let (mut holder, held) = PythonHolder::start(
        &installation,
        FileKind::ProfileAuthority,
        json!({"hold": true}),
    )
    .unwrap();
    let held_record = stored_authority(&installation).unwrap();
    let refused_while_python_holds = matches!(
        rust_claim(&installation),
        Err(ProfileGuardError::ProfileInUse)
    );
    let untouched = stored_authority(&installation).unwrap();
    let holder_exit = holder.stop().unwrap();
    let taken_from_holder = rust_claim(&installation).unwrap();
    let written_after_holder = stored_authority(&installation).unwrap();
    drop(taken_from_holder);

    assert_eq!("claimed", written_by_python["outcome"]);
    assert_eq!(rust_pid, pid_in(&written_by_rust).unwrap());
    assert_eq!(PROFILE_IN_USE, while_rust_holds["outcome"]);
    assert_eq!(json!(written_by_rust), while_rust_holds["stored"]);
    assert_eq!("claimed", after_rust_is_gone["outcome"]);
    assert_eq!(
        json!(left_by_python),
        after_rust_is_gone["stored"],
        "Rust's lost claim removed the record Python took over"
    );
    assert_eq!(
        after_rust_is_gone["pid"],
        json!(pid_in(&left_by_python).unwrap())
    );
    assert_eq!(
        without_owner(&left_by_python).unwrap(),
        without_owner(&written_by_rust).unwrap()
    );
    assert_eq!(rust_pid, pid_in(&written_again).unwrap());
    assert!(released, "Rust kept the record it released");
    assert_eq!("claimed", held["outcome"]);
    assert_eq!(json!(held_record), held["stored"]);
    assert_eq!(held["pid"], json!(pid_in(&held_record).unwrap()));
    assert!(
        refused_while_python_holds,
        "Rust claimed a profile a live Python holder owns"
    );
    assert_eq!(held_record, untouched);
    assert!(holder_exit.success(), "{holder_exit}");
    assert_eq!(rust_pid, pid_in(&written_after_holder).unwrap());
    assert!(!authority_path.exists());
}

#[test]
fn the_kinds_are_every_entry_python_writes_in_the_installation() {
    let installation = Installation::new("inventory").unwrap();
    journal_step(Writer::Python, &installation, 0).unwrap();
    machine_step(Writer::Python, &installation, 0).unwrap();
    watch_step(Writer::Python, &installation, 0).unwrap();
    installation
        .python(FileKind::ProfileAuthority, json!({}))
        .unwrap();
    tailnet_step(Writer::Python, &installation, 0).unwrap();
    artifacts_step(Writer::Python, &installation, 0).unwrap();
    let data = installation.data().path().to_owned();
    let runtime = installation.runtime().path().to_owned();
    let entries = |path: &Path| -> BTreeSet<PathBuf> {
        fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    };
    let under = |root: &Path, paths: &[PathBuf]| -> BTreeSet<PathBuf> {
        paths
            .iter()
            .filter_map(|path| {
                let first = path.strip_prefix(root).ok()?.components().next()?;
                Some(root.join(first))
            })
            .collect()
    };
    let directories: Vec<PathBuf> = FileKind::ALL
        .into_iter()
        .flat_map(|kind| kind.directories(&installation))
        .collect();
    let files: Vec<PathBuf> = FileKind::ALL
        .into_iter()
        .flat_map(|kind| kind.files(&installation))
        .collect();
    let named: Vec<PathBuf> = directories.iter().chain(&files).cloned().collect();

    assert_eq!(under(&data, &named), entries(&data));
    assert_eq!(under(&runtime, &named), entries(&runtime));
    for directory in &directories {
        assert!(
            fs::symlink_metadata(directory).unwrap().is_dir(),
            "{}",
            directory.display()
        );
    }
    for file in &files {
        assert!(
            fs::symlink_metadata(file).unwrap().is_file(),
            "{}",
            file.display()
        );
    }
    assert_eq!(
        identity_path(&data),
        installation.data().machine_identity_path()
    );
}
