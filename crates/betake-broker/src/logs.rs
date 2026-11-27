use betake_core::{AdmissionError, LogSelection, SessionId, Wall, served_operation};
use betake_journal::{
    MAX_QUERY_RECORDS, Operation as JournalOperation, Query, QueryLimit, QueryPage, Record,
    RetainedRange, Sequence, Timestamp, WorkspaceId,
};
use betake_protocol::{Integer, Object, Value};
use betake_registry::{Installed, Operation};

use crate::failure::RequestFailure;
use crate::json::{compact, integer, optional_integer, stored, text};
use crate::recorder::Recorder;

const LIST_DEFAULT_RECORDS: i64 = 100;
const EXPORT_DEFAULT_BYTES: usize = 16_384;
pub const HARD_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
const MICROS_PER_MILLI: i64 = 1_000;

#[derive(Debug, Clone, Copy)]
enum Before {
    Requested,
    Ignored,
    Sequence(i64),
}

fn failed() -> RequestFailure {
    AdmissionError::JournalFailed.into()
}

fn since(now: Wall, since_ms: &Integer) -> Option<Timestamp> {
    let micros = since_ms.as_i64()?.checked_mul(MICROS_PER_MILLI)?;
    Timestamp::from_unix_micros(now.as_micros().checked_sub(micros)?).ok()
}

struct Reader<'a> {
    recorder: &'a mut Recorder,
    workspace: WorkspaceId,
    selection: &'a LogSelection,
    operation: Option<JournalOperation>,
    now: Wall,
}

impl<'a> Reader<'a> {
    fn new(
        recorder: &'a mut Recorder,
        session: SessionId,
        selection: &'a LogSelection,
        now: Wall,
        installed: Installed,
    ) -> Result<Self, RequestFailure> {
        let operation = selection
            .operation
            .as_ref()
            .map(|operation| {
                let name = operation.to_string();
                served_operation(&name, installed)
                    .and_then(|operation| JournalOperation::new(operation.name()).ok())
                    .ok_or(RequestFailure::UnknownLogOperation(name))
            })
            .transpose()?;
        Ok(Self {
            recorder,
            workspace: WorkspaceId::new(&session.to_string()).map_err(|_| failed())?,
            selection,
            operation,
            now,
        })
    }

    fn requested_before(&self) -> Option<i64> {
        self.selection
            .before_sequence
            .as_ref()
            .and_then(Integer::as_i64)
    }

    fn query(&mut self, limit: i64, before: Before) -> Result<QueryPage, RequestFailure> {
        let before = match before {
            Before::Requested => self.requested_before(),
            Before::Ignored => None,
            Before::Sequence(sequence) => Some(sequence),
        };
        let query = Query {
            limit: QueryLimit::new(limit).map_err(|_| failed())?,
            before_sequence: before.and_then(|sequence| Sequence::new(sequence).ok()),
            since: self
                .selection
                .since_ms
                .as_ref()
                .and_then(|since_ms| since(self.now, since_ms)),
            operation: self.operation,
            failed_only: self.selection.failed,
            trace_id: None,
        };
        let journal = self.recorder.journal().ok_or_else(failed)?;
        journal.query(&self.workspace, &query).map_err(|_| {
            self.recorder.latch(self.now);
            failed()
        })
    }

    fn window(&mut self, limit: i64) -> Result<(QueryPage, bool), RequestFailure> {
        let page = self.query(limit, Before::Requested)?;
        let cursor_expired = self
            .requested_before()
            .zip(page.retained_range.oldest_sequence)
            .is_some_and(|(before, oldest)| before < oldest);
        if cursor_expired {
            Ok((self.query(limit, Before::Ignored)?, true))
        } else {
            Ok((page, false))
        }
    }

    fn has_more(&mut self, oldest_sequence: i64) -> Result<bool, RequestFailure> {
        self.query(1, Before::Sequence(oldest_sequence))
            .map(|page| !page.records.is_empty())
    }

    fn next(&mut self, operation: Operation, before: i64) -> Next {
        let mut parts = vec!["betake".to_owned()];
        parts.extend(
            operation
                .command()
                .path
                .iter()
                .map(|word| (*word).to_owned()),
        );
        if self.selection.failed {
            parts.push("--failed".to_owned());
        }
        if let Some(since_ms) = &self.selection.since_ms {
            parts.extend(["--since".to_owned(), format!("{}ms", since_ms.as_str())]);
        }
        if let Some(operation) = self.operation {
            parts.extend(["--operation".to_owned(), operation.as_str().to_owned()]);
        }
        parts.extend(["--before".to_owned(), before.to_string()]);
        if self.selection.full {
            parts.push("--full".to_owned());
        }
        Next {
            before,
            recovery: parts.join(" "),
        }
    }
}

