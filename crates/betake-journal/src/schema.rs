use rusqlite::{Connection, OptionalExtension, params_from_iter};

use crate::cell::Cell;
use crate::error::JournalError;
use crate::text::RETIRED_OPERATIONS;
use crate::usage::ROLLUPS;

pub const SCHEMA_VERSION: i64 = 11;
const CONSUMER_SCHEMA_VERSION: i64 = 10;
const USAGE_SCHEMA_VERSION: i64 = 9;
const SELF_MANAGED_SCHEMA_VERSION: i64 = 8;
const CHALLENGE_SCHEMA_VERSION: i64 = 7;
const PACING_SCHEMA_VERSION: i64 = 6;
const DETECTION_SCHEMA_VERSION: i64 = 5;
const PRE_DETECTION_SCHEMA_VERSION: i64 = 4;

const BASE_COLUMNS: [(&str, &str); 21] = [
    ("sequence", "INTEGER PRIMARY KEY AUTOINCREMENT"),
    ("timestamp_us", "INTEGER NOT NULL"),
    ("event_type", "TEXT NOT NULL"),
    ("broker_instance_id", "TEXT NOT NULL"),
    ("trace_id", "TEXT"),
    ("scope_kind", "TEXT NOT NULL"),
    ("workspace_id", "TEXT"),
    ("operation", "TEXT"),
    ("browser_generation", "INTEGER"),
    ("outcome", "TEXT"),
    ("error_code", "TEXT"),
    ("queue_duration_us", "INTEGER"),
    ("execution_duration_us", "INTEGER"),
    ("state_domain", "TEXT"),
    ("state_from", "TEXT"),
    ("state_to", "TEXT"),
    ("diagnostic_stage", "TEXT"),
    ("sanitized_cause", "TEXT"),
    ("event_count", "INTEGER"),
    ("record_bytes", "INTEGER NOT NULL"),
    ("artifact_id", "TEXT"),
];
const UNREAD_EVENT_COLUMN: &str = "site";
const DETECTION_COLUMNS: [(&str, &str); 11] = [
    (UNREAD_EVENT_COLUMN, "TEXT"),
    ("page_class", "TEXT"),
    ("vendor", "TEXT"),
    ("rule", "TEXT"),
    ("http_status", "INTEGER"),
    ("page_flags", "TEXT"),
    ("launch_config", "TEXT"),
    ("browser_mode", "TEXT"),
    ("browser_build", "TEXT"),
    ("addons", "TEXT"),
    ("identity_digest", "TEXT"),
];
const CHALLENGE_COLUMNS: [(&str, &str); 1] = [("challenge_outcome", "TEXT")];
const USAGE_COLUMNS: [(&str, &str); 10] = [
    ("usage_tab", "TEXT"),
    ("ref_origin", "TEXT"),
    ("ref_age", "INTEGER"),
    ("result_flags", "TEXT"),
    ("late_download_after", "TEXT"),
    ("hint_tags", "TEXT"),
    ("hint_followed", "INTEGER"),
    ("gap_ms", "INTEGER"),
    ("stderr_discarded", "INTEGER"),
    ("skill_hash", "TEXT"),
];
const LAUNCH_CONFIGURATION_COLUMNS: [&str; 5] = [
    "config_id",
    "browser_mode",
    "browser_build",
    "addons",
    "identity_digest",
];
const UNREAD_LAUNCH_COLUMN: &str = "first_seen_us";
const OPERATOR_EVENT_TYPES: [&str; 4] = [
    "ownership.tab_claimed",
    "ownership.tab_released",
    "ownership.unowned_tab_opened",
    "ownership.unowned_tab_closed",
];
const DETECTION_TABLES: [&str; 2] = [
    "
    CREATE TABLE launch_configurations (
        config_id TEXT PRIMARY KEY,
        browser_mode TEXT NOT NULL,
        browser_build TEXT NOT NULL,
        addons TEXT NOT NULL,
        identity_digest TEXT NOT NULL
    )
    ",
    "
    CREATE TABLE page_load_daily (
        day TEXT NOT NULL,
        site TEXT NOT NULL,
        page_class TEXT NOT NULL,
        vendor TEXT NOT NULL,
        launch_config TEXT NOT NULL,
        loads INTEGER NOT NULL CHECK (loads > 0),
        PRIMARY KEY (day, site, page_class, vendor, launch_config)
    ) WITHOUT ROWID
    ",
];
const PACING_TABLES: [&str; 2] = [
    "
    CREATE TABLE site_breaker (
        site TEXT PRIMARY KEY,
        level INTEGER NOT NULL CHECK (level > 0),
        reopens_at INTEGER NOT NULL
    ) WITHOUT ROWID
    ",
    "
    CREATE TABLE pacing_wait_daily (
        day TEXT NOT NULL,
        site TEXT NOT NULL,
        waits INTEGER NOT NULL CHECK (waits > 0),
        wait_ms INTEGER NOT NULL CHECK (wait_ms >= 0),
        PRIMARY KEY (day, site)
    ) WITHOUT ROWID
    ",
];
const IMMUTABILITY_TRIGGER: &str = "
    CREATE TRIGGER journal_events_immutable
        BEFORE UPDATE ON journal_events
        BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END
