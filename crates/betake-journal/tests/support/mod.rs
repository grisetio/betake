use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use betake_journal::{
    Addon, Browser, BrowserBuild, BrowserMode, BrowserPhase, Capture, CapturePhase, Cell,
    ChallengeOutcome, Conclusion, Context, Credential, CredentialAction, DATABASE_NAME, Day,
    DiagnosticStage, DriverFailure, ErrorCode, Event, EventOutcome, FlagName, HandoffPhase, Hint,
    IdentityDigest, IdentityField, Invalid, Journal, JournalError, Kind, LaunchConfiguration,
    LaunchId, MachineIdentity, Match, NonNegative, Operation, OwnershipKind, PageClass, PageLoad,
    PageLoadParts, PageLoadReport, Query, QueryLimit, QueryPage, RecoveryTag, Reference,
    ReportDays, ReportRow, Request, RequestOperation, RequestPhase, RequestStage, RequestUsage,
    ResultFlag, ResultFlags, RetentionPolicy, RuleName, SanitizedCause, Scope, Sequence, Site,
    SiteBreaker, SkillHash, StateValue, TabPseudonym, Timestamp, UNKNOWN_LAUNCH_CONFIG, UsageCount,
    UsageTable, Uuid, Value, Vendor, WarningKind, WorkspaceId,
};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value as Json, json};

pub const NOW: i64 = 1_767_323_045_000_000;
const DIRECTORY: &str = "journal";
const PRAGMAS: [&str; 6] = [
    "user_version",
    "application_id",
    "journal_mode",
    "page_size",
    "auto_vacuum",
    "encoding",
];

pub fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn fixtures() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(repository().join("fixtures/journal"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name != "vocabulary.json")
        })
        .collect();
    paths.sort();
    paths
}

pub fn read_fixture(path: &Path) -> (Vec<Json>, Vec<Json>) {
    let document: Json = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let list = |key: &str| document[key].as_array().unwrap().clone();
    (list("steps"), list("results"))
}

pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Scratch {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "betake-journal-{}-{}-{name}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = make_writable(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_writable(path: &Path) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        for entry in fs::read_dir(path)? {
            make_writable(&entry?.path())?;
        }
    }
    Ok(())
}

enum Failure {
    Invalid,
    Journal(JournalError),
}

impl From<Invalid> for Failure {
    fn from(_: Invalid) -> Failure {
        Failure::Invalid
    }
}

impl From<JournalError> for Failure {
    fn from(error: JournalError) -> Failure {
        if let JournalError::Invalid(_) = error {
            Failure::Invalid
        } else {
            Failure::Journal(error)
        }
    }
}

type Outcome<T> = Result<T, Failure>;

fn present(spec: &Json, key: &str) -> Option<Json> {
    spec.get(key).filter(|value| !value.is_null()).cloned()
}

fn integer(value: &Json) -> Outcome<i64> {
    match value {
        Json::Number(number) => number.as_i64().ok_or(Failure::Invalid),
        Json::Null | Json::Bool(_) | Json::String(_) | Json::Array(_) | Json::Object(_) => {
            Err(Failure::Invalid)
        }
    }
}

fn text(value: &Json) -> Outcome<&str> {
    value.as_str().ok_or(Failure::Invalid)
}

fn boolean(value: &Json) -> Outcome<bool> {
    value.as_bool().ok_or(Failure::Invalid)
}

fn optional<T>(spec: &Json, key: &str, read: impl Fn(&Json) -> Outcome<T>) -> Outcome<Option<T>> {
    present(spec, key).map(|value| read(&value)).transpose()
}

fn required<'a>(spec: &'a Json, key: &str) -> Outcome<&'a Json> {
    spec.get(key).ok_or(Failure::Invalid)
}

fn named<T>(parse: fn(&str) -> Option<T>) -> impl Fn(&Json) -> Outcome<T> {
    move |value| parse(text(value)?).ok_or(Failure::Invalid)
}

fn checked<T>(make: fn(&str) -> Result<T, Invalid>) -> impl Fn(&Json) -> Outcome<T> {
    move |value| Ok(make(text(value)?)?)
}

fn uuid(value: &Json) -> Outcome<Uuid> {
    Uuid::parse(text(value)?).ok_or(Failure::Invalid)
}

