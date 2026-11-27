use betake_protocol::{JsonString, Object, Value};
use betake_registry::Operation;

use super::{Invalid, Rendered, invocations, shown_file};
use crate::number::{Number, percent};
use crate::python::{
    boolean, equals_text, get, get_or, integer, integer_or_bool, is_false, is_hashable, is_none,
    is_true, list, mapping, number_or_bool, optional_string, str_of, string, truthy,
};
use crate::streams::Streams;
use crate::text::{Text, text};

const SECURITY_STATUS_FIELDS: [&str; 11] = [
    "line",
    "running_version",
    "newest_version",
    "behind_since",
    "hours_behind",
    "tolerance_hours_left",
    "warning",
    "warning_reason",
    "exploited",
    "unknown",
    "checked_at",
];
const HINT_PHRASES: [(&str, &str); 4] = [
    ("yes", "followed the hint"),
    ("no", "did not follow the hint"),
    ("n/a", "no hint shown"),
    ("unknown", "hint unknown"),
];
const STDERR_PHRASES: [(&str, &str); 3] = [
    ("yes", "stderr discarded"),
    ("no", "stderr kept"),
    ("unknown", "stderr unknown"),
];

fn render_log_continuation(result: &Object, streams: &mut Streams) -> Rendered {
    if is_true(get(result, "cursor_expired")) {
        let oldest = mapping(get(result, "retained_range"))
            .and_then(|retained| integer(get(retained, "oldest_sequence")))
            .ok_or(Invalid::ExpiredCursor)?;
        streams.err(&text!(
            "cursor_expired: oldest retained sequence is ",
            oldest,
            "\n"
        ));
    }
    let (next_before, recovery) = (get(result, "next_before"), get(result, "recovery"));
    if is_none(next_before) && is_none(recovery) {
        return Ok(());
    }
    let recovery = integer(next_before)
        .filter(|next_before| next_before.is_positive())
        .and_then(|_| invocations(recovery))
        .ok_or(Invalid::LogContinuation)?;
    streams.err(&Text::from("More records:\n"));
    for invocation in recovery {
        streams.err(&text!("  ", invocation, "\n"));
    }
    Ok(())
}

pub(super) fn render_log_list(result: &Object, streams: &mut Streams) -> Rendered {
    let records = list(get(result, "records")).ok_or(Invalid::LogList)?;
    for record in records {
        let record = mapping(record).ok_or(Invalid::LogList)?;
        let (
            Some(sequence),
            Some(timestamp),
            Some(event_type),
            Some(operation),
            Some(outcome),
            Some(error_code),
        ) = (
            integer(get(record, "sequence")),
            string(get(record, "timestamp")),
            string(get(record, "event_type")),
            optional_string(get(record, "operation")),
            optional_string(get(record, "outcome")),
            optional_string(get(record, "error_code")),
        )
        else {
            return Err(Invalid::LogList);
        };
        let mut line = text!(sequence, "\t", timestamp, "\t", event_type);
        for field in [operation, outcome, error_code] {
            line.push("\t");
            match field.filter(|field| !field.is_empty()) {
                Some(field) => line.push(field),
                None => line.push("-"),
            }
        }
        streams.out(&text!(line, "\n"));
    }
    if is_true(get(result, "pruned")) {
        streams.err(&Text::from("older records were pruned\n"));
    }
    render_log_continuation(result, streams)
}

pub(super) fn render_log_export(result: &Object, field: &str, streams: &mut Streams) -> Rendered {
    let content = string(get(result, field)).ok_or(Invalid::LogExport)?;
    streams.out(&Text::from(content));
    render_log_continuation(result, streams)
}

fn named(value: &Value) -> Option<&JsonString> {
    string(value).filter(|name| !name.is_empty())
}

fn kind_and_engine(tab: &Object) -> Result<Option<(&JsonString, &JsonString)>, Invalid> {
    match (tab.get("kind"), tab.get("engine")) {
        (None, None) => Ok(None),
        (Some(kind), Some(engine)) => named(kind)
            .zip(named(engine))
            .map(Some)
            .ok_or(Invalid::TabList),
        (Some(_), None) | (None, Some(_)) => Err(Invalid::TabList),
    }
}