";
const TIMESTAMP_INDEX: &str = "CREATE INDEX IF NOT EXISTS journal_events_timestamp_us \
     ON journal_events (timestamp_us)";
const SET_VERSION: &str = "UPDATE journal_metadata SET schema_version = ? WHERE singleton = 1";

fn names<'a>(columns: impl IntoIterator<Item = &'a (&'a str, &'a str)>) -> Vec<String> {
    columns
        .into_iter()
        .map(|(name, _)| (*name).to_owned())
        .collect()
}

fn pre_site_drop_columns() -> Vec<String> {
    names(
        BASE_COLUMNS
            .iter()
            .chain(&DETECTION_COLUMNS)
            .chain(&CHALLENGE_COLUMNS)
            .chain(&USAGE_COLUMNS),
    )
}

pub(crate) fn journal_columns() -> Vec<String> {
    pre_site_drop_columns()
        .into_iter()
        .filter(|name| name != UNREAD_EVENT_COLUMN)
        .collect()
}

fn pre_usage_columns() -> Vec<String> {
    names(
        BASE_COLUMNS
            .iter()
            .chain(&DETECTION_COLUMNS)
            .chain(&CHALLENGE_COLUMNS),
    )
}

fn pre_challenge_columns() -> Vec<String> {
    names(BASE_COLUMNS.iter().chain(&DETECTION_COLUMNS))
}

fn pre_detection_columns() -> Vec<String> {
    names(&BASE_COLUMNS)
}

fn usage_statements() -> Vec<String> {
    ROLLUPS.iter().map(|rollup| rollup.statement()).collect()
}

fn create_script() -> String {
    let base: String = BASE_COLUMNS
        .iter()
        .map(|(name, kind)| format!("                {name} {kind},\n"))
        .collect();
    let added = DETECTION_COLUMNS
        .iter()
        .filter(|(name, _)| *name != UNREAD_EVENT_COLUMN)
        .chain(&CHALLENGE_COLUMNS)
        .chain(&USAGE_COLUMNS)
        .map(|(name, kind)| format!("{name} {kind}"))
        .collect::<Vec<_>>()
        .join(", ");
    let tables = DETECTION_TABLES
        .iter()
        .chain(&PACING_TABLES)
        .map(|statement| (*statement).to_owned())
        .chain(usage_statements())
        .collect::<Vec<_>>()
        .join(";");
    format!(
        "
            BEGIN IMMEDIATE;
            CREATE TABLE journal_metadata (
                singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                schema_version INTEGER NOT NULL,
                pruning_occurred INTEGER NOT NULL CHECK (pruning_occurred IN (0, 1))
            );
            INSERT INTO journal_metadata VALUES (1, {SCHEMA_VERSION}, 0);
            CREATE TABLE journal_events (
{base}                {added}
            );
            CREATE INDEX journal_events_scope_sequence
                ON journal_events(workspace_id, sequence DESC);
            CREATE INDEX journal_events_trace_sequence
                ON journal_events(trace_id, sequence);
            {TIMESTAMP_INDEX};
            {IMMUTABILITY_TRIGGER};
            {tables};
            COMMIT;
            "
    )
}

pub(crate) fn create(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(&create_script())
}

pub(crate) fn index_timestamps(connection: &Connection) -> Result<(), JournalError> {
    connection
        .execute_batch(TIMESTAMP_INDEX)
        .map_err(|_| JournalError::Migration)
}