fn list<T>(spec: &Json, key: &str, read: impl Fn(&Json) -> Outcome<T>) -> Outcome<Vec<T>> {
    match present(spec, key) {
        None => Ok(Vec::new()),
        Some(Json::Array(items)) => items.iter().map(read).collect(),
        Some(_) => Err(Failure::Invalid),
    }
}

fn non_negative(name: &'static str) -> impl Fn(&Json) -> Outcome<NonNegative> {
    move |value| Ok(NonNegative::new(integer(value)?, name)?)
}

fn build_context(spec: &Json) -> Outcome<Context> {
    Ok(Context {
        broker: uuid(required(spec, "broker")?)?,
        scope: match optional(spec, "scope", checked(WorkspaceId::new))? {
            None => Scope::System,
            Some(workspace) => Scope::Workspace(workspace),
        },
        trace: optional(spec, "trace", uuid)?,
        generation: optional(spec, "generation", non_negative("browser generation"))?,
    })
}

fn build_usage(spec: &Json) -> Outcome<RequestUsage> {
    let reference = match (present(spec, "ref_origin"), present(spec, "ref_age")) {
        (None, None) => None,
        (Some(origin), Some(age)) => Some(Reference {
            origin: Operation::new(text(&origin)?)?,
            age: non_negative("ref age")(&age)?,
        }),
        (Some(_), None) | (None, Some(_)) => return Err(Failure::Invalid),
    };
    let flags = list(spec, "flags", named(ResultFlag::parse))?;
    let late = list(spec, "late_download_after", |value| {
        let action = text(value)?;
        if action.is_empty() {
            Ok(None)
        } else {
            Ok(Some(Operation::new(action)?))
        }
    })?;
    Ok(RequestUsage {
        tab: optional(spec, "tab", checked(TabPseudonym::new))?,
        reference,
        flags: ResultFlags::new(&flags)?,
        late_download_after: late,
        hint: Hint::new(list(spec, "hint", checked(RecoveryTag::new))?)?,
        followed_hint: optional(spec, "followed_hint", boolean)?,
        gap_ms: optional(spec, "gap_ms", non_negative("command gap"))?,
        stderr_discarded: optional(spec, "stderr_discarded", boolean)?,
        skill_hash: optional(spec, "skill_hash", checked(SkillHash::new))?,
    })
}

fn conclusion(spec: &Json, outcome: Option<EventOutcome>) -> Outcome<Conclusion> {
    let error_code = optional(spec, "error_code", checked(ErrorCode::new))?;
    Ok(Conclusion::new(
        outcome.ok_or(Failure::Invalid)?,
        error_code,
    )?)
}

