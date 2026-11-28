use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::slice2_helpers::{Checks, items, text, write_fixture};
use crate::broker::{open_command_request, receive_message};
use crate::clock;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    Quarantine,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_date_input",
    "DateInputTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "asserts date-input reply and 1 s refusal timing",
    },
    &[LiveCaseSpec::new(
        "test_type_and_fill_key_each_segment_and_report_the_value",
        type_and_fill_key_each_segment_and_report_the_value,
    )
    .quarantined(&[Quarantine {
        issue: 521,
        platforms: &[Platform::Darwin],
    }])],
);

const DATES_PAGE: &str = "dates.html";
const DEADLINE_MS: u64 = 10_000;
const WELL_INSIDE_SECONDS: f64 = 5.0;
const REFUSED_SECONDS: f64 = 1.0;
const EVENT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_millis(DEADLINE_MS * 3);
const ORDER_EVENT: &str = "order";
const KEY_EVENT: &str = "key";
const FIELDS: [(&str, (&str, &str)); 6] = [
    ("date", ("Start date", "date")),
    ("time", ("Start time", "time")),
    ("meeting", ("Meeting", "datetime-local")),
    ("due", ("Due date", "date")),
    ("month", ("Billing month", "month")),
    ("week", ("Sprint week", "week")),
];

const DATES_DOCUMENT: &str = r###"<html><head><title>Fixture Dates</title></head><body><p id="ready">dates ready</p><p><label for="date">Start date</label><input id="date" type="date"></p><p><label for="time">Start time</label><input id="time" type="time"></p><p><label for="meeting">Meeting</label><input id="meeting" type="datetime-local"></p><p><label for="due">Due date</label><input id="due" type="date" value="2024-03-09"></p><p><label for="month">Billing month</label><input id="month" type="month"></p><p><label for="week">Sprint week</label><input id="week" type="week"></p><p><button type="button">Not a field</button></p><script>const record=parts=>{const request=new XMLHttpRequest();request.open('GET','/input-event?value='+encodeURIComponent(parts.join(' ')),false);request.send();};const orders={'date':{year:'numeric',month:'numeric',day:'numeric'},'time':{hour:'numeric',minute:'numeric'},'datetime-local':{year:'numeric',month:'numeric',day:'numeric',hour:'numeric',minute:'numeric'}};for(const field of document.querySelectorAll('input')){if(orders[field.type])record(['order',field.id,...new Intl.DateTimeFormat(undefined,orders[field.type]).formatToParts(Date.now()).map(part=>part.type)]);field.addEventListener('keydown',event=>record([field.id,'key',event.key]));for(const type of ['input','change']){field.addEventListener(type,()=>record([field.id,type,field.value]));}}</script></body></html>"###;

const SEGMENTED_TYPES: [&str; 3] = ["date", "time", "datetime-local"];
const SEGMENT_PARTS: [&str; 7] = [
    "year",
    "month",
    "day",
    "hour",
    "minute",
    "second",
    "dayPeriod",
];
const AM_KEY: &str = "a";
const PM_KEY: &str = "p";
const NOON: u32 = 12;
const FRACTION_DIGITS: usize = 3;

fn width(segment: &str) -> Option<usize> {
    match segment {
        "year" => Some(4),
        "month" | "day" | "hour" | "minute" | "second" => Some(2),
        "millisecond" => Some(3),
        _ => None,
    }
}

struct Cursor<'a> {
    rest: std::str::Chars<'a>,
}

