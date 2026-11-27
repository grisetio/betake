use betake_core::{AdmissionError, ReportWindow, UtcSecond, Wall};
use betake_journal::{
    PageLoadReport, ReportDays, SiteBreaker, Timestamp, UsageReport, WarningKind,
};
use betake_protocol::{FiniteF64, Object, Value};

use crate::failure::RequestFailure;
use crate::json::{cell, integer, list_bytes, rounded, text};
use crate::logs::HARD_OUTPUT_BYTES;
use crate::recorder::Recorder;
use crate::trace::{Running, Trace};

const DEFAULT_LIST_ITEMS: usize = 100;
const RATE_DIGITS: usize = 4;
const MICROS_PER_SECOND: i64 = 1_000_000;

fn failed() -> RequestFailure {
    AdmissionError::JournalFailed.into()
}

fn days(window: ReportWindow) -> Result<ReportDays, RequestFailure> {
    i64::try_from(window.days())
        .ok()
        .and_then(|days| ReportDays::new(days).ok())
        .ok_or_else(failed)
}

fn timestamp(now: Wall) -> Result<Timestamp, RequestFailure> {
    Timestamp::from_unix_micros(now.as_micros()).map_err(|_| failed())
}

fn usage_object(report: &UsageReport) -> Object {
    let mut result = Object::new();
    result.insert("days", integer(report.days.get()));
    let sections = report.sections.iter().map(|(section, rows)| {
        let rows = rows.iter().map(|row| {
            let mut object = Object::new();
            for (name, value) in row {
                object.insert(*name, cell(value));
            }
            Value::Object(object)
        });
        let mut object = Object::new();
        object.insert("name", text(section.as_str()));
        object.insert("rows", Value::Array(rows.collect()));
        Value::Object(object)
    });
    result.insert("sections", Value::Array(sections.collect()));
    result
}

pub fn usage(
    recorder: &mut Recorder,
    window: ReportWindow,
    now: Wall,
) -> Result<Object, RequestFailure> {
    let journal = recorder.journal().ok_or_else(failed)?;
    let report = journal
        .usage_report(days(window)?, timestamp(now)?)
        .map_err(|_| failed())?;
    Ok(usage_object(&report))
}

fn counted<'a>(counts: impl Iterator<Item = (&'a str, i64)>) -> Value {
    let mut object = Object::new();
    for (name, count) in counts {
        object.insert(name, integer(count));
    }
    Value::Object(object)
}

fn rows(report: &PageLoadReport) -> Vec<Value> {
    report
        .rows
        .iter()
        .map(|row| {
            let mut object = Object::new();
            object.insert("site", text(row.site.as_str()));
            object.insert("loads", integer(row.loads));
            object.insert(
                "non_ok_rate",
                FiniteF64::new(rounded(row.non_ok_rate(), RATE_DIGITS))
                    .map_or(Value::Null, Value::Float),
            );
            object.insert(
                "classes",
                counted(
                    row.classes
                        .iter()
                        .filter(|(_, count)| *count != 0)
                        .map(|(page_class, count)| (page_class.as_str(), *count)),
                ),
            );
            object.insert(
                "vendors",
                counted(
                    row.vendors
                        .iter()
                        .map(|(vendor, count)| (vendor.as_str(), *count)),
                ),
            );
            if let Some(launch) = &row.launch_config {
                object.insert("launch", text(launch.as_str()));
            }
            Value::Object(object)
        })
        .collect()
}

fn launches(report: &PageLoadReport) -> Vec<Value> {
    report
        .launches
        .iter()
        .map(|launch| {
            let mut object = Object::new();
            object.insert("launch", text(launch.config_id()));
            object.insert("browser_mode", text(launch.browser_mode.as_str()));
            object.insert("browser_build", text(launch.browser_build.as_str()));
            object.insert(
                "addons",
                Value::Array(
                    launch
                        .addons
                        .iter()
                        .map(|addon| text(addon.as_str()))
                        .collect(),
                ),
            );
            object.insert("identity_digest", text(launch.identity_digest.as_str()));
            Value::Object(object)
        })
        .collect()
}