fn build_kind(spec: &Json) -> Outcome<Kind> {
    let field = |key: &str| required(spec, key);
    Ok(match text(field("event")?)? {
        "request" => {
            let outcome = optional(spec, "outcome", named(EventOutcome::parse))?;
            let error_code = optional(spec, "error_code", checked(ErrorCode::new))?;
            let conclusion = match (outcome, error_code) {
                (Some(outcome), error_code) => Some((outcome, error_code)),
                (None, None) => None,
                (None, Some(_)) => return Err(Failure::Invalid),
            };
            Kind::Request(Request {
                operation: checked(RequestOperation::new)(field("operation")?)?,
                stage: RequestStage::new(
                    named(RequestPhase::parse)(field("phase")?)?,
                    conclusion,
                    optional(spec, "queue_duration_us", non_negative("queue duration"))?,
                    optional(
                        spec,
                        "execution_duration_us",
                        non_negative("execution duration"),
                    )?,
                    optional(spec, "usage", build_usage)?,
                )?,
            })
        }
        "driver_failure" => Kind::DriverFailure(DriverFailure {
            operation: checked(Operation::new)(field("operation")?)?,
            stage: named(DiagnosticStage::parse)(field("stage")?)?,
            cause: named(SanitizedCause::parse)(field("cause")?)?,
        }),
        "broker" => Kind::Broker(named(betake_journal::BrokerPhase::parse)(field("phase")?)?),
        "browser" => {
            let outcome = optional(spec, "outcome", named(EventOutcome::parse))?
                .unwrap_or(EventOutcome::Succeeded);
            Kind::Browser(Browser::new(
                named(BrowserPhase::parse)(field("phase")?)?,
                conclusion(spec, Some(outcome))?,
                optional(spec, "previous_state", named(StateValue::parse))?,
            )?)
        }
        "handoff" => Kind::Handoff(named(HandoffPhase::parse)(field("phase")?)?),
        "ownership" => Kind::Ownership(named(OwnershipKind::parse)(field("kind")?)?),
        "credential" => Kind::Credential(Credential {
            action: named(CredentialAction::parse)(field("action")?)?,
            conclusion: conclusion(spec, Some(named(EventOutcome::parse)(field("outcome")?)?))?,
        }),
        "warning" => Kind::Warning(named(WarningKind::parse)(field("kind")?)?),
        "retention" => Kind::Retention(non_negative("pruned record count")(field(
            "pruned_records",
        )?)?),
        "capture" => Kind::Capture(Capture::new(
            named(CapturePhase::parse)(field("phase")?)?,
            checked(Operation::new)(field("operation")?)?,
            optional(spec, "artifact_id", uuid)?,
        )?),
        "page_load" => {
            let matched = match (present(spec, "vendor"), present(spec, "rule")) {
                (None, None) => None,
                (Some(vendor), Some(rule)) => Some(Match {
                    vendor: Vendor::new(text(&vendor)?)?,
                    rule: RuleName::new(text(&rule)?)?,
                }),
                (Some(_), None) | (None, Some(_)) => return Err(Failure::Invalid),
            };
            let launch_config = optional(spec, "launch_config", checked(LaunchId::new))?;
            Kind::PageLoad(PageLoad::new(PageLoadParts {
                site: optional(spec, "site", checked(Site::new))?.ok_or(Failure::Invalid)?,
                page_class: named(PageClass::parse)(field("page_class")?)?,
                matched,
                http_status: optional(spec, "http_status", integer)?,
                flags: list(spec, "flags", checked(FlagName::new))?,
                launch_config: match launch_config {
                    Some(launch) => launch,
                    None => LaunchId::new(UNKNOWN_LAUNCH_CONFIG)?,
                },
                challenge_outcome: optional(
                    spec,
                    "challenge_outcome",
                    named(ChallengeOutcome::parse),
                )?,
            })?)
        }
        "launch" => {
            let configuration = field("configuration")?;
            Kind::Launch(LaunchConfiguration {
                browser_mode: named(BrowserMode::parse)(required(configuration, "browser_mode")?)?,
                browser_build: checked(BrowserBuild::new)(required(
                    configuration,
                    "browser_build",
                )?)?,
                addons: list(configuration, "addons", checked(Addon::new))?,
                identity_digest: checked(IdentityDigest::new)(required(
                    configuration,
                    "identity_digest",
                )?)?,
            })
        }
        "machine_identity" => Kind::MachineIdentity(MachineIdentity {
            field: named(IdentityField::parse)(field("field")?)?,
            old: optional(spec, "old", |value| text(value).map(str::to_owned))?,
            new: text(field("new")?)?.to_owned(),
        }),
        other => panic!("unknown event kind {other}"),
    })
}

fn build_event(spec: &Json) -> Outcome<Event> {
    let context = build_context(required(spec, "context")?)?;
    Ok(Event::new(context, build_kind(spec)?)?)
}

fn build_count(spec: &Json) -> Outcome<UsageCount> {
    let keys = list(spec, "keys", |value| text(value).map(str::to_owned))?;
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    Ok(UsageCount::new(
        named(UsageTable::parse)(required(spec, "table")?)?,
        &keys,
        text(required(spec, "betake_version")?)?,
        text(required(spec, "skill_hash")?)?,
    )?)
}

fn value_json(value: &Value) -> Json {
    match value {
        Value::Integer(integer) => json!(integer),
        Value::Text(text) => json!(text),
    }
}

fn cell_json(cell: &Cell) -> Json {
    match cell {
        Cell::Null => Json::Null,
        Cell::Integer(integer) => json!(integer),
        Cell::Real(real) => json!(real),
        Cell::Text(text) => json!(text),
        Cell::Blob(_) => panic!("Python cannot render a blob here"),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn dumped_cell(value: ValueRef<'_>) -> Json {
    match value {
        ValueRef::Null => Json::Null,
        ValueRef::Integer(integer) => json!(integer),
        ValueRef::Real(real) => json!({"real": hex(&real.to_be_bytes())}),
        ValueRef::Text(text) => json!(std::str::from_utf8(text).unwrap()),
        ValueRef::Blob(blob) => json!({"blob": hex(blob)}),
    }
}

fn rows_json(rows: &[ReportRow]) -> Json {
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|(name, cell)| json!([name, cell_json(cell)]))
                .collect::<Json>()
        })
        .collect()
}