pub(super) fn render_tab_list(result: &Object, streams: &mut Streams) -> Rendered {
    let (count, limit) = (get(result, "count"), get(result, "limit"));
    let (Some(tabs), Some(_), Some(_)) = (
        list(get(result, "tabs")),
        integer_or_bool(count),
        integer_or_bool(limit),
    ) else {
        return Err(Invalid::TabList);
    };
    streams.out(&text!("tabs: ", str_of(count), "/", str_of(limit), "\n"));
    for tab in tabs {
        let tab = mapping(tab).ok_or(Invalid::TabList)?;
        let (Some(tab_id), Some(url), Some(title), Some(current), Some(loaded), Some(private)) = (
            string(get(tab, "tab_id")),
            string(get(tab, "url")),
            string(get(tab, "title")),
            boolean(get(tab, "current")),
            boolean(get_or(tab, "loaded", &Value::Bool(true))),
            boolean(get_or(tab, "private", &Value::Bool(false))),
        ) else {
            return Err(Invalid::TabList);
        };
        let mut line = text!(if current { "* " } else { "  " }, tab_id);
        if let Some((kind, engine)) = kind_and_engine(tab)? {
            line.push(text!("\t", kind, " ", engine));
        }
        line.push(text!("\t", url));
        if !title.is_empty() {
            line.push(text!("\t", title));
        }
        if let Some(shown) = shown_file(tab)? {
            line.push(text!("\tfile: ", shown));
        }
        if private {
            line.push("\t(private)");
        }
        if !loaded {
            line.push("\t(not loaded)");
        }
        streams.out(&text!(line, "\n"));
    }
    Ok(())
}

fn field<'a>(row: &'a Object, key: &str) -> Result<&'a Value, Invalid> {
    row.get(key).ok_or(Invalid::UsageReport)
}

fn command_name(operation: &Value) -> String {
    string(operation)
        .and_then(JsonString::to_utf8)
        .and_then(|name| Operation::named(&name))
        .map_or_else(
            || "-".to_owned(),
            |operation| operation.command().path.join(" "),
        )
}

fn or_text(value: &Value, otherwise: &str) -> Text {
    if truthy(value) {
        str_of(value)
    } else {
        Text::from(otherwise)
    }
}

fn counted(bucket: &Value, noun: &str) -> Text {
    let plural = if equals_text(bucket, "1") { "" } else { "s" };
    text!(str_of(bucket), " ", noun, plural)
}

fn outcome_phrase(outcome: &Value, error_code: &Value) -> Text {
    if equals_text(outcome, "succeeded") || !truthy(error_code) {
        str_of(outcome)
    } else {
        text!(str_of(outcome), " ", str_of(error_code))
    }
}

fn phrase(table: &[(&'static str, &'static str)], key: &Value) -> Result<&'static str, Invalid> {
    if !is_hashable(key) {
        return Err(Invalid::UsageReport);
    }
    Ok(table
        .iter()
        .find_map(|(name, phrase)| equals_text(key, name).then_some(*phrase))
        .unwrap_or("-"))
}

#[derive(Clone, Copy)]
enum UsageSection {
    Loops,
    AfterError,
    Recovery,
    Flags,
    Handoff,
    Refs,
    Sites,
    Gaps,
    Skills,
}

impl UsageSection {
    const ALL: [(&'static str, Self); 9] = [
        ("loops", Self::Loops),
        ("after_error", Self::AfterError),
        ("recovery", Self::Recovery),
        ("flags", Self::Flags),
        ("handoff", Self::Handoff),
        ("refs", Self::Refs),
        ("sites", Self::Sites),
        ("gaps", Self::Gaps),
        ("skills", Self::Skills),
    ];

    fn named(name: &Value) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find_map(|(known, section)| equals_text(name, known).then_some(section))
    }

