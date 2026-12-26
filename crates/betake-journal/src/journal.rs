use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params_from_iter};

use crate::cell::{Cell, Value};
use crate::error::{Invalid, JournalError};
use crate::event::{Context, Event, Kind, Record, Row, Scope, config_id};
use crate::schema;
use crate::storage::{self, Paths};
use crate::text::{NonNegative, Operation, Uuid, WorkspaceId};
use crate::time::{Day, Timestamp};
use crate::usage::{ROLLUPS, Rollup, UsageCount, holds};
use crate::vocabulary::{BrowserMode, HealthState, PageClass, UsageSection, UsageTable};

pub const MAX_QUERY_RECORDS: i64 = 1_000;
pub const MAX_REPORT_DAYS: i64 = 3_660;
pub const USAGE_REPORT_ROWS: i64 = 20;
const MICROS_PER_DAY: i64 = 86_400_000_000;
const DEFAULT_MAX_AGE_DAYS: i64 = 30;
const DEFAULT_MAX_BYTES: i64 = 100 * 1024 * 1024;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const DELETE_EXPIRED: &str =
    "DELETE FROM journal_events WHERE timestamp_us < ? RETURNING record_bytes";
const SUM_STORED_BYTES: &str = "SELECT COALESCE(SUM(record_bytes), 0) FROM journal_events";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetentionPolicy {
    max_age_micros: i64,
    max_bytes: i64,
}

impl RetentionPolicy {
    pub fn new(max_age_micros: i64, max_bytes: i64) -> Result<RetentionPolicy, Invalid> {
        if max_age_micros <= 0 || max_bytes <= 0 {
            return Err(Invalid::Retention);
        }
        Ok(RetentionPolicy {
            max_age_micros,
            max_bytes,
        })
    }
}

