use std::path::Path;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use thiserror::Error;

use crate::json::{Text, Value};

pub const JOURNAL_FILE: &str = "data/journal/operational-journal.sqlite3";
const EVENT_COLUMNS: [&str; 42] = [
    "sequence",
    "timestamp_us",
    "event_type",
    "broker_instance_id",
    "trace_id",
    "scope_kind",
    "workspace_id",
    "operation",
    "browser_generation",
    "outcome",
    "error_code",
    "queue_duration_us",
    "execution_duration_us",
    "state_domain",
    "state_from",
    "state_to",
    "diagnostic_stage",
    "sanitized_cause",
    "event_count",
    "record_bytes",
    "artifact_id",
    "page_class",
    "vendor",
    "rule",
    "http_status",
    "page_flags",
    "launch_config",
    "browser_mode",
    "browser_build",
    "addons",
    "identity_digest",
    "challenge_outcome",
    "usage_tab",
    "ref_origin",
    "ref_age",
    "result_flags",
    "late_download_after",
    "hint_tags",
    "hint_followed",
    "gap_ms",
    "stderr_discarded",
    "skill_hash",
];
const METADATA_COLUMNS: [&str; 3] = ["singleton", "schema_version", "pruning_occurred"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Query {
    Events,
    Metadata,
}

impl Query {
    pub const NAMES: [&'static str; 2] = ["events", "metadata"];

    pub fn named(name: &str) -> Option<Self> {
        match name {
            "events" => Some(Self::Events),
            "metadata" => Some(Self::Metadata),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Events => "events",
            Self::Metadata => "metadata",
        }
    }

    pub const fn columns(self) -> &'static [&'static str] {
        match self {
            Self::Events => &EVENT_COLUMNS,
            Self::Metadata => &METADATA_COLUMNS,
        }
    }

    fn sql(self) -> String {
        match self {
            Self::Events => format!(
                "SELECT {} FROM journal_events ORDER BY sequence",
                EVENT_COLUMNS.join(", ")
            ),
            Self::Metadata => format!(
                "SELECT {} FROM journal_metadata",
                METADATA_COLUMNS.join(", ")
            ),
        }
    }
}

#[derive(Debug, Error)]
pub enum JournalUnreadable {
    #[error("there is no journal at {JOURNAL_FILE}")]
    Missing,
    #[error("the journal cannot be read: {0}")]
    Failed(String),
}

fn uri(path: &Path, settled: bool) -> String {
    let mut encoded = String::from("file://");
    for byte in path.as_os_str().as_encoded_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(char::from(*byte))
            }
            other => encoded.push_str(&format!("%{other:02X}")),
        }
    }
    encoded.push_str(if settled {
        "?mode=ro&immutable=1"
    } else {
        "?mode=ro"
    });
    encoded
}

fn failed(error: &rusqlite::Error) -> JournalUnreadable {
    let shown = if let rusqlite::Error::SqliteFailure(_, Some(message)) = error {
        message.clone()
    } else {
        error.to_string()
    };
    JournalUnreadable::Failed(shown)
}

fn cell(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(number) => Value::int(i128::from(number)),
        ValueRef::Real(number) => Value::Float(number),
        ValueRef::Text(text) => Value::Str(Text::from(String::from_utf8_lossy(text).into_owned())),
        ValueRef::Blob(blob) => Value::Str(Text::from(String::from_utf8_lossy(blob).into_owned())),
    }
}

pub fn read_rows(
    root: &Path,
    query: Query,
    settled: bool,
) -> Result<Vec<Value>, JournalUnreadable> {
    let path = root.join(JOURNAL_FILE);
    if !path.is_file() {
        return Err(JournalUnreadable::Missing);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let database =
        Connection::open_with_flags(uri(&path, settled), flags).map_err(|error| failed(&error))?;
    let mut statement = database
        .prepare(&query.sql())
        .map_err(|error| failed(&error))?;
    let columns = query.columns();
    let mut rows = statement.query([]).map_err(|error| failed(&error))?;
    let mut read = Vec::new();
    while let Some(row) = rows.next().map_err(|error| failed(&error))? {
        let mut entries = Vec::new();
        for (index, column) in columns.iter().enumerate() {
            let value = row.get_ref(index).map_err(|error| failed(&error))?;
            entries.push(((*column).to_owned(), cell(value)));
        }
        read.push(Value::Object(entries));
    }
    Ok(read)
}

pub fn stored_row(row: &Value) -> Value {
    Value::Object(
        row.entries()
            .into_iter()
            .flatten()
            .filter(|(_, value)| !matches!(value, Value::Null))
            .cloned()
            .collect(),
    )
}

pub fn full_row(query: Query, row: &Value) -> Value {
    Value::Object(
        query
            .columns()
            .iter()
            .map(|column| {
                (
                    (*column).to_owned(),
                    row.get(column).cloned().unwrap_or(Value::Null),
                )
            })
            .collect(),
    )
}
