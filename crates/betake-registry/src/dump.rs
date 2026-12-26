use crate::argument::{
    Argument, CommonOption, Count, Milliseconds, Need, POINTER_COORDINATE_LIMIT, Shape, ValueType,
};
use crate::command::{Command, InputLane, Session, commands};
use crate::engine::Installed;
use crate::recovery::{RECOVERY_RULES, RecoveryTag, WARNING_RULES};

enum Json {
    Null,
    Bool(bool),
    Number(u64),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(&'static str, Json)>),
}

impl Json {
    fn text(text: &str) -> Self {
        Self::Text(text.to_owned())
    }

    fn texts<'a>(texts: impl IntoIterator<Item = &'a str>) -> Self {
        Self::List(texts.into_iter().map(Self::text).collect())
    }

    fn optional_text(text: Option<&str>) -> Self {
        text.map_or(Self::Null, Self::text)
    }

    fn count(count: Option<Count>) -> Self {
        count.map_or(Self::Null, |count| Self::Number(count.get()))
    }

    fn milliseconds(milliseconds: Option<Milliseconds>) -> Self {
        milliseconds.map_or(Self::Null, |milliseconds| Self::Number(milliseconds.get()))
    }

    fn tags(tags: &[RecoveryTag]) -> Self {
        Self::texts(tags.iter().map(|tag| tag.name()))
    }

    fn write(&self, out: &mut String, depth: usize) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Self::Number(value) => out.push_str(&value.to_string()),
            Self::Text(text) => write_text(out, text),
            Self::List(items) => write_items(out, depth, ('[', ']'), items, |out, item| {
                item.write(out, depth + 1);
            }),
            Self::Object(fields) => {
                write_items(out, depth, ('{', '}'), fields, |out, (key, value)| {
                    write_text(out, key);
                    out.push_str(": ");
                    value.write(out, depth + 1);
                });
            }
        }
    }
}

fn write_items<T>(
    out: &mut String,
    depth: usize,
    (open, close): (char, char),
    items: &[T],
    mut write: impl FnMut(&mut String, &T),
) {
    out.push(open);
    for (index, item) in items.iter().enumerate() {
        out.push_str(if index == 0 { "\n" } else { ",\n" });
        out.push_str(&"  ".repeat(depth + 1));
        write(out, item);
    }
    if !items.is_empty() {
        out.push('\n');
        out.push_str(&"  ".repeat(depth));
    }
    out.push(close);
}

fn write_text(out: &mut String, text: &str) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\0'..='\u{1f}' => out.push_str(&format!("\\u{:04x}", u32::from(character))),
            other => out.push(other),
        }
    }
    out.push('"');
}

fn argument(argument: &Argument) -> Json {
    let (kind, metavar, flag, value) = match argument.shape {
        Shape::Positional { metavar, value, .. } | Shape::Repeated { metavar, value, .. } => {
            (value.name(), Some(metavar), None, Some(value))
        }
        Shape::Named {
            flag,
            metavar,
            value,
            ..
        } => (value.name(), Some(metavar), Some(flag), Some(value)),
        Shape::Switch { flag, .. } => ("boolean", None, Some(flag), None),
    };
    let max_items = match argument.shape {
        Shape::Repeated { max_items, .. } => Some(max_items),
        Shape::Positional { .. } | Shape::Named { .. } | Shape::Switch { .. } => None,
    };
    let (choices, default, max_duration, maximum) = match value {
        None => (
            &[][..],
            match argument.need() {
                Need::Required => Json::Null,
                Need::Optional => Json::Bool(false),
            },
            None,
            None,
        ),
        Some(ValueType::PositiveInteger { maximum, default }) => {
            (&[][..], Json::count(default), None, Some(maximum))
        }
        Some(ValueType::NonNegativeInteger { maximum }) => {
            (&[][..], Json::Null, None, Some(maximum))
        }
        Some(ValueType::Duration { maximum, default }) => {
            (&[][..], Json::milliseconds(default), Some(maximum), None)
        }
        Some(ValueType::Choice { choices, default }) => {
            (choices, Json::optional_text(default), None, None)
        }
        Some(
            ValueType::Text
            | ValueType::Ref
            | ValueType::Url
            | ValueType::Identifier
            | ValueType::Point
            | ValueType::Offset
            | ValueType::Box
            | ValueType::File
            | ValueType::Engine,
        ) => (&[][..], Json::Null, None, None),
    };
    Json::Object(vec![
        ("name", Json::text(argument.name.name())),
        ("kind", Json::text(kind)),
        ("metavar", Json::optional_text(metavar)),
        ("flags", Json::texts(flag)),
        ("required", Json::Bool(argument.need() == Need::Required)),
        ("choices", Json::texts(choices.iter().copied())),
        ("default", default),
        ("max_duration_ms", Json::milliseconds(max_duration)),
        ("maximum", Json::count(maximum)),
        ("max_items", Json::count(max_items)),
    ])
}