impl Default for RetentionPolicy {
    fn default() -> RetentionPolicy {
        RetentionPolicy {
            max_age_micros: DEFAULT_MAX_AGE_DAYS * MICROS_PER_DAY,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryLimit(i64);

impl QueryLimit {
    pub fn new(limit: i64) -> Result<QueryLimit, Invalid> {
        if (1..=MAX_QUERY_RECORDS).contains(&limit) {
            Ok(QueryLimit(limit))
        } else {
            Err(Invalid::Limit)
        }
    }
}

impl Default for QueryLimit {
    fn default() -> QueryLimit {
        QueryLimit(100)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sequence(i64);

impl Sequence {
    pub fn new(sequence: i64) -> Result<Sequence, Invalid> {
        NonNegative::new(sequence, "before sequence")?;
        if sequence == 0 {
            return Err(Invalid::Sequence);
        }
        Ok(Sequence(sequence))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub limit: QueryLimit,
    pub before_sequence: Option<Sequence>,
    pub since: Option<Timestamp>,
    pub operation: Option<Operation>,
    pub failed_only: bool,
    pub trace_id: Option<Uuid>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportDays(i64);

impl ReportDays {
    pub fn new(days: i64) -> Result<ReportDays, Invalid> {
        if (1..=MAX_REPORT_DAYS).contains(&days) {
            Ok(ReportDays(days))
        } else {
            Err(Invalid::ReportDays)
        }
    }

    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetainedRange {
    pub oldest_sequence: Option<i64>,
    pub newest_sequence: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Health {
    pub state: HealthState,
    pub retained_range: RetainedRange,
    pub approximate_size_bytes: i64,
    pub pruning_occurred: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryPage {
    pub records: Vec<Record>,
    pub retained_range: RetainedRange,
    pub approximate_size_bytes: i64,
    pub pruning_occurred: bool,
    pub health: HealthState,
}

pub type ReportRow = Vec<(&'static str, Cell)>;

#[derive(Clone, Debug, PartialEq)]
pub struct UsageReport {
    pub days: ReportDays,
    pub sections: Vec<(UsageSection, Vec<ReportRow>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageLoadRow {
    pub site: String,
    pub launch_config: Option<String>,
    pub loads: i64,
    pub classes: Vec<(PageClass, i64)>,
    pub vendors: Vec<(String, i64)>,
}

impl PageLoadRow {
    #[must_use]
    pub fn flagged(&self) -> i64 {
        self.classes
            .iter()
            .filter(|(page_class, _)| page_class.is_scored())
            .map(|(_, count)| count)
            .sum()
    }

    #[must_use]
    pub fn non_ok_rate(&self) -> f64 {
        self.flagged() as f64 / self.loads as f64
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PacingRow {
    pub site: String,
    pub waits: i64,
    pub wait_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportedLaunch {
    pub browser_mode: BrowserMode,
    pub browser_build: String,
    pub addons: Vec<String>,
    pub identity_digest: String,
}

impl ReportedLaunch {
    #[must_use]
    pub fn config_id(&self) -> String {
        config_id(
            self.browser_mode,
            &self.browser_build,
            self.addons.iter().map(String::as_str),
            &self.identity_digest,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageLoadReport {
    pub days: ReportDays,
    pub rows: Vec<PageLoadRow>,
    pub launches: Vec<ReportedLaunch>,
    pub pacing: Vec<PacingRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteBreaker {
    pub site: String,
    pub level: i64,
    pub reopens_at: i64,
}

pub type ExportedRollups = Vec<(UsageTable, Vec<ReportRow>)>;

struct UsageView {
    section: UsageSection,
    table: UsageTable,
    keys: &'static [&'static str],
    filter: &'static str,
    order: &'static str,
}

const USAGE_VIEWS: [UsageView; 9] = [
    UsageView {
        section: UsageSection::Loops,
        table: UsageTable::Loops,
        keys: &["kind", "error_code"],
        filter: "",
        order: "",
    },
    UsageView {
        section: UsageSection::AfterError,
        table: UsageTable::AfterError,
        keys: &[
            "operation",
            "error_code",
            "next_operation",
            "next_outcome",
            "next_error_code",
            "hint_followed",
        ],
        filter: "",
        order: "",
    },
    UsageView {
        section: UsageSection::Recovery,
        table: UsageTable::Recovery,
        keys: &["kind", "error_code", "tries", "recovered_by", "preceded_by"],
        filter: "",
        order: "",
    },
    UsageView {
        section: UsageSection::Flags,
        table: UsageTable::Flags,
        keys: &["operation", "flag"],
        filter: "",
        order: "flag = 'late_download' DESC, ",
    },
    UsageView {
        section: UsageSection::Handoff,
        table: UsageTable::Handoff,
        keys: &["first_action", "gap", "refused"],
        filter: "",
        order: "",
    },
    UsageView {
        section: UsageSection::Refs,
        table: UsageTable::Refs,
        keys: &[
            "operation",
            "ref_origin",
            "ref_age",
            "outcome",
            "error_code",
        ],
        filter: "",
        order: "",
    },
    UsageView {
        section: UsageSection::Sites,
        table: UsageTable::Sites,
        keys: &["site", "operation", "outcome", "error_code"],
        filter: " AND outcome != 'succeeded'",
        order: "",
    },
    UsageView {
        section: UsageSection::Gaps,
        table: UsageTable::Commands,
        keys: &["gap", "stderr_discarded"],
        filter: "",
        order: "",
    },
    UsageView {
        section: UsageSection::Skills,
        table: UsageTable::Commands,
        keys: &["betake_version", "skill_hash"],
        filter: "",
        order: "",
    },
];

enum Abort {
    Invalid(Invalid),
    Failed,
}

impl From<rusqlite::Error> for Abort {
    fn from(_: rusqlite::Error) -> Abort {
        Abort::Failed
    }
}

impl From<JournalError> for Abort {
    fn from(_: JournalError) -> Abort {
        Abort::Failed
    }
}

struct Unreadable;

impl From<rusqlite::Error> for Unreadable {
    fn from(_: rusqlite::Error) -> Unreadable {
        Unreadable
    }
}

impl From<Invalid> for Unreadable {
    fn from(_: Invalid) -> Unreadable {
        Unreadable
    }
}

fn read_cells(
    row: &rusqlite::Row<'_>,
    width: usize,
) -> rusqlite::Result<Result<Vec<Cell>, Unreadable>> {
    let mut cells = Vec::with_capacity(width);
    for index in 0..width {
        match Cell::read(row.get_ref(index)?) {
            Ok(cell) => cells.push(cell),
            Err(_) => return Ok(Err(Unreadable)),
        }
    }
    Ok(Ok(cells))
}

fn table(
    connection: &Connection,
    sql: &str,
    parameters: &[SqlValue],
) -> Result<(Vec<String>, Vec<Vec<Cell>>), Unreadable> {
    let mut statement = connection.prepare(sql)?;
    let names: Vec<String> = statement.column_names().map(str::to_owned).collect();
    let width = names.len();
    let rows = statement
        .query_map(params_from_iter(parameters), |row| read_cells(row, width))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    Ok((names, rows))
}

fn each_record(
    connection: &Connection,
    sql: &str,
    parameters: &[SqlValue],
    mut visit: impl FnMut(Record),
) -> Result<(), Unreadable> {
    let mut statement = connection.prepare(sql)?;
    let names: Vec<String> = statement.column_names().map(str::to_owned).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut rows = statement.query(params_from_iter(parameters))?;
    while let Some(row) = rows.next()? {
        visit(Row::new(&names, read_cells(row, names.len())??).decode()?);
    }
    Ok(())
}

fn records(
    connection: &Connection,
    sql: &str,
    parameters: &[SqlValue],
) -> Result<Vec<Record>, Unreadable> {
    let mut records = Vec::new();
    each_record(connection, sql, parameters, |record| records.push(record))?;
    Ok(records)
}

fn summary(
    connection: &Connection,
    filter: &str,
    parameters: &[SqlValue],
) -> rusqlite::Result<(RetainedRange, i64)> {
    connection.query_row(
        &format!(
            "SELECT MIN(sequence), MAX(sequence), COALESCE(SUM(record_bytes), 0) FROM journal_events{filter}"
        ),
        params_from_iter(parameters),
        |row| {
            Ok((
                RetainedRange {
                    oldest_sequence: row.get(0)?,
                    newest_sequence: row.get(1)?,
                },
                row.get(2)?,
            ))
        },
    )
}

#[derive(Clone, Copy)]
struct StoredBytes {
    total: i64,
    data_version: i64,
}

pub struct Journal {
    connection: Connection,
    retention: RetentionPolicy,
    stored_bytes: Option<StoredBytes>,
    failed: bool,
}

impl Journal {
    pub fn open(
        directory: &Path,
        now: Timestamp,
        retention: RetentionPolicy,
    ) -> Result<Journal, JournalError> {
        storage::create_directory(directory)?;
        let mut journal = Journal {
            connection: Journal::connect(directory)?,
            retention,
            stored_bytes: None,
            failed: false,
        };
        let pruned = journal.cutoff(now).and_then(|cutoff| {
            journal
                .transact(|journal| journal.prune_before(cutoff))
                .map_err(|_| JournalError::Retention)
        });
        match pruned {
            Ok(_) => Ok(journal),
            Err(error) => {
                journal.close();
                Err(error)
            }
        }
    }

    fn connect(directory: &Path) -> Result<Connection, JournalError> {
        storage::verify_private_directory(directory)?;
        let paths = Paths::new(directory);
        let created = !storage::exists(&paths.database)?;
        if created {
            storage::create_private_file(&paths.database)?;
        } else {
            storage::verify_private_file(&paths.database)?;
        }
        paths.verify_sidecars()?;
        let connection = Connection::open_with_flags(
            &paths.database,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|_| JournalError::Storage)?;
        let prepared = Journal::prepare(&connection, created, &paths);
        match prepared {
            Ok(()) => Ok(connection),
            Err(error) => {
                let _ = connection.close();
                Err(error)
            }
        }
    }

    fn prepare(connection: &Connection, created: bool, paths: &Paths) -> Result<(), JournalError> {
        let storage = |_| JournalError::Storage;
        connection.busy_timeout(BUSY_TIMEOUT).map_err(storage)?;
        connection
            .query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))
            .map_err(storage)?;
        connection
            .execute_batch("PRAGMA synchronous = FULL")
            .map_err(storage)?;
        if created {
            schema::create(connection).map_err(storage)?;
        }
        schema::validate(connection)?;
        each_record(connection, "SELECT * FROM journal_events", &[], drop)
            .map_err(|_| JournalError::Records)?;
        schema::index_timestamps(connection)?;
        storage::verify_private_file(&paths.database)?;
        paths.verify_sidecars()
    }

    pub fn append(
        &mut self,
        event: &Event,
        usage: &[UsageCount],
        now: Timestamp,
    ) -> Result<Record, JournalError> {
        if let Kind::PageLoad(load) = event.kind()
            && load.site().is_none()
        {
            return Err(Invalid::MissingSite.into());
        }
        let stored = now.stored();
        match self.transact(|journal| journal.append_within(event, usage, now, stored)) {
            Ok(sequence) => Ok(Record {
                sequence,
                timestamp: now,
                event: event.clone(),
            }),
            Err(Abort::Invalid(invalid)) => Err(invalid.into()),
            Err(Abort::Failed) => {
                self.failed = true;
                Err(JournalError::Append)
            }
        }
    }

    fn transact<T>(
        &mut self,
        work: impl FnOnce(&mut Journal) -> Result<T, Abort>,
    ) -> Result<T, Abort> {
        let done = self
            .connection
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(Abort::from)
            .and_then(|()| work(self))
            .and_then(|value| {
                self.connection.execute_batch("COMMIT")?;
                Ok(value)
            });
        if done.is_err() {
            self.stored_bytes = None;
            let _ = self.connection.execute_batch("ROLLBACK");
        }
        done
    }

    fn append_within(
        &mut self,
        event: &Event,
        usage: &[UsageCount],
        now: Timestamp,
        stored: i64,
    ) -> Result<i64, Abort> {
        let sequence = self.insert(event, stored)?;
        for count in usage {
            self.count_usage(count, now.day())?;
        }
        let pruned = self.prune(now)?;
        if pruned > 0 && !matches!(event.kind(), Kind::Retention(_)) {
            let context = event.context();
            let mut total = pruned;
            loop {
                let summary = Event::new(
                    Context {
                        broker: context.broker,
                        scope: Scope::System,
                        trace: None,
                        generation: context.generation,
                    },
                    Kind::Retention(
                        NonNegative::new(total, "pruned record count").map_err(Abort::Invalid)?,
                    ),
                )
                .map_err(Abort::Invalid)?;
                let summary_sequence = self.insert(&summary, stored)?;
                let additionally = self.prune(now)?;
                let remains = self
                    .connection
                    .query_row(
                        "SELECT 1 FROM journal_events WHERE sequence = ?",
                        [summary_sequence],
                        |_| Ok(()),
                    )
                    .optional()?;
                if remains.is_none() {
                    return Err(Abort::Failed);
                }
                if additionally == 0 {
                    break;
                }
                total = total.checked_add(additionally).ok_or(Abort::Failed)?;
                self.connection.execute(
                    "DELETE FROM journal_events WHERE sequence = ?",
                    [summary_sequence],
                )?;
                self.resize(-summary.record_bytes())?;
            }
        }
        Ok(sequence)
    }

    fn insert(&mut self, event: &Event, stored: i64) -> Result<i64, Abort> {
        let columns = event.columns(stored);
        let names = columns
            .iter()
            .map(|(name, _)| *name)
            .collect::<Vec<_>>()
            .join(", ");
        let placeholders = vec!["?"; columns.len()].join(", ");
        self.connection.execute(
            &format!("INSERT INTO journal_events ({names}) VALUES ({placeholders})"),
            params_from_iter(columns.iter().map(|(_, value)| Value::sql(value.as_ref()))),
        )?;
        let sequence = self.connection.last_insert_rowid();
        self.resize(event.record_bytes())?;
        self.aggregate(event, stored)?;
        Ok(sequence)
    }

    fn aggregate(&self, event: &Event, stored: i64) -> Result<(), Abort> {
        match event.kind() {
            Kind::PageLoad(load) => {
                let day = Timestamp::from_stored(stored)
                    .ok_or(Abort::Invalid(Invalid::Timestamp))?
                    .day();
                self.connection.execute(
                    "INSERT INTO page_load_daily (day, site, page_class, vendor, launch_config, loads) \
                     VALUES (?, ?, ?, ?, ?, 1) \
                     ON CONFLICT (day, site, page_class, vendor, launch_config) \
                     DO UPDATE SET loads = loads + 1",
                    (
                        day.to_string(),
                        load.site().map(|site| site.as_str()),
                        load.page_class().as_str(),
                        load.vendor(),
                        load.launch_config(),
                    ),
                )?;
            }
            Kind::Launch(launch) => {
                self.connection.execute(
                    "INSERT OR IGNORE INTO launch_configurations \
                     (config_id, browser_mode, browser_build, addons, identity_digest) \
                     VALUES (?, ?, ?, ?, ?)",
                    (
                        launch.config_id(),
                        launch.browser_mode.as_str(),
                        launch.browser_build.as_str(),
                        launch.addons(),
                        launch.identity_digest.as_str(),
                    ),
                )?;
            }
            Kind::Request(_)
            | Kind::DriverFailure(_)
            | Kind::Broker(_)
            | Kind::Browser(_)
            | Kind::Handoff(_)
            | Kind::Ownership(_)
            | Kind::Credential(_)
            | Kind::Warning(_)
            | Kind::Retention(_)
            | Kind::Capture(_)
            | Kind::MachineIdentity(_) => {}
        }
        Ok(())
    }

    fn count_usage(&self, count: &UsageCount, day: Day) -> rusqlite::Result<()> {
        let rollup = Rollup::of(count.table());
        let names = rollup.key_names().join(", ");
        let placeholders = vec!["?"; rollup.key_names().len()].join(", ");
        self.connection.execute(
            &format!(
                "INSERT INTO {table} ({names}, {total}) VALUES ({placeholders}, 1) \
                 ON CONFLICT ({names}) DO UPDATE SET {total} = {total} + 1",
                table = rollup.table,
                total = rollup.count,
            ),
            params_from_iter(count.values(&day.to_string())),
        )?;
        Ok(())
    }

    fn resize(&mut self, change: i64) -> Result<(), Abort> {
        if let Some(stored) = &mut self.stored_bytes {
            stored.total = stored.total.checked_add(change).ok_or(Abort::Failed)?;
        }
        Ok(())
    }

    fn cutoff(&self, now: Timestamp) -> Result<i64, JournalError> {
        now.earlier_by(self.retention.max_age_micros)
            .map(Timestamp::stored)
            .ok_or(JournalError::OutOfRange)
    }

    fn prune(&mut self, now: Timestamp) -> Result<i64, Abort> {
        let cutoff = self.cutoff(now)?;
        self.prune_before(cutoff)
    }

    fn prune_before(&mut self, cutoff: i64) -> Result<i64, Abort> {
        let data_version = self
            .connection
            .query_row("PRAGMA data_version", [], |row| row.get(0))?;
        let mut known = self
            .stored_bytes
            .take()
            .filter(|stored| stored.data_version == data_version)
            .map(|stored| stored.total);
        let mut removed = 0;
        let mut statement = self.connection.prepare(DELETE_EXPIRED)?;
        let mut expired = statement.query([cutoff])?;
        while let Some(row) = expired.next()? {
            removed += 1;
            if let Some(total) = &mut known {
                *total -= row.get::<_, i64>(0)?;
            }
        }
        let mut total = match known {
            Some(total) => total,
            None => self
                .connection
                .query_row(SUM_STORED_BYTES, [], |row| row.get(0))?,
        };
        while total > self.retention.max_bytes {
            let oldest: Option<(i64, i64)> = self
                .connection
                .query_row(
                    "SELECT sequence, record_bytes FROM journal_events ORDER BY sequence LIMIT 1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((sequence, record_bytes)) = oldest else {
                break;
            };
            self.connection
                .execute("DELETE FROM journal_events WHERE sequence = ?", [sequence])?;
            removed += 1;
            total -= record_bytes;
        }
        if removed > 0 {
            self.connection.execute_batch(
                "UPDATE journal_metadata SET pruning_occurred = 1 WHERE singleton = 1",
            )?;
        }
        self.stored_bytes = Some(StoredBytes {
            total,
            data_version,
        });
        Ok(removed)
    }

    pub fn query(
        &mut self,
        workspace: &WorkspaceId,
        query: &Query,
    ) -> Result<QueryPage, JournalError> {
        let scope = vec![SqlValue::Text(workspace.as_str().to_owned())];
        let mut clauses = vec!["workspace_id = ?"];
        let mut parameters = scope.clone();
        if let Some(before) = query.before_sequence {
            clauses.push("sequence < ?");
            parameters.push(SqlValue::Integer(before.0));
        }
        if let Some(since) = query.since {
            clauses.push("timestamp_us >= ?");
            parameters.push(SqlValue::Integer(since.stored()));
        }
        if let Some(operation) = query.operation {
            clauses.push("operation = ?");
            parameters.push(SqlValue::Text(operation.as_str().to_owned()));
        }
        if query.failed_only {
            clauses.push("outcome IN ('failed', 'rejected', 'unknown')");
        }
        if let Some(trace) = query.trace_id {
            clauses.push("trace_id = ?");
            parameters.push(SqlValue::Text(trace.to_string()));
        }
        parameters.push(SqlValue::Integer(query.limit.0));
        let sql = format!(
            "SELECT * FROM journal_events WHERE {} ORDER BY sequence DESC LIMIT ?",
            clauses.join(" AND ")
        );
        let page = records(&self.connection, &sql, &parameters)
            .ok()
            .and_then(|records| {
                let (range, size) =
                    summary(&self.connection, " WHERE workspace_id = ?", &scope).ok()?;
                Some((records, range, size))
            });
        let Some((records, retained_range, approximate_size_bytes)) = page else {
            self.failed = true;
            return Err(JournalError::Query);
        };
        let health = self.health().map_err(|_| {
            self.failed = true;
            JournalError::Query
        })?;
        Ok(QueryPage {
            records,
            retained_range,
            approximate_size_bytes,
            pruning_occurred: health.pruning_occurred,
            health: health.state,
        })
    }

    pub fn health(&mut self) -> Result<Health, JournalError> {
        let read = summary(&self.connection, "", &[]).and_then(|(range, size)| {
            let pruning = self
                .connection
                .query_row(
                    "SELECT pruning_occurred FROM journal_metadata WHERE singleton = 1",
                    [],
                    |row| {
                        row.get_ref(0)
                            .map(|value| Cell::read(value).map(|cell| cell.is_truthy()))
                    },
                )
                .optional()?;
            Ok((range, size, pruning))
        });
        let (retained_range, approximate_size_bytes, pruning) = read.map_err(|_| {
            self.failed = true;
            JournalError::Health
        })?;
        let Some(Ok(pruning_occurred)) = pruning else {
            self.failed = true;
            return Err(JournalError::Health);
        };
        Ok(Health {
            state: if self.failed {
                HealthState::Failed
            } else {
                HealthState::Healthy
            },
            retained_range,
            approximate_size_bytes,
            pruning_occurred,
        })
    }

    fn first_day(now: Timestamp, days: ReportDays) -> Result<String, JournalError> {
        now.day()
            .earlier_by(days.0 - 1)
            .map(|day| day.to_string())
            .ok_or(JournalError::OutOfRange)
    }

    pub fn usage_report(
        &mut self,
        days: ReportDays,
        now: Timestamp,
    ) -> Result<UsageReport, JournalError> {
        let first_day = Journal::first_day(now, days)?;
        let mut sections = Vec::with_capacity(USAGE_VIEWS.len());
        for view in &USAGE_VIEWS {
            let rollup = Rollup::of(view.table);
            let keys = view.keys.join(", ");
            let sql = format!(
                "SELECT {keys}, SUM({count}) FROM {table} WHERE day >= ?{filter} GROUP BY {keys} \
                 ORDER BY {order}SUM({count}) DESC, {keys} LIMIT ?",
                count = rollup.count,
                table = rollup.table,
                filter = view.filter,
                order = view.order,
            );
            let parameters = [
                SqlValue::Text(first_day.clone()),
                SqlValue::Integer(USAGE_REPORT_ROWS),
            ];
            let Ok((_, rows)) = table(&self.connection, &sql, &parameters) else {
                self.failed = true;
                return Err(JournalError::Report);
            };
            let rows = rows
                .into_iter()
                .map(|cells| {
                    view.keys
                        .iter()
                        .copied()
                        .chain(["count"])
                        .zip(cells)
                        .collect()
                })
                .collect();
            sections.push((view.section, rows));
        }
        Ok(UsageReport { days, sections })
    }

    pub fn page_load_report(
        &mut self,
        days: ReportDays,
        split_by_launch: bool,
        now: Timestamp,
    ) -> Result<PageLoadReport, JournalError> {
        let first_day = Journal::first_day(now, days)?;
        let parameters = [SqlValue::Text(first_day)];
        let read = table(
            &self.connection,
            "SELECT site, launch_config, page_class, vendor, SUM(loads) FROM page_load_daily \
             WHERE day >= ? GROUP BY site, launch_config, page_class, vendor",
            &parameters,
        )
        .and_then(|(_, counts)| {
            let (_, pacing) = table(
                &self.connection,
                "SELECT site, SUM(waits), SUM(wait_ms) FROM pacing_wait_daily \
                 WHERE day >= ? GROUP BY site ORDER BY SUM(wait_ms) DESC, site",
                &parameters,
            )?;
            let (_, launches) = table(
                &self.connection,
                "SELECT config_id, browser_mode, browser_build, addons, identity_digest \
                 FROM launch_configurations",
                &[],
            )?;
            Ok((counts, pacing, launches))
        });
        let Ok((counts, pacing, launch_rows)) = read else {
            self.failed = true;
            return Err(JournalError::Report);
        };
        let mut launches = HashMap::new();
        for row in launch_rows {
            let [config, mode, build, addons, digest] = row.as_slice() else {
                return Err(Invalid::Launch.into());
            };
            let Some(browser_mode) = mode.text().and_then(BrowserMode::parse) else {
                self.failed = true;
                return Err(JournalError::Report);
            };
            let (Some(build), Some(addons), Some(digest)) =
                (build.text(), addons.text(), digest.text())
            else {
                return Err(Invalid::Launch.into());
            };
            if let Some(config) = config.text() {
                launches.insert(
                    config.to_owned(),
                    ReportedLaunch {
                        browser_mode,
                        browser_build: build.to_owned(),
                        addons: if addons.is_empty() {
                            Vec::new()
                        } else {
                            addons.split(',').map(str::to_owned).collect()
                        },
                        identity_digest: digest.to_owned(),
                    },
                );
            }
        }
        let pacing = pacing
            .into_iter()
            .map(|row| match row.as_slice() {
                [
                    Cell::Text(site),
                    Cell::Integer(waits),
                    Cell::Integer(wait_ms),
                ] => Ok(PacingRow {
                    site: site.clone(),
                    waits: *waits,
                    wait_ms: *wait_ms,
                }),
                _ => Err(JournalError::Invalid(Invalid::Undeclared("pacing row"))),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let rows = build_rows(split_by_launch, counts)?;
        let mut used: Vec<&String> = rows
            .iter()
            .filter_map(|row| row.launch_config.as_ref())
            .filter(|config| launches.contains_key(*config))
            .collect();
        used.sort();
        used.dedup();
        let launches = used
            .into_iter()
            .filter_map(|config| launches.get(config).cloned())
            .collect();
        Ok(PageLoadReport {
            days,
            rows,
            launches,
            pacing,
        })
    }

    pub fn exportable_rollups(&mut self, day: Day) -> Result<ExportedRollups, JournalError> {
        let mut rollups = Vec::new();
        for rollup in ROLLUPS.iter().filter(|rollup| rollup.exportable) {
            let columns = rollup.columns();
            let names = columns
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "SELECT {names} FROM {table} WHERE day = ? ORDER BY {keys}",
                table = rollup.table,
                keys = rollup.key_names().join(", "),
            );
            let Ok((_, rows)) = table(&self.connection, &sql, &[SqlValue::Text(day.to_string())])
            else {
                self.failed = true;
                return Err(JournalError::Rollups);
            };
            for row in &rows {
                for ((_, kind), cell) in columns.iter().zip(row) {
                    if !holds(*kind, cell, true) {
                        return Err(JournalError::RollupValue {
                            table: rollup.table,
                            kind: *kind,
                        });
                    }
                }
            }
            let rows = rows
                .into_iter()
                .map(|cells| columns.iter().map(|(name, _)| *name).zip(cells).collect())
                .collect();
            rollups.push((rollup.table, rows));
        }
        Ok(rollups)
    }

    pub fn breaker_states(&mut self) -> Result<Vec<SiteBreaker>, JournalError> {
        let read = table(
            &self.connection,
            "SELECT site, level, reopens_at FROM site_breaker",
            &[],
        );
        let Ok((_, rows)) = read else {
            self.failed = true;
            return Err(JournalError::BreakerQuery);
        };
        rows.into_iter()
            .map(|row| match row.as_slice() {
                [
                    Cell::Text(site),
                    Cell::Integer(level),
                    Cell::Integer(reopens_at),
                ] => Ok(SiteBreaker {
                    site: site.clone(),
                    level: *level,
                    reopens_at: *reopens_at,
                }),
                _ => Err(JournalError::Invalid(Invalid::Undeclared("site breaker"))),
            })
            .collect()
    }

    pub fn save_breaker(&mut self, breaker: &SiteBreaker) -> Result<(), JournalError> {
        let written = self.connection.execute(
            "INSERT OR REPLACE INTO site_breaker (site, level, reopens_at) VALUES (?, ?, ?)",
            (&breaker.site, breaker.level, breaker.reopens_at),
        );
        written.map(drop).map_err(|_| {
            self.failed = true;
            JournalError::BreakerWrite
        })
    }

    pub fn record_pacing_wait(
        &mut self,
        site: &str,
        wait_ms: i64,
        now: Timestamp,
    ) -> Result<(), JournalError> {
        let written = self.connection.execute(
            "INSERT INTO pacing_wait_daily (day, site, waits, wait_ms) VALUES (?, ?, 1, ?) \
             ON CONFLICT (day, site) DO UPDATE SET waits = waits + 1, wait_ms = wait_ms + excluded.wait_ms",
            (now.day().to_string(), site, wait_ms),
        );
        written.map(drop).map_err(|_| {
            self.failed = true;
            JournalError::PacingWrite
        })
    }

    pub fn close(self) {
        let _ = self.connection.close();
    }
}

type GroupKey = (String, Option<String>);

fn build_rows(
    split_by_launch: bool,
    counts: Vec<Vec<Cell>>,
) -> Result<Vec<PageLoadRow>, JournalError> {
    let mut order: Vec<GroupKey> = Vec::new();
    let mut classes: HashMap<GroupKey, Vec<(PageClass, i64)>> = HashMap::new();
    let mut vendors: HashMap<GroupKey, Vec<(String, i64)>> = HashMap::new();
    for row in counts {
        let [
            Cell::Text(site),
            Cell::Text(launch),
            Cell::Text(page_class),
            Cell::Text(vendor),
            Cell::Integer(loads),
        ] = row.as_slice()
        else {
            return Err(Invalid::Undeclared("page load row").into());
        };
        let key = (site.clone(), split_by_launch.then(|| launch.clone()));
        let page_class = PageClass::parse(page_class).ok_or(Invalid::PageClass)?;
        let counted = classes.entry(key.clone()).or_insert_with(|| {
            order.push(key.clone());
            PageClass::ALL.iter().map(|class| (*class, 0)).collect()
        });
        if let Some((_, count)) = counted.iter_mut().find(|(class, _)| *class == page_class) {
            *count += loads;
        }
        if !vendor.is_empty() {
            let by_vendor = vendors.entry(key).or_default();
            match by_vendor.iter_mut().find(|(name, _)| name == vendor) {
                Some((_, count)) => *count += loads,
                None => by_vendor.push((vendor.clone(), *loads)),
            }
        }
    }
    let mut rows: Vec<PageLoadRow> = order
        .into_iter()
        .map(|key| {
            let counted = classes.remove(&key).unwrap_or_default();
            let mut by_vendor = vendors.remove(&key).unwrap_or_default();
            by_vendor.sort_by(|left, right| left.0.cmp(&right.0));
            PageLoadRow {
                site: key.0,
                launch_config: key.1,
                loads: counted.iter().map(|(_, count)| count).sum(),
                classes: counted,
                vendors: by_vendor,
            }
        })
        .collect();
    rows.sort_by(|left, right| {
        right
            .non_ok_rate()
            .total_cmp(&left.non_ok_rate())
            .then(right.loads.cmp(&left.loads))
            .then(left.site.cmp(&right.site))
    });
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::vocabulary::BrokerPhase;

    const NOW: i64 = 1_767_323_045_000_000;

    fn at(micros: i64) -> Timestamp {
        Timestamp::from_unix_micros(micros).unwrap()
    }

    fn started() -> Event {
        let context = Context {
            broker: Uuid::from_u128(1),
            scope: Scope::System,
            trace: None,
            generation: None,
        };
        Event::new(context, Kind::Broker(BrokerPhase::Started)).unwrap()
    }

    fn with_journal(name: &str, max_bytes: i64, test: impl FnOnce(Journal, &Path)) {
        let directory =
            std::env::temp_dir().join(format!("betake-journal-{}-{name}", std::process::id()));
        let retention = RetentionPolicy::new(MICROS_PER_DAY, max_bytes).unwrap();
        test(
            Journal::open(&directory, at(NOW), retention).unwrap(),
            &directory,
        );
        fs::remove_dir_all(&directory).unwrap();
    }

    fn holds_the_stored_sum(journal: &Journal) -> i64 {
        let held = journal.stored_bytes.unwrap();
        let sum: i64 = journal
            .connection
            .query_row(SUM_STORED_BYTES, [], |row| row.get(0))
            .unwrap();
        assert_eq!(sum, held.total);
        held.data_version
    }

    #[test]
    fn expired_records_are_found_through_the_timestamp_index() {
        with_journal("plan", DEFAULT_MAX_BYTES, |journal, _| {
            let plan: String = journal
                .connection
                .query_row(
                    &format!("EXPLAIN QUERY PLAN {DELETE_EXPIRED}"),
                    [NOW],
                    |row| row.get("detail"),
                )
                .unwrap();
            assert!(
                plan.ends_with("INDEX journal_events_timestamp_us (timestamp_us<?)"),
                "{plan}"
            );
        });
    }

    #[test]
    fn the_held_total_is_the_stored_sum_and_only_another_connection_ends_it() {
        let event = started();
        with_journal(
            "held",
            5 * event.record_bytes(),
            |mut journal, directory| {
                let opened = holds_the_stored_sum(&journal);
                for hour in (0..48).chain((48..240).step_by(13)) {
                    let now = at(NOW + hour * MICROS_PER_DAY / 24);
                    journal.append(&event, &[], now).unwrap();
                    assert_eq!(opened, holds_the_stored_sum(&journal));
                }
                let other = Connection::open(directory.join(storage::DATABASE_NAME)).unwrap();
                other
                    .execute("DELETE FROM journal_events WHERE sequence % 2 = 0", [])
                    .unwrap();
                journal
                    .append(&event, &[], at(NOW + 10 * MICROS_PER_DAY))
                    .unwrap();
                assert_ne!(opened, holds_the_stored_sum(&journal));
                other.close().unwrap();
                journal.close();
            },
        );
    }
}