    const fn title(self) -> &'static str {
        match self {
            Self::Loops => "retry loops",
            Self::AfterError => "after an error, the next command on the tab",
            Self::Recovery => "tries until a command of the same kind succeeded",
            Self::Flags => "result flags",
            Self::Handoff => "first successful action after a handoff",
            Self::Refs => "refs used, by the command that minted them",
            Self::Sites => "failures by site (local only)",
            Self::Gaps => "time since the previous command",
            Self::Skills => "commands by betake version and skill",
        }
    }

    fn describe(self, row: &Object) -> Result<Text, Invalid> {
        Ok(match self {
            Self::Loops => text!(
                str_of(field(row, "kind")?),
                " commands failed ",
                or_text(field(row, "error_code")?, "without a code"),
                " 3+ times in a row"
            ),
            Self::AfterError => text!(
                command_name(field(row, "operation")?),
                " failed ",
                or_text(field(row, "error_code")?, "-"),
                ", then ",
                command_name(field(row, "next_operation")?),
                " ",
                outcome_phrase(field(row, "next_outcome")?, field(row, "next_error_code")?),
                ", ",
                phrase(&HINT_PHRASES, field(row, "hint_followed")?)?
            ),
            Self::Recovery => text!(
                str_of(field(row, "kind")?),
                " after ",
                or_text(field(row, "error_code")?, "-"),
                ": ",
                str_of(field(row, "tries")?),
                " tries, then ",
                command_name(field(row, "recovered_by")?),
                " succeeded after ",
                command_name(field(row, "preceded_by")?)
            ),
            Self::Flags => {
                let operation = field(row, "operation")?;
                let named = if truthy(operation) {
                    command_name(operation)
                } else {
                    "no action".to_owned()
                };
                text!(named, ": ", str_of(field(row, "flag")?).replaced('_', ' '))
            }
            Self::Handoff => text!(
                command_name(field(row, "first_action")?),
                " after ",
                str_of(field(row, "gap")?),
                ", ",
                counted(field(row, "refused")?, "action"),
                " refused before it"
            ),
            Self::Refs => text!(
                command_name(field(row, "operation")?),
                " with a ref from ",
                command_name(field(row, "ref_origin")?),
                " ",
                counted(field(row, "ref_age")?, "command"),
                " back: ",
                outcome_phrase(field(row, "outcome")?, field(row, "error_code")?)
            ),
            Self::Sites => text!(
                str_of(field(row, "site")?),
                ": ",
                command_name(field(row, "operation")?),
                " ",
                outcome_phrase(field(row, "outcome")?, field(row, "error_code")?)
            ),
            Self::Gaps => text!(
                str_of(field(row, "gap")?),
                ", ",
                phrase(&STDERR_PHRASES, field(row, "stderr_discarded")?)?
            ),
            Self::Skills => text!(
                "betake ",
                str_of(field(row, "betake_version")?),
                ", skill ",
                str_of(field(row, "skill_hash")?)
            ),
        })
    }
}

pub(super) fn render_usage_report(result: &Object, streams: &mut Streams) -> Rendered {
    let days = get(result, "days");
    let (Some(sections), Some(_)) = (list(get(result, "sections")), integer_or_bool(days)) else {
        return Err(Invalid::UsageReport);
    };
    let mut shown = false;
    for section in sections {
        let section = mapping(section).ok_or(Invalid::UsageReport)?;
        let rows = list(get(section, "rows")).ok_or(Invalid::UsageReport)?;
        let Some(known) = UsageSection::named(get(section, "name")).filter(|_| !rows.is_empty())
        else {
            continue;
        };
        streams.out(&text!(known.title(), "\n"));
        for row in rows {
            let row = mapping(row).ok_or(Invalid::UsageReport)?;
            let count = get(row, "count");
            integer_or_bool(count).ok_or(Invalid::UsageReport)?;
            let line = known.describe(row)?;
            streams.out(&text!("  ", line, ": ", str_of(count), "\n"));
        }
        shown = true;
    }
    if !shown {
        streams.out(&text!(
            "no commands recorded in the last ",
            str_of(days),
            " days\n"
        ));
    }
    Ok(())
}

fn tallies(counts: &Object) -> Text {
    let mut joined = Text::new();
    for (index, (name, count)) in counts.iter().enumerate() {
        if index > 0 {
            joined.push(",");
        }
        joined.push(text!(name, "=", str_of(count)));
    }
    if joined.is_empty() {
        joined.push("-");
    }
    joined
}