impl Cursor<'_> {
    fn digits(&mut self, least: usize, most: usize) -> Option<String> {
        let mut taken = String::new();
        while taken.len() < most {
            let mut ahead = self.rest.clone();
            match ahead.next() {
                Some(digit) if digit.is_ascii_digit() => {
                    taken.push(digit);
                    self.rest = ahead;
                }
                Some(_) | None => break,
            }
        }
        (taken.len() >= least).then_some(taken)
    }

    fn literal(&mut self, accepted: &[char]) -> Option<()> {
        let mut ahead = self.rest.clone();
        ahead
            .next()
            .filter(|character| accepted.contains(character))?;
        self.rest = ahead;
        Some(())
    }

    fn date(&mut self, parts: &mut Vec<(&'static str, String)>) -> Option<()> {
        parts.push(("year", self.digits(4, 4)?));
        self.literal(&['-'])?;
        parts.push(("month", self.digits(2, 2)?));
        self.literal(&['-'])?;
        parts.push(("day", self.digits(2, 2)?));
        Some(())
    }

    fn time(&mut self, parts: &mut Vec<(&'static str, String)>) -> Option<()> {
        parts.push(("hour", self.digits(2, 2)?));
        self.literal(&[':'])?;
        parts.push(("minute", self.digits(2, 2)?));
        let saved = self.rest.clone();
        let seconds = (|| {
            self.literal(&[':'])?;
            let second = self.digits(2, 2)?;
            let fraction_start = self.rest.clone();
            let fraction = (|| {
                self.literal(&['.'])?;
                self.digits(1, 3)
            })();
            if fraction.is_none() {
                self.rest = fraction_start;
            }
            Some((second, fraction))
        })();
        match seconds {
            Some((second, fraction)) => {
                parts.push(("second", second));
                if let Some(fraction) = fraction {
                    parts.push(("millisecond", fraction));
                }
            }
            None => self.rest = saved,
        }
        Some(())
    }
}

fn value_parts(kind: &str, text: &str) -> Option<BTreeMap<&'static str, u32>> {
    let mut cursor = Cursor {
        rest: text.trim().chars(),
    };
    let mut parts = Vec::new();
    match kind {
        "date" => cursor.date(&mut parts)?,
        "time" => cursor.time(&mut parts)?,
        "datetime-local" => {
            cursor.date(&mut parts)?;
            cursor.literal(&['T', ' '])?;
            cursor.time(&mut parts)?;
        }
        _ => return None,
    }
    if cursor.rest.next().is_some() {
        return None;
    }
    parts
        .into_iter()
        .map(|(name, digits)| {
            let digits = if name == "millisecond" {
                format!("{digits:0<FRACTION_DIGITS$}")
            } else {
                digits
            };
            digits.parse().ok().map(|number| (name, number))
        })
        .collect()
}

fn twelve_hour(hour: u32, segments: &[String]) -> String {
    if hour == 0 {
        let at = |name: &str| segments.iter().position(|segment| segment == name);
        let period_first = at("dayPeriod") < at("hour");
        return if period_first {
            "00".into()
        } else {
            NOON.to_string()
        };
    }
    let shown = if hour <= NOON { hour } else { hour - NOON };
    format!("{shown:02}")
}

fn segment_key(
    segment: &str,
    parts: &BTreeMap<&'static str, u32>,
    segments: &[String],
) -> Result<String, String> {
    let hour = || {
        parts
            .get("hour")
            .copied()
            .ok_or_else(|| "'hour'".to_owned())
    };
    if segment == "dayPeriod" {
        return Ok(if hour()? < NOON { AM_KEY } else { PM_KEY }.to_owned());
    }
    if segment == "hour" && segments.iter().any(|known| known == "dayPeriod") {
        return Ok(twelve_hour(hour()?, segments));
    }
    let digits = width(segment).ok_or_else(|| format!("'{segment}'"))?;
    let value = parts.get(segment).copied().unwrap_or(0);
    Ok(format!("{value:0digits$}"))
}

fn segment_keys(kind: &str, text: &str, segments: &[String]) -> Result<String, String> {
    let parts = value_parts(kind, text).ok_or_else(|| format!("'{text}' is no {kind} value"))?;
    segments
        .iter()
        .map(|segment| segment_key(segment, &parts, segments))
        .collect()
}

struct Entry {
    field: &'static str,
    operation: &'static str,
    text: &'static str,
    value: &'static str,
    events: &'static [&'static str],
}

const BOTH: &[&str] = &["input", "change"];
const INPUT: &[&str] = &["input"];
const ENTRIES: [Entry; 6] = [
    Entry {
        field: "date",
        operation: "page.type",
        text: "2026-11-02",
        value: "2026-11-02",
        events: BOTH,
    },
    Entry {
        field: "time",
        operation: "page.type",
        text: "14:30",
        value: "14:30",
        events: BOTH,
    },
    Entry {
        field: "meeting",
        operation: "page.type",
        text: "2026-11-02T09:05",
        value: "2026-11-02T09:05",
        events: BOTH,
    },
    Entry {
        field: "due",
        operation: "page.fill",
        text: "2027-01-15",
        value: "2027-01-15",
        events: BOTH,
    },
    Entry {
        field: "month",
        operation: "page.type",
        text: "2026-11",
        value: "2026-11",
        events: INPUT,
    },
    Entry {
        field: "week",
        operation: "page.type",
        text: "2026-W45",
        value: "2026-W45",
        events: INPUT,
    },
];