fn pacing(report: &PageLoadReport) -> Vec<Value> {
    report
        .pacing
        .iter()
        .map(|row| {
            let mut object = Object::new();
            object.insert("site", text(row.site.as_str()));
            object.insert("waits", integer(row.waits));
            object.insert("wait_ms", integer(row.wait_ms));
            Value::Object(object)
        })
        .collect()
}

fn open_cooldowns(breakers: &[SiteBreaker], now: Wall) -> Vec<Value> {
    let seconds = now.as_micros().div_euclid(MICROS_PER_SECOND)
        + i64::from(now.as_micros().rem_euclid(MICROS_PER_SECOND) != 0);
    let mut open: Vec<&SiteBreaker> = breakers
        .iter()
        .filter(|breaker| seconds < breaker.reopens_at)
        .collect();
    open.sort_by(|left, right| left.site.cmp(&right.site));
    open.into_iter()
        .filter_map(|breaker| {
            let mut object = Object::new();
            object.insert("site", text(breaker.site.as_str()));
            object.insert("level", integer(breaker.level));
            object.insert(
                "reopens_at",
                text(UtcSecond::new(breaker.reopens_at)?.to_string()),
            );
            Some(Value::Object(object))
        })
        .collect()
}

struct Bound {
    returned_items: usize,
    total_items: usize,
    returned_bytes: usize,
    total_bytes: usize,
}

struct Detection {
    days: ReportDays,
    rows: Vec<Value>,
    bound: Option<Bound>,
    launches: Vec<Value>,
    pacing: Vec<Value>,
    cooldowns: Vec<Value>,
    recovery: String,
}

impl Detection {
    fn to_object(&self) -> Object {
        let count = |number: usize| integer(i64::try_from(number).unwrap_or(i64::MAX));
        let mut result = Object::new();
        result.insert("days", integer(self.days.get()));
        result.insert("rows", Value::Array(self.rows.clone()));
        result.insert("launches", Value::Array(self.launches.clone()));
        result.insert("pacing", Value::Array(self.pacing.clone()));
        result.insert("cooldowns", Value::Array(self.cooldowns.clone()));
        if let Some(bound) = &self.bound {
            result.insert("truncated", Value::Bool(true));
            result.insert("returned_items", count(bound.returned_items));
            result.insert("total_items", count(bound.total_items));
            result.insert("returned_bytes", count(bound.returned_bytes));
            result.insert("total_bytes", count(bound.total_bytes));
            result.insert("recovery", Value::Array(vec![text(self.recovery.as_str())]));
        }
        result
    }
}

pub struct DetectionRequest<'a> {
    pub window: ReportWindow,
    pub by_launch: bool,
    pub full: bool,
    pub breakers: &'a [SiteBreaker],
}

pub fn detection(
    recorder: &mut Recorder,
    trace: &mut Trace<Running>,
    request: &DetectionRequest<'_>,
    now: Wall,
) -> Result<Object, RequestFailure> {
    let journal = recorder.journal().ok_or_else(failed)?;
    let report = journal
        .page_load_report(days(request.window)?, request.by_launch, timestamp(now)?)
        .map_err(|_| failed())?;
    let mut rows = rows(&report);
    let total_items = rows.len();
    let total_bytes = list_bytes(&rows).unwrap_or(usize::MAX);
    if request.full && total_bytes > HARD_OUTPUT_BYTES {
        trace.output_limit_exceeded(recorder, now);
        trace.warn(recorder, WarningKind::OutputBound, now);
        return Err(RequestFailure::OutputCeiling);
    }
    let bound = if !request.full && total_items > DEFAULT_LIST_ITEMS {
        rows.truncate(DEFAULT_LIST_ITEMS);
        trace.warn(recorder, WarningKind::OutputTruncated, now);
        Some(Bound {
            returned_items: rows.len(),
            total_items,
            returned_bytes: list_bytes(&rows).unwrap_or(usize::MAX),
            total_bytes,
        })
    } else {
        None
    };
    let by_launch = if request.by_launch {
        " --by-launch"
    } else {
        ""
    };
    Ok(Detection {
        days: report.days,
        rows,
        bound,
        launches: launches(&report),
        pacing: pacing(&report),
        cooldowns: open_cooldowns(request.breakers, now),
        recovery: format!("betake detection report --since DURATION{by_launch} --full"),
    }
    .to_object())
}