fn rows_of<'a>(result: &'a Object, key: &str) -> Result<Vec<&'a Object>, Invalid> {
    match result.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(rows)) => rows
            .iter()
            .map(mapping)
            .collect::<Option<_>>()
            .ok_or(Invalid::DetectionReport),
        Some(Value::Object(rows)) if rows.is_empty() => Ok(Vec::new()),
        Some(Value::String(rows)) if rows.is_empty() => Ok(Vec::new()),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Object(_),
        ) => Err(Invalid::DetectionReport),
    }
}

fn render_tab_separated(
    result: &Object,
    key: &str,
    label: &str,
    columns: [&str; 3],
    streams: &mut Streams,
) -> Rendered {
    for row in rows_of(result, key)? {
        let mut line = Text::from(label);
        for column in columns {
            let value = row.get(column).ok_or(Invalid::DetectionReport)?;
            line.push(text!("\t", str_of(value)));
        }
        streams.out(&text!(line, "\n"));
    }
    Ok(())
}

pub(super) fn render_detection_report(result: &Object, streams: &mut Streams) -> Rendered {
    let (Some(rows), Some(launches)) = (list(get(result, "rows")), list(get(result, "launches")))
    else {
        return Err(Invalid::DetectionReport);
    };
    for row in rows {
        let row = mapping(row).ok_or(Invalid::DetectionReport)?;
        let loads = get(row, "loads");
        let (Some(site), Some(_), Some(rate), Some(classes), Some(vendors)) = (
            string(get(row, "site")),
            integer_or_bool(loads),
            number_or_bool(get(row, "non_ok_rate"))
                .as_ref()
                .and_then(Number::to_float),
            mapping(get(row, "classes")),
            mapping(get(row, "vendors")),
        ) else {
            return Err(Invalid::DetectionReport);
        };
        let launch = row.get("launch").map_or_else(|| Text::from("-"), str_of);
        streams.out(&text!(
            site,
            "\t",
            str_of(loads),
            "\t",
            percent(rate),
            "\t",
            tallies(classes),
            "\t",
            tallies(vendors),
            "\t",
            launch,
            "\n"
        ));
    }
    for launch in launches {
        let launch = mapping(launch).ok_or(Invalid::DetectionReport)?;
        let addons = list(get(launch, "addons")).ok_or(Invalid::DetectionReport)?;
        let mut listed = Text::new();
        for (index, addon) in addons.iter().enumerate() {
            if index > 0 {
                listed.push(",");
            }
            listed.push(str_of(addon));
        }
        if listed.is_empty() {
            listed.push("-");
        }
        streams.out(&text!(
            "launch ",
            str_of(get(launch, "launch")),
            "\t",
            str_of(get(launch, "browser_mode")),
            "\t",
            str_of(get(launch, "browser_build")),
            "\t",
            listed,
            "\t",
            str_of(get(launch, "identity_digest")),
            "\n"
        ));
    }
    render_tab_separated(
        result,
        "cooldowns",
        "cooldown",
        ["site", "level", "reopens_at"],
        streams,
    )?;
    render_tab_separated(
        result,
        "pacing",
        "pacing",
        ["site", "waits", "wait_ms"],
        streams,
    )
}