fn column_names(connection: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect()
}

fn migrate(
    connection: &Connection,
    steps: impl FnOnce(&Connection) -> rusqlite::Result<()>,
    version: i64,
) -> Result<(), JournalError> {
    let migrated = connection
        .execute_batch("BEGIN IMMEDIATE")
        .and_then(|()| steps(connection))
        .and_then(|_| connection.execute(SET_VERSION, [version]))
        .and_then(|_| connection.execute_batch("COMMIT"));
    migrated.map_err(|_| {
        let _ = connection.execute_batch("ROLLBACK");
        JournalError::Migration
    })
}

fn add_columns(connection: &Connection, columns: &[(&str, &str)]) -> rusqlite::Result<()> {
    columns.iter().try_for_each(|(name, kind)| {
        connection.execute_batch(&format!(
            "ALTER TABLE journal_events ADD COLUMN {name} {kind}"
        ))
    })
}

fn require_columns(
    connection: &Connection,
    table: &str,
    accepted: &[Vec<String>],
) -> Result<Vec<String>, JournalError> {
    let columns = column_names(connection, table).map_err(|_| JournalError::Storage)?;
    if accepted.contains(&columns) {
        Ok(columns)
    } else {
        Err(JournalError::Columns)
    }
}

fn migrate_pre_detection(connection: &Connection) -> Result<(), JournalError> {
    require_columns(connection, "journal_events", &[pre_detection_columns()])?;
    migrate(
        connection,
        |connection| {
            add_columns(connection, &DETECTION_COLUMNS)?;
            DETECTION_TABLES
                .iter()
                .try_for_each(|statement| connection.execute_batch(statement))
        },
        DETECTION_SCHEMA_VERSION,
    )
}

fn migrate_pre_pacing(connection: &Connection) -> Result<(), JournalError> {
    migrate(
        connection,
        |connection| {
            PACING_TABLES
                .iter()
                .try_for_each(|statement| connection.execute_batch(statement))
        },
        PACING_SCHEMA_VERSION,
    )
}

fn migrate_pre_challenge(connection: &Connection) -> Result<(), JournalError> {
    require_columns(connection, "journal_events", &[pre_challenge_columns()])?;
    migrate(
        connection,
        |connection| add_columns(connection, &CHALLENGE_COLUMNS),
        CHALLENGE_SCHEMA_VERSION,
    )
}

fn migrate_pre_self_managed(connection: &Connection) -> Result<(), JournalError> {
    let placeholders = |count: usize| vec!["?"; count].join(", ");
    let statement = format!(
        "DELETE FROM journal_events WHERE scope_kind = 'administrator' \
         OR event_type LIKE 'takeover.%' OR event_type IN ({}) \
         OR (operation LIKE 'admin.%' AND operation NOT IN ({}))",
        placeholders(OPERATOR_EVENT_TYPES.len()),
        placeholders(RETIRED_OPERATIONS.len()),
    );
    migrate(
        connection,
        |connection| {
            connection
                .execute(
                    &statement,
                    params_from_iter(OPERATOR_EVENT_TYPES.iter().chain(RETIRED_OPERATIONS)),
                )
                .map(drop)
        },
        SELF_MANAGED_SCHEMA_VERSION,
    )
}

fn migrate_pre_usage(connection: &Connection) -> Result<(), JournalError> {
    require_columns(connection, "journal_events", &[pre_usage_columns()])?;
    migrate(
        connection,
        |connection| {
            add_columns(connection, &USAGE_COLUMNS)?;
            usage_statements()
                .iter()
                .try_for_each(|statement| connection.execute_batch(statement))
        },
        USAGE_SCHEMA_VERSION,
    )
}

fn migrate_pre_consumer(connection: &Connection) -> Result<(), JournalError> {
    let base: Vec<String> = LAUNCH_CONFIGURATION_COLUMNS
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    let mut extended = base.clone();
    extended.push(UNREAD_LAUNCH_COLUMN.to_owned());
    let columns = require_columns(
        connection,
        "launch_configurations",
        &[base.clone(), extended],
    )?;
    migrate(
        connection,
        |connection| {
            if columns == base {
                return Ok(());
            }
            connection.execute_batch(&format!(
                "ALTER TABLE launch_configurations DROP COLUMN {UNREAD_LAUNCH_COLUMN}"
            ))
        },
        CONSUMER_SCHEMA_VERSION,
    )
}