static REQUESTS: AtomicU64 = AtomicU64::new(0);

fn field_of(name: &str) -> CaseOutcome<(&'static str, &'static str)> {
    FIELDS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, field)| *field)
        .ok_or_else(|| CaseError::error("KeyError", name))
}

fn type_and_fill_key_each_segment_and_report_the_value(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let url = write_fixture(ctx, DATES_PAGE, DATES_DOCUMENT)?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let tab_id = text(&ctx.session_result(&session, &["tab", "new", &url])?["tab_id"]);
        ctx.session_result(&session, &["wait", "--text", "dates ready"])?;
        let orders = page_orders(ctx)?;

        for entry in &ENTRIES {
            let (label, kind) = field_of(entry.field)?;
            let name = format!("field='{}', operation='{}'", entry.field, entry.operation);
            ctx.subtest(&name, |ctx| {
                let field = label_ref(ctx, &session, label)?;
                ctx.pages.clear_input_events();
                let began = clock::now();
                let terminal = request(
                    ctx,
                    &session,
                    entry.operation,
                    json!({"tab_id": tab_id, "ref": field, "text": entry.text}),
                )?;
                let elapsed = clock::seconds_since(began);
                ctx.assert_eq_shown("succeeded", &terminal["status"], &terminal)?;
                let result = &terminal["result"];
                ctx.assert_eq_shown(entry.value, &result["value"], result)?;
                ctx.assert_less(elapsed, WELL_INSIDE_SECONDS, "")?;
                ctx.assert_eq(
                    json!({"value": entry.value}),
                    ctx.session_result(&session, &["get", "value", &field])?,
                )?;
                for event in entry.events {
                    let wanted = format!("{} {event} {}", entry.field, entry.value);
                    let arrived = ctx.pages.wait_for_input_event(&wanted, EVENT_TIMEOUT);
                    ctx.assert_true(arrived, &json!(ctx.pages.input_events()).to_string())?;
                }
                if entry.operation == "page.type" && SEGMENTED_TYPES.contains(&kind) {
                    let segments = orders
                        .get(entry.field)
                        .ok_or_else(|| CaseError::error("KeyError", entry.field))?;
                    let keys = segment_keys(kind, entry.text, segments)
                        .map_err(|error| CaseError::error("ValueError", error))?;
                    ctx.assert_eq(keys, keys_of(ctx, entry.field))?;
                }
                Ok(())
            });
        }

        let button = role_ref(ctx, &session, "button", "Not a field")?;
        let date = label_ref(ctx, &session, "Start date")?;
        for (reference, operation, typed) in [
            (&button, "page.type", "2026-11-02"),
            (&button, "page.fill", "2026-11-02"),
            (&date, "page.type", "11/02/2026"),
            (&date, "page.type", "2026-13-02"),
        ] {
            ctx.subtest(&format!("refused='{operation}', text='{typed}'"), |ctx| {
                ctx.pages.clear_input_events();
                let began = clock::now();
                let terminal = request(
                    ctx,
                    &session,
                    operation,
                    json!({"tab_id": tab_id, "ref": reference, "text": typed}),
                )?;
                let elapsed = clock::seconds_since(began);
                ctx.assert_eq_shown("failed", &terminal["status"], &terminal)?;
                let error = &terminal["error"];
                ctx.assert_eq_shown("invalid_target", &error["code"], error)?;
                ctx.assert_less(elapsed, REFUSED_SECONDS, "")?;
                ctx.assert_eq(Vec::<String>::new(), ctx.pages.input_events())
            });
        }
        Ok(())
    })
}

fn page_orders(ctx: &CaseContext<'_>) -> CaseOutcome<BTreeMap<String, Vec<String>>> {
    let mut orders = BTreeMap::new();
    for event in ctx.pages.input_events() {
        let mut words = event.split(' ');
        let (Some(kind), Some(name)) = (words.next(), words.next()) else {
            return Err(CaseError::error(
                "ValueError",
                format!("not enough values to unpack in {event}"),
            ));
        };
        if kind == ORDER_EVENT {
            let parts = words
                .filter(|part| SEGMENT_PARTS.contains(part))
                .map(str::to_owned)
                .collect();
            orders.insert(name.to_owned(), parts);
        }
    }
    let segmented: BTreeSet<&str> = FIELDS
        .iter()
        .filter(|(_, (_, kind))| SEGMENTED_TYPES.contains(kind))
        .map(|(name, _)| *name)
        .collect();
    let ordered: BTreeSet<&str> = orders.keys().map(String::as_str).collect();
    ctx.assert_eq_msg(
        segmented,
        ordered,
        &json!(ctx.pages.input_events()).to_string(),
    )?;
    Ok(orders)
}