pub(super) fn render_security_status(result: &Object, streams: &mut Streams) -> Rendered {
    if is_false(get(result, "applies")) {
        streams.out(&Text::from(
            "the security warning applies only to the patched Firefox engine\n",
        ));
        return Ok(());
    }
    for name in SECURITY_STATUS_FIELDS {
        let value = result.get(name).ok_or(Invalid::SecurityStatus)?;
        let shown = match value {
            Value::Array(items) => {
                let mut joined = Text::new();
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        joined.push(", ");
                    }
                    joined.push(str_of(item));
                }
                if joined.is_empty() {
                    joined.push("-");
                }
                joined
            }
            Value::Bool(true) => Text::from("yes"),
            Value::Bool(false) => Text::from("no"),
            Value::Null => Text::from("unknown"),
            Value::Integer(_) | Value::Float(_) | Value::String(_) | Value::Object(_) => {
                str_of(value)
            }
        };
        streams.out(&text!(name, ": ", shown, "\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::{self, Write};
    use std::rc::Rc;

    use betake_protocol::{Integer, JsonString, Object, Value};

    use super::render_tab_list;
    use crate::streams::Streams;

    #[derive(Clone)]
    struct Captured(Rc<RefCell<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn tab(fields: &[(&str, Value)]) -> Value {
        let mut tab = Object::new();
        for (name, value) in fields {
            tab.insert(*name, value.clone());
        }
        Value::Object(tab)
    }

    fn text(value: &str) -> Value {
        Value::String(JsonString::from(value))
    }

    fn rendered(tabs: Vec<Value>) -> Option<String> {
        let mut result = Object::new();
        let count = i64::try_from(tabs.len()).expect("a few tabs");
        result.insert("tabs", Value::Array(tabs));
        result.insert("count", Value::Integer(Integer::from(count)));
        result.insert("limit", Value::Integer(Integer::from(8_i64)));
        let written = Rc::new(RefCell::new(Vec::new()));
        let mut streams = Streams::over(
            Box::new(Captured(Rc::clone(&written))),
            16,
            false,
            Box::new(io::sink()),
            16,
        );
        let valid = render_tab_list(&result, &mut streams).is_ok();
        assert!(streams.finish());
        valid.then(|| String::from_utf8(written.borrow().clone()).expect("UTF-8"))
    }

    fn blank(extra: &[(&str, Value)]) -> Value {
        let mut fields = vec![
            ("tab_id", text("tab-1")),
            ("url", text("about:blank")),
            ("title", text("")),
            ("current", Value::Bool(true)),
        ];
        fields.extend_from_slice(extra);
        tab(&fields)
    }

    #[test]
    fn a_tab_list_with_part_of_a_kind_and_engine_is_invalid() {
        for extra in [
            vec![("kind", text("lab"))],
            vec![("engine", text("chrome"))],
            vec![("kind", text("")), ("engine", text("chrome"))],
            vec![("kind", text("lab")), ("engine", text(""))],
            vec![("kind", Value::Null), ("engine", text("chrome"))],
            vec![("kind", text("lab")), ("engine", Value::Bool(true))],
        ] {
            assert_eq!(None, rendered(vec![blank(&extra)]), "{extra:?}");
        }
        assert_eq!(
            Some("tabs: 1/8\n* tab-1\tlab chrome\tabout:blank\n".to_owned()),
            rendered(vec![blank(&[
                ("kind", text("lab")),
                ("engine", text("chrome"))
            ])])
        );
    }

    #[test]
    fn a_tab_that_names_its_kind_and_engine_lists_them_after_its_id() {
        let mut result = Object::new();
        result.insert(
            "tabs",
            Value::Array(vec![
                tab(&[
                    ("tab_id", text("tab-1")),
                    ("url", text("https://example.com/")),
                    ("title", text("Example Domain")),
                    ("current", Value::Bool(false)),
                    ("kind", text("signed-in")),
                    ("engine", text("firefox")),
                ]),
                tab(&[
                    ("tab_id", text("tab-2")),
                    ("url", text("http://localhost:8000/")),
                    ("title", text("Home")),
                    ("current", Value::Bool(true)),
                    ("kind", text("lab")),
                    ("engine", text("chrome")),
                ]),
                tab(&[
                    ("tab_id", text("tab-3")),
                    ("url", text("about:blank")),
                    ("title", text("")),
                    ("current", Value::Bool(false)),
                ]),
            ]),
        );
        result.insert("count", Value::Integer(Integer::from(3_i64)));
        result.insert("limit", Value::Integer(Integer::from(8_i64)));
        let written = Rc::new(RefCell::new(Vec::new()));
        let mut streams = Streams::over(
            Box::new(Captured(Rc::clone(&written))),
            16,
            false,
            Box::new(io::sink()),
            16,
        );
        render_tab_list(&result, &mut streams).expect("a valid tab list");
        assert!(streams.finish());
        assert_eq!(
            "tabs: 3/8\n  tab-1\tsigned-in firefox\thttps://example.com/\tExample Domain\n* \
             tab-2\tlab chrome\thttp://localhost:8000/\tHome\n  tab-3\tabout:blank\n",
            String::from_utf8(written.borrow().clone()).expect("UTF-8")
        );
    }
}