fn query_json(page: &QueryPage) -> Json {
    json!({
        "records": page.records.iter().map(|record| {
            record.projection().iter().map(|(name, value)| json!([name, value_json(value)])).collect::<Json>()
        }).collect::<Json>(),
        "retained_range": [page.retained_range.oldest_sequence, page.retained_range.newest_sequence],
        "size": page.approximate_size_bytes,
        "pruning_occurred": page.pruning_occurred,
        "health": page.health.as_str(),
    })
}

fn page_load_json(report: &PageLoadReport) -> Json {
    let rows: Vec<Json> = report
        .rows
        .iter()
        .map(|row| {
            let mut rendered = vec![json!(["site", row.site])];
            if let Some(launch) = &row.launch_config {
                rendered.push(json!(["launch", launch]));
            }
            let classes: Vec<Json> = row
                .classes
                .iter()
                .filter(|(_, count)| *count != 0)
                .map(|(page_class, count)| json!([page_class.as_str(), count]))
                .collect();
            let vendors: Vec<Json> = row
                .vendors
                .iter()
                .map(|(vendor, count)| json!([vendor, count]))
                .collect();
            rendered.extend([
                json!(["loads", row.loads]),
                json!(["flagged", row.flagged()]),
                json!(["classes", classes]),
                json!(["vendors", vendors]),
            ]);
            Json::Array(rendered)
        })
        .collect();
    json!({
        "days": report.days.get(),
        "rows": rows,
        "launches": report.launches.iter().map(|launch| json!([
            launch.config_id(),
            launch.browser_mode.as_str(),
            launch.browser_build,
            launch.addons,
            launch.identity_digest,
        ])).collect::<Json>(),
        "pacing": report.pacing.iter().map(|row| json!([row.site, row.waits, row.wait_ms])).collect::<Json>(),
    })
}