struct Next {
    before: i64,
    recovery: String,
}

impl Next {
    fn write(&self, result: &mut Object) {
        result.insert("next_before", integer(self.before));
        result.insert("recovery", Value::Array(vec![text(self.recovery.as_str())]));
    }
}

fn projected(record: &Record) -> Object {
    let mut object = Object::new();
    for (name, value) in record.projection() {
        object.insert(name, stored(value));
    }
    object
}

fn retained(range: RetainedRange) -> Value {
    let mut object = Object::new();
    object.insert("oldest_sequence", optional_integer(range.oldest_sequence));
    object.insert("newest_sequence", optional_integer(range.newest_sequence));
    Value::Object(object)
}

struct LogList {
    page: QueryPage,
    cursor_expired: bool,
    next: Option<Next>,
}

impl LogList {
    fn to_object(&self) -> Object {
        let mut result = Object::new();
        let records = self.page.records.iter().map(projected).map(Value::Object);
        result.insert("records", Value::Array(records.collect()));
        result.insert("retained_range", retained(self.page.retained_range));
        if self.cursor_expired {
            result.insert("cursor_expired", Value::Bool(true));
        }
        if self.page.pruning_occurred {
            result.insert("pruned", Value::Bool(true));
        }
        if let Some(next) = &self.next {
            next.write(&mut result);
        }
        result
    }
}

pub fn list(
    recorder: &mut Recorder,
    session: SessionId,
    selection: &LogSelection,
    now: Wall,
    installed: Installed,
) -> Result<Object, RequestFailure> {
    let mut reader = Reader::new(recorder, session, selection, now, installed)?;
    let limit = if selection.full {
        MAX_QUERY_RECORDS
    } else {
        LIST_DEFAULT_RECORDS
    };
    let (page, cursor_expired) = reader.window(limit)?;
    let filled = i64::try_from(page.records.len()).is_ok_and(|count| count == limit);
    let oldest = page.records.last().map(|record| record.sequence);
    let next = match oldest {
        Some(oldest) if filled && reader.has_more(oldest)? => {
            Some(reader.next(Operation::LogsList, oldest))
        }
        Some(_) | None => None,
    };
    Ok(LogList {
        page,
        cursor_expired,
        next,
    }
    .to_object())
}

struct LogExport {
    content: String,
    retained_range: RetainedRange,
    cursor_expired: bool,
    next: Option<Next>,
}

impl LogExport {
    fn to_object(&self) -> Object {
        let mut result = Object::new();
        result.insert("content", text(self.content.as_str()));
        result.insert("retained_range", retained(self.retained_range));
        if self.cursor_expired {
            result.insert("cursor_expired", Value::Bool(true));
        }
        if let Some(next) = &self.next {
            next.write(&mut result);
        }
        result
    }
}

pub fn export(
    recorder: &mut Recorder,
    session: SessionId,
    selection: &LogSelection,
    now: Wall,
    installed: Installed,
) -> Result<Object, RequestFailure> {
    let mut reader = Reader::new(recorder, session, selection, now, installed)?;
    let (page, cursor_expired) = reader.window(MAX_QUERY_RECORDS)?;
    let byte_limit = if selection.full {
        HARD_OUTPUT_BYTES
    } else {
        EXPORT_DEFAULT_BYTES
    };
    let mut content = String::new();
    let mut last_selected = None;
    let mut selected = 0;
    for record in &page.records {
        let line = compact(&projected(record))
            .and_then(|line| String::from_utf8(line).ok())
            .ok_or_else(failed)?;
        if content.len() + line.len() + 1 > byte_limit {
            break;
        }
        content.push_str(&line);
        content.push('\n');
        last_selected = Some(record.sequence);
        selected += 1;
    }
    let filled = i64::try_from(page.records.len()).is_ok_and(|count| count == MAX_QUERY_RECORDS);
    let next = match last_selected {
        Some(oldest) if selected < page.records.len() || (filled && reader.has_more(oldest)?) => {
            Some(reader.next(Operation::LogsExport, oldest))
        }
        Some(_) | None => None,
    };
    Ok(LogExport {
        content,
        retained_range: page.retained_range,
        cursor_expired,
        next,
    }
    .to_object())
}