fn migrate_pre_site_drop(connection: &Connection) -> Result<(), JournalError> {
    let current = journal_columns();
    let columns = require_columns(
        connection,
        "journal_events",
        &[current.clone(), pre_site_drop_columns()],
    )?;
    migrate(
        connection,
        |connection| {
            if columns == current {
                return Ok(());
            }
            connection.execute_batch("DROP TRIGGER journal_events_immutable")?;
            connection.execute_batch(&format!(
                "UPDATE journal_events SET record_bytes = record_bytes \
                 - length(CAST({UNREAD_EVENT_COLUMN} AS BLOB)) \
                 WHERE {UNREAD_EVENT_COLUMN} IS NOT NULL"
            ))?;
            connection.execute_batch(&format!(
                "ALTER TABLE journal_events DROP COLUMN {UNREAD_EVENT_COLUMN}"
            ))?;
            connection.execute_batch(IMMUTABILITY_TRIGGER)
        },
        SCHEMA_VERSION,
    )
}

type Migration = fn(&Connection) -> Result<(), JournalError>;

const MIGRATIONS: [(i64, Migration); 7] = [
    (PRE_DETECTION_SCHEMA_VERSION, migrate_pre_detection),
    (DETECTION_SCHEMA_VERSION, migrate_pre_pacing),
    (PACING_SCHEMA_VERSION, migrate_pre_challenge),
    (CHALLENGE_SCHEMA_VERSION, migrate_pre_self_managed),
    (SELF_MANAGED_SCHEMA_VERSION, migrate_pre_usage),
    (USAGE_SCHEMA_VERSION, migrate_pre_consumer),
    (CONSUMER_SCHEMA_VERSION, migrate_pre_site_drop),
];

pub(crate) fn validate(connection: &Connection) -> Result<(), JournalError> {
    let storage = |_| JournalError::Storage;
    let check = connection
        .query_row("PRAGMA quick_check", [], |row| {
            row.get_ref(0).map(|value| Cell::read(value).ok())
        })
        .optional()
        .map_err(storage)?
        .flatten();
    if check.as_ref().and_then(Cell::text) != Some("ok") {
        return Err(JournalError::Integrity);
    }
    let mut version = connection
        .query_row(
            "SELECT schema_version FROM journal_metadata WHERE singleton = 1",
            [],
            |row| row.get_ref(0).map(|value| Cell::read(value).ok()),
        )
        .optional()
        .map_err(|_| JournalError::Schema)?
        .map(|cell| cell.unwrap_or(Cell::Null));
    for (from, migration) in MIGRATIONS {
        if version
            .as_ref()
            .is_some_and(|cell| cell.equals_integer(from))
        {
            migration(connection)?;
            version = Some(Cell::Integer(from + 1));
        }
    }
    if !version.is_some_and(|cell| cell.equals_integer(SCHEMA_VERSION)) {
        return Err(JournalError::Version);
    }
    require_columns(connection, "journal_events", &[journal_columns()])?;
    let tables = {
        let mut statement = connection
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .map_err(storage)?;
        statement
            .query_map([], |row| row.get_ref(0).map(|value| Cell::read(value).ok()))
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)?
    };
    let present = |name: &str| {
        tables
            .iter()
            .any(|table| table.as_ref().and_then(Cell::text) == Some(name))
    };
    let required = [
        "page_load_daily",
        "launch_configurations",
        "site_breaker",
        "pacing_wait_daily",
    ];
    let usage_tables = ROLLUPS.iter().map(|rollup| rollup.table.as_str());
    if !required.into_iter().chain(usage_tables).all(present) {
        return Err(JournalError::Tables);
    }
    let trigger = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = 'journal_events_immutable'",
            [],
            |row| row.get_ref(0).map(|value| Cell::read(value).ok()),
        )
        .optional()
        .map_err(storage)?
        .flatten();
    let guarded = trigger.as_ref().and_then(Cell::text).is_some_and(|sql| {
        sql.contains("BEFORE UPDATE ON journal_events") && sql.contains("RAISE(ABORT")
    });
    if guarded {
        Ok(())
    } else {
        Err(JournalError::Guard)
    }
}