fn keys_of(ctx: &CaseContext<'_>, field: &str) -> String {
    let prefix = format!("{field} {KEY_EVENT} ");
    ctx.pages
        .input_events()
        .iter()
        .filter_map(|event| event.strip_prefix(prefix.as_str()))
        .collect()
}

fn request(
    ctx: &CaseContext<'_>,
    session: &str,
    operation: &str,
    arguments: Value,
) -> CaseOutcome<Value> {
    let mut arguments = match arguments {
        Value::Object(arguments) => arguments,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            Map::new()
        }
    };
    arguments.insert("timeout_ms".into(), Value::from(DEADLINE_MS));
    let request_id = format!("{operation}-{}", REQUESTS.fetch_add(1, Ordering::Relaxed));
    let mut connection = open_command_request(
        &ctx.socket_path(),
        Some(session),
        &request_id,
        operation,
        Value::Object(arguments),
        REQUEST_TIMEOUT,
        false,
    )?;
    let accepted = receive_message(&mut connection)?;
    ctx.assert_eq_shown("accepted", &accepted["type"], &accepted)?;
    Ok(receive_message(&mut connection)?)
}

fn label_ref(ctx: &CaseContext<'_>, session: &str, label: &str) -> CaseOutcome<String> {
    only_ref(
        ctx,
        &ctx.session_result(session, &["find", "label", label, "--json"])?,
    )
}

fn role_ref(ctx: &CaseContext<'_>, session: &str, role: &str, name: &str) -> CaseOutcome<String> {
    only_ref(
        ctx,
        &ctx.session_result(session, &["find", "role", role, "--name", name])?,
    )
}

fn only_ref(ctx: &CaseContext<'_>, found: &Value) -> CaseOutcome<String> {
    let matches = items(&found["matches"]);
    ctx.assert_eq_shown(1, matches.len(), &found["matches"])?;
    let reference = matches
        .first()
        .map(|found| text(&found["ref"]))
        .unwrap_or_default();
    Ok(format!(
        "@{}",
        reference.strip_prefix('@').unwrap_or(&reference)
    ))
}

#[cfg(test)]
mod tests {
    use super::segment_keys;

    fn order(segments: &[&str]) -> Vec<String> {
        segments
            .iter()
            .map(|segment| (*segment).to_owned())
            .collect()
    }

    #[test]
    fn each_segment_takes_its_digits_in_the_page_order() {
        assert_eq!(
            Ok("11022026".to_owned()),
            segment_keys("date", "2026-11-02", &order(&["month", "day", "year"]))
        );
        assert_eq!(
            Ok("0230p".to_owned()),
            segment_keys("time", " 14:30 ", &order(&["hour", "minute", "dayPeriod"]))
        );
        assert_eq!(
            Ok("1205a".to_owned()),
            segment_keys("time", "00:05", &order(&["hour", "minute", "dayPeriod"]))
        );
        assert_eq!(
            Ok("a0005".to_owned()),
            segment_keys("time", "00:05", &order(&["dayPeriod", "hour", "minute"]))
        );
        assert_eq!(
            Ok("2026110209050".to_owned()),
            segment_keys(
                "datetime-local",
                "2026-11-02T09:05",
                &order(&["year", "month", "day", "hour", "minute"])
            )
            .map(|keys| keys + "0")
        );
        assert_eq!(
            Ok("093007".to_owned()),
            segment_keys("time", "09:30:07.5", &order(&["hour", "minute", "second"]))
        );
    }

    #[test]
    fn a_value_of_another_shape_is_no_value() {
        assert!(segment_keys("date", "11/02/2026", &order(&["year"])).is_err());
        assert!(segment_keys("time", "14:30:1", &order(&["hour"])).is_err());
        assert!(segment_keys("date", "2026-11-02x", &order(&["year"])).is_err());
    }
}