fn dump(database: &Path) -> Json {
    let connection = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )
    .unwrap();
    let pragmas: Vec<Json> = PRAGMAS
        .iter()
        .map(|name| {
            let value = connection
                .query_row(&format!("PRAGMA {name}"), [], |row| {
                    Ok(dumped_cell(row.get_ref(0)?))
                })
                .unwrap();
            json!([name, value])
        })
        .collect();
    let select = |sql: &str| -> Vec<Vec<Json>> {
        let mut statement = connection.prepare(sql).unwrap();
        let width = statement.column_count();
        statement
            .query_map([], |row| {
                (0..width)
                    .map(|index| row.get_ref(index).map(dumped_cell))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    let schema = select("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name");
    let tables: Vec<Json> =
        select("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .into_iter()
            .map(|row| {
                let name = row[0].as_str().unwrap().to_owned();
                let columns: Vec<Json> = select(&format!("PRAGMA table_info(\"{name}\")"))
                    .into_iter()
                    .map(|column| column[1].clone())
                    .collect();
                let order = (1..=columns.len())
                    .map(|index| index.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                let rows = select(&format!("SELECT * FROM \"{name}\" ORDER BY {order}"));
                json!({"name": name, "columns": columns, "rows": rows})
            })
            .collect();
    connection.close().unwrap();
    json!({"pragmas": pragmas, "schema": schema, "tables": tables})
}

fn mode(text: &str) -> u32 {
    u32::from_str_radix(text, 8).unwrap()
}

fn from_hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(text.get(index..index + 2).unwrap(), 16).unwrap())
        .collect()
}

pub struct Runner {
    root: PathBuf,
    journal: Option<Journal>,
    now: Timestamp,
}

impl Runner {
    pub fn new(root: &Path) -> Runner {
        Runner {
            root: root.to_owned(),
            journal: None,
            now: Timestamp::from_unix_micros(NOW).unwrap(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn opened(&mut self) -> &mut Journal {
        self.journal
            .as_mut()
            .expect("the script uses a journal it has not opened")
    }

    pub fn run(&mut self, step: &Json) -> Json {
        if let Some(now) = step.get("now") {
            self.now = Timestamp::from_unix_micros(now.as_i64().unwrap()).unwrap();
        }
        match self.perform(step) {
            Ok(result) => result,
            Err(Failure::Invalid) => json!({"error": "invalid"}),
            Err(Failure::Journal(error)) => {
                json!({"error": "journal", "message": error.to_string()})
            }
        }
    }

    pub fn finish(self) {
        assert!(
            self.journal.is_none(),
            "a script segment must end with its journal closed"
        );
    }

    fn perform(&mut self, step: &Json) -> Outcome<Json> {
        let field = |key: &str| required(step, key);
        let ok = json!({"ok": true});
        match step["do"].as_str().unwrap() {
            "open" => {
                assert!(self.journal.is_none(), "the script opens a journal twice");
                let retention = match present(step, "retention") {
                    None => RetentionPolicy::default(),
                    Some(retention) => RetentionPolicy::new(
                        integer(&retention["max_age_us"])?,
                        integer(&retention["max_bytes"])?,
                    )?,
                };
                self.journal = Some(Journal::open(&self.path(DIRECTORY), self.now, retention)?);
                Ok(ok)
            }
            "close" => match self.journal.take() {
                None => Ok(json!({"closed": false})),
                Some(journal) => {
                    journal.close();
                    Ok(ok)
                }
            },
            "append" => {
                let event = build_event(field("event")?)?;
                let counts = list(step, "usage", build_count)?;
                let now = self.now;
                let record = self.opened().append(&event, &counts, now)?;
                Ok(json!({"sequence": record.sequence}))
            }
            "query" => {
                let query = Query {
                    limit: match optional(step, "limit", integer)? {
                        None => QueryLimit::default(),
                        Some(limit) => QueryLimit::new(limit)?,
                    },
                    before_sequence: optional(step, "before_sequence", |value| {
                        Ok(Sequence::new(integer(value)?)?)
                    })?,
                    since: optional(step, "since_us", |value| {
                        Ok(Timestamp::from_unix_micros(integer(value)?).unwrap())
                    })?,
                    operation: optional(step, "operation", checked(Operation::new))?,
                    failed_only: optional(step, "failed_only", boolean)?.unwrap_or(false),
                    trace_id: optional(step, "trace_id", uuid)?,
                };
                let workspace = checked(WorkspaceId::new)(field("workspace")?)?;
                Ok(query_json(&self.opened().query(&workspace, &query)?))
            }
            "health" => {
                let health = self.opened().health()?;
                Ok(json!({
                    "state": health.state.as_str(),
                    "retained_range": [health.retained_range.oldest_sequence, health.retained_range.newest_sequence],
                    "size": health.approximate_size_bytes,
                    "pruning_occurred": health.pruning_occurred,
                }))
            }
            "usage_report" => {
                let days = ReportDays::new(integer(field("days")?)?)?;
                let now = self.now;
                let report = self.opened().usage_report(days, now)?;
                Ok(json!({
                    "days": report.days.get(),
                    "sections": report.sections.iter().map(|(section, rows)| json!([section.as_str(), rows_json(rows)])).collect::<Json>(),
                }))
            }
            "page_load_report" => {
                let days = ReportDays::new(integer(field("days")?)?)?;
                let split = step
                    .get("split_by_launch")
                    .and_then(Json::as_bool)
                    .unwrap_or(false);
                let now = self.now;
                Ok(page_load_json(
                    &self.opened().page_load_report(days, split, now)?,
                ))
            }
            "exportable_rollups" => {
                let day = Day::parse(text(field("day")?)?)?;
                let rollups = self.opened().exportable_rollups(day)?;
                Ok(json!({
                    "tables": rollups.iter().map(|(table, rows)| json!([table.as_str(), rows_json(rows)])).collect::<Json>(),
                }))
            }
            "breaker_states" => Ok(json!({
                "breakers": self.opened().breaker_states()?.iter().map(|breaker| json!([breaker.site, breaker.level, breaker.reopens_at])).collect::<Json>(),
            })),
            "save_breaker" => {
                let breaker = SiteBreaker {
                    site: text(field("site")?)?.to_owned(),
                    level: integer(field("level")?)?,
                    reopens_at: integer(field("reopens_at")?)?,
                };
                self.opened().save_breaker(&breaker)?;
                Ok(ok)
            }
            "record_pacing_wait" => {
                let site = text(field("site")?)?.to_owned();
                let wait_ms = integer(field("wait_ms")?)?;
                let now = self.now;
                self.opened().record_pacing_wait(&site, wait_ms, now)?;
                Ok(ok)
            }
            "sql" => Ok(self.sql(field("statements")?.as_array().unwrap())),
            "dump" => Ok(dump(&self.path(DIRECTORY).join(DATABASE_NAME))),
            "modes" => Ok(json!({
                "modes": field("paths")?.as_array().unwrap().iter().map(|name| {
                    let name = name.as_str().unwrap();
                    match fs::symlink_metadata(self.path(name)) {
                        Ok(metadata) => json!([name, format!("0o{:o}", metadata.permissions().mode() & 0o7777)]),
                        Err(_) => json!([name, null]),
                    }
                }).collect::<Json>(),
            })),
            "mkdir" => {
                let path = self.path(text(field("path")?)?);
                let mode = mode(text(field("mode")?)?);
                fs::DirBuilder::new().mode(mode).create(&path).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
                Ok(ok)
            }
            "write_file" => {
                let path = self.path(text(field("path")?)?);
                fs::write(&path, from_hex(text(field("hex")?)?)).unwrap();
                fs::set_permissions(
                    &path,
                    fs::Permissions::from_mode(mode(text(field("mode")?)?)),
                )
                .unwrap();
                Ok(ok)
            }
            "chmod" => {
                let path = self.path(text(field("path")?)?);
                fs::set_permissions(
                    &path,
                    fs::Permissions::from_mode(mode(text(field("mode")?)?)),
                )
                .unwrap();
                Ok(ok)
            }
            "remove" => {
                let path = self.path(text(field("path")?)?);
                if fs::symlink_metadata(&path).unwrap().is_dir() {
                    fs::remove_dir(&path).unwrap();
                } else {
                    fs::remove_file(&path).unwrap();
                }
                Ok(ok)
            }
            "symlink" => {
                symlink(
                    self.path(text(field("target")?)?),
                    self.path(text(field("path")?)?),
                )
                .unwrap();
                Ok(ok)
            }
            other => panic!("unknown step {other}"),
        }
    }

    fn sql(&self, statements: &[Json]) -> Json {
        let connection = Connection::open_with_flags(
            self.path(DIRECTORY).join(DATABASE_NAME),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )
        .unwrap();
        connection
            .busy_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let executed = statements.iter().try_for_each(|statement| {
            let mut prepared = connection.prepare(statement.as_str().unwrap())?;
            let mut rows = prepared.raw_query();
            rows.next().map(drop)
        });
        let _ = connection.close();
        match executed {
            Ok(()) => json!({"ok": true}),
            Err(rusqlite::Error::SqliteFailure(_, Some(message))) => {
                json!({"error": "sqlite", "message": message})
            }
            Err(error) => json!({"error": "sqlite", "message": error.to_string()}),
        }
    }
}

pub fn run(steps: &[Json], root: &Path) -> Vec<Json> {
    let mut runner = Runner::new(root);
    let results = steps.iter().map(|step| runner.run(step)).collect();
    runner.finish();
    results
}

pub fn differences(name: &str, expected: &[Json], actual: &[Json], steps: &[Json]) -> Vec<String> {
    let mut found: Vec<String> = expected
        .iter()
        .zip(actual)
        .zip(steps)
        .enumerate()
        .filter(|(_, ((expected, actual), _))| expected != actual)
        .map(|(index, ((expected, actual), step))| {
            format!("{name} step {index} {step}\n  python: {expected}\n  rust:   {actual}")
        })
        .collect();
    if expected.len() != actual.len() {
        found.push(format!(
            "{name}: {} results, expected {}",
            actual.len(),
            expected.len()
        ));
    }
    found
}

pub struct Python {
    child: std::process::Child,
    output: BufReader<std::process::ChildStdout>,
}

impl Python {
    pub fn start() -> Python {
        let root = repository();
        let mut child = Command::new("python")
            .args(["-m", "tests.journal_scripts"])
            .current_dir(&root)
            .env("PYTHONPATH", root.join("src"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the cross-continuation test runs the Python journal through python on PATH");
        let output = BufReader::new(child.stdout.take().unwrap());
        Python { child, output }
    }

    pub fn run(
        &mut self,
        fixture: &std::path::Path,
        root: &std::path::Path,
        start: usize,
        stop: usize,
    ) -> Vec<Json> {
        let request = json!({"fixture": fixture, "root": root, "start": start, "stop": stop});
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }
}

impl Drop for Python {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}