fn options(options: impl IntoIterator<Item = CommonOption>) -> Json {
    Json::texts(options.into_iter().map(CommonOption::name))
}

fn command(command: &Command) -> Json {
    let session = command.session();
    let timeout = command.timeout;
    Json::Object(vec![
        ("path", Json::texts(command.path.iter().copied())),
        ("operation", Json::text(command.operation.name())),
        ("summary", Json::text(command.summary)),
        ("audience", Json::text(command.audience.name())),
        ("kind", Json::text(command.kind.name())),
        (
            "input_lane",
            Json::text(
                session
                    .map_or(InputLane::NotRequired, |session| session.input_lane)
                    .name(),
            ),
        ),
        (
            "gates",
            Json::texts(
                session
                    .map_or(&[][..], |session| session.gates)
                    .iter()
                    .map(|gate| gate.name()),
            ),
        ),
        (
            "arguments",
            Json::List(command.arguments.iter().map(argument).collect()),
        ),
        (
            "declared_common_options",
            options(
                CommonOption::ALL
                    .iter()
                    .copied()
                    .filter(|option| command.common_options.contains(option)),
            ),
        ),
        ("output_bound", Json::text(command.output_bound.name())),
        (
            "output_bound_field",
            Json::optional_text(command.output_bound.field()),
        ),
        ("plain_result", Json::text(command.plain_result.name())),
        (
            "plain_result_field",
            Json::optional_text(command.plain_result.field()),
        ),
        (
            "timeout_default_ms",
            Json::milliseconds(timeout.map(|timeout| timeout.default)),
        ),
        (
            "timeout_ms_per_character",
            Json::Number(
                timeout
                    .and_then(|timeout| timeout.per_text_character)
                    .map_or(0, Milliseconds::get),
            ),
        ),
        (
            "recovery_tags",
            Json::tags(session.map_or(&[], |session| session.recovery_tags)),
        ),
        (
            "targets_existing_tab",
            Json::Bool(session.is_some_and(|session| session.targets_existing_tab)),
        ),
        (
            "mutually_exclusive_arguments",
            Json::List(
                command
                    .exclusive
                    .iter()
                    .map(|group| Json::texts(group.iter().map(|name| name.name())))
                    .collect(),
            ),
        ),
        ("details", Json::text(command.details.unwrap_or_default())),
        (
            "after_handoff",
            Json::optional_text(session.map(|session: &Session| session.after_handoff.name())),
        ),
        (
            "wait_timeout_detail",
            Json::optional_text(timeout.and_then(|timeout| timeout.expiry_detail)),
        ),
        (
            "accepted_common_options",
            options(command.accepted_common_options()),
        ),
        ("syntax", Json::Text(command.syntax())),
    ])
}

fn common_option(option: CommonOption) -> Json {
    Json::Object(vec![
        ("option", Json::text(option.name())),
        ("argument", argument(option.argument())),
        ("summary", Json::optional_text(option.summary())),
    ])
}

pub fn dump() -> String {
    let registry = Json::Object(vec![
        (
            "commands",
            Json::List(
                commands()
                    .filter(|command| command.runs_on().available(Installed::SIGNED_IN))
                    .map(command)
                    .collect(),
            ),
        ),
        (
            "common_options",
            Json::List(
                CommonOption::ALL
                    .iter()
                    .copied()
                    .map(common_option)
                    .collect(),
            ),
        ),
        (
            "shared_options",
            options(
                CommonOption::ALL
                    .iter()
                    .copied()
                    .filter(|option| option.summary().is_some()),
            ),
        ),
        (
            "recovery_arguments",
            Json::Object(
                RecoveryTag::ALL
                    .iter()
                    .map(|tag| {
                        (
                            tag.name(),
                            Json::texts(tag.arguments().iter().map(|name| name.name())),
                        )
                    })
                    .collect(),
            ),
        ),
        (
            "recovery_rules",
            Json::List(
                RECOVERY_RULES
                    .iter()
                    .map(|rule| {
                        Json::Object(vec![
                            ("code", Json::text(rule.code)),
                            (
                                "operation",
                                Json::optional_text(
                                    rule.operation.map(|operation| operation.name()),
                                ),
                            ),
                            ("tags", Json::tags(rule.tags)),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "warning_recovery_rules",
            Json::List(
                WARNING_RULES
                    .iter()
                    .map(|rule| {
                        Json::Object(vec![
                            ("code", Json::text(rule.code)),
                            ("tags", Json::tags(rule.tags)),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "pointer_coordinate_limit",
            Json::Number(u64::from(POINTER_COORDINATE_LIMIT)),
        ),
    ]);
    let mut out = String::new();
    registry.write(&mut out, 0);
    out.push('\n');
    out
}
