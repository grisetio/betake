use std::path::Path;

use betake_protocol::{Integer, JsonString, Object, Value};
use betake_registry::{
    Argument, ArgumentName, Command, CommonOption, Component, DataPathSyntax, Engine, Installed,
    Missing, Need, Operation, Refusal, Shape, TabKind, ValueType, commands, python_text,
};
use betake_values::{DataPath, Upload, UploadError};

use crate::values::{self, Problem, ValueRefusal};

const SEPARATOR: &str = "--";
const OPTION_PREFIX: char = '-';
const LONE_DASH: &str = "-";

#[derive(Debug, thiserror::Error)]
pub enum UsageError {
    #[error("argument {0} must be valid UTF-8")]
    UndecodableArgument(usize),
    #[error("unknown help topic: {0}")]
    UnknownHelpTopic(String),
    #[error("a command is required")]
    NoCommand,
    #[error("unknown command: {0}")]
    UnknownCommand(String),
    #[error("arguments match more than one command form")]
    SeveralForms,
    #[error("arguments do not match {0}")]
    NoForm(String),
    #[error("unrecognized option: {0}")]
    UnrecognizedOption(String),
    #[error("option used more than once: {0}")]
    RepeatedOption(String),
    #[error("option requires a value: {0}")]
    OptionWithoutValue(String),
    #[error("required option missing: {0}")]
    RequiredOptionMissing(&'static str),
    #[error("positional arguments do not match the command syntax")]
    Positionals,
    #[error(transparent)]
    Value(#[from] ValueRefusal),
    #[error(transparent)]
    Upload(#[from] UploadError),
    #[error("{} must be valid UTF-8", .0.name())]
    UndecodableValue(ArgumentName),
    #[error(transparent)]
    Refused(#[from] Refusal),
    #[error("{path} needs {needs}, which this installation does not have{instead}")]
    NotInstalled {
        path: String,
        needs: String,
        instead: String,
    },
    #[error("{label} must be one of: {offered}")]
    EngineNotOffered {
        label: &'static str,
        offered: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCommand {
    pub command: &'static Command,
    pub arguments: Object,
    pub json: bool,
    pub debug: bool,
}

#[derive(Debug, Clone, Default)]
struct Given(Vec<(ArgumentName, Value)>);

impl Given {
    fn get(&self, name: ArgumentName) -> Option<&Value> {
        self.0
            .iter()
            .find_map(|(given, value)| (*given == name).then_some(value))
    }

    fn has(&self, name: ArgumentName) -> bool {
        self.get(name).is_some()
    }

    fn set(&mut self, name: ArgumentName, value: Value) {
        self.remove(name);
        self.0.push((name, value));
    }

    fn remove(&mut self, name: ArgumentName) -> Option<Value> {
        let index = self.0.iter().position(|(given, _)| *given == name)?;
        Some(self.0.remove(index).1)
    }

    fn object(&self) -> Object {
        let mut object = Object::new();
        for (name, value) in &self.0 {
            object.insert(name.name(), value.clone());
        }
        object
    }
}

struct PathSyntax;

impl DataPathSyntax for PathSyntax {
    fn check(&self, path: &JsonString) -> Result<(), String> {
        DataPath::parse(&path.to_string())
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

#[derive(Debug, Clone, Copy)]
enum Raw<'a> {
    Switch,
    Text(&'a str),
}

struct Scanned<'a> {
    options: Vec<(ArgumentName, Raw<'a>)>,
    positionals: Vec<&'a str>,
}

fn takes_a_dashed_value(argument: &Argument) -> bool {
    values::value_type(argument).is_some_and(|(_, value)| value == ValueType::Offset)
}

fn scan<'a>(
    declared: &[&'static Argument],
    tokens: &'a [String],
) -> Result<Scanned<'a>, UsageError> {
    let mut scanned = Scanned {
        options: Vec::new(),
        positionals: Vec::new(),
    };
    let mut options_enabled = true;
    let mut rest = tokens.iter().map(String::as_str);
    while let Some(token) = rest.next() {
        if options_enabled && token == SEPARATOR {
            options_enabled = false;
            continue;
        }
        if !options_enabled || !token.starts_with(OPTION_PREFIX) {
            scanned.positionals.push(token);
            continue;
        }
        let argument = declared
            .iter()
            .find(|argument| argument.flag() == Some(token))
            .ok_or_else(|| UsageError::UnrecognizedOption(token.to_owned()))?;
        if scanned
            .options
            .iter()
            .any(|(name, _)| *name == argument.name)
        {
            return Err(UsageError::RepeatedOption(token.to_owned()));
        }
        if values::value_type(argument).is_none() {
            scanned.options.push((argument.name, Raw::Switch));
            continue;
        }
        let missing = || UsageError::OptionWithoutValue(token.to_owned());
        let mut value = rest.next().ok_or_else(missing)?;
        if value == SEPARATOR {
            value = rest.next().ok_or_else(missing)?;
            options_enabled = false;
        } else if value.starts_with(OPTION_PREFIX)
            && value != LONE_DASH
            && !takes_a_dashed_value(argument)
        {
            return Err(missing());
        }
        scanned.options.push((argument.name, Raw::Text(value)));
    }
    Ok(scanned)
}

struct Search<'a> {
    arguments: &'a [&'static Argument],
    raw: &'a [&'a str],
    assigned: Vec<(ArgumentName, Value)>,
    found: Option<Given>,
    refused_url: Option<ValueRefusal>,
}

impl Search<'_> {
    fn visit(&mut self, argument_index: usize, value_index: usize) {
        if self.found.is_some() {
            return;
        }
        let Some(argument) = self.arguments.get(argument_index) else {
            if value_index == self.raw.len() {
                self.found = Some(Given(self.assigned.clone()));
            }
            return;
        };
        if let Some(raw) = self.raw.get(value_index) {
            match values::parse(argument, raw) {
                Ok(value) => {
                    self.assigned.push((argument.name, value));
                    self.visit(argument_index + 1, value_index + 1);
                    self.assigned.pop();
                }
                Err(refusal) => {
                    if matches!(refusal.problem, Problem::Url(_)) && self.refused_url.is_none() {
                        self.refused_url = Some(refusal);
                    }
                }
            }
        }
        if argument.need() == Need::Optional {
            self.visit(argument_index + 1, value_index);
        }
    }
}

fn assign(arguments: &[&'static Argument], raw: &[&str]) -> Result<Given, UsageError> {
    let mut search = Search {
        arguments,
        raw,
        assigned: Vec::new(),
        found: None,
        refused_url: None,
    };
    search.visit(0, 0);
    match (search.found, search.refused_url) {
        (Some(found), _) => Ok(found),
        (None, Some(refusal)) => Err(refusal.into()),
        (None, None) => Err(UsageError::Positionals),
    }
}

fn repeated(positionals: &[&'static Argument]) -> Option<(&'static Argument, u64)> {
    positionals
        .iter()
        .find_map(|argument| match argument.shape {
            Shape::Repeated { max_items, .. } => Some((*argument, max_items.get())),
            Shape::Positional { .. } | Shape::Named { .. } | Shape::Switch { .. } => None,
        })
}

fn positional_values(
    command: &Command,
    positionals: &[&'static Argument],
    raw: &[&str],
    installed: Installed,
) -> Result<Given, UsageError> {
    let no_form = || UsageError::NoForm(command.syntax_on(installed));
    if let Some((variadic, max_items)) = repeated(positionals) {
        if !u64::try_from(raw.len()).is_ok_and(|count| (1..=max_items).contains(&count)) {
            return Err(no_form());
        }
        let items = raw
            .iter()
            .map(|item| values::parse(variadic, item))
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(Given(vec![(variadic.name, Value::Array(items))]));
    }
    let required = positionals
        .iter()
        .filter(|argument| argument.need() == Need::Required)
        .count();
    if raw.len() < required || raw.len() > positionals.len() {
        return Err(no_form());
    }
    assign(positionals, raw)
}

fn text(text: &str) -> Value {
    Value::String(JsonString::from(text))
}

fn upload(name: ArgumentName, path: &str) -> Result<Value, UsageError> {
    let read = Upload::read(Path::new(path))?;
    let undecodable = || UsageError::UndecodableValue(name);
    let mut file = Object::new();
    file.insert("name", text(read.name().to_str().ok_or_else(undecodable)?));
    file.insert("path", text(read.path().to_str().ok_or_else(undecodable)?));
    file.insert("content", text(&read.content_base64()));
    Ok(Value::Object(file))
}

fn read_files(positionals: &[&'static Argument], given: &mut Given) -> Result<(), UsageError> {
    for argument in positionals {
        let is_file =
            values::value_type(argument).is_some_and(|(_, value)| value == ValueType::File);
        if let Some(Value::String(path)) = given.get(argument.name)
            && is_file
        {
            let read = upload(argument.name, &path.to_string())?;
            given.set(argument.name, read);
        }
    }
    Ok(())
}

fn integer(number: u64) -> Value {
    Value::Integer(Integer::from(number))
}

fn default_of(argument: &Argument) -> Option<Value> {
    match argument.shape {
        Shape::Switch { need, .. } => match need {
            Need::Optional => Some(Value::Bool(false)),
            Need::Required => None,
        },
        Shape::Positional { value, .. }
        | Shape::Repeated { value, .. }
        | Shape::Named { value, .. } => match value {
            ValueType::PositiveInteger { default, .. } => default.map(|count| integer(count.get())),
            ValueType::Duration { default, .. } => {
                default.map(|milliseconds| integer(milliseconds.get()))
            }
            ValueType::Choice { default, .. } => default.map(text),
            ValueType::Text
            | ValueType::Ref
            | ValueType::Url
            | ValueType::Identifier
            | ValueType::NonNegativeInteger { .. }
            | ValueType::Point
            | ValueType::Offset
            | ValueType::Box
            | ValueType::File
            | ValueType::Engine => None,
        },
    }
}

fn default_timeout(command: &Command, given: &Given) -> Option<u64> {
    let timeout = command.timeout?;
    let characters = match given.get(ArgumentName::Text) {
        Some(Value::String(text)) => python_text::code_points(text).count(),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Array(_)
            | Value::Object(_),
        )
        | None => 0,
    };
    let per_character = timeout
        .per_text_character
        .map_or(0, |milliseconds| milliseconds.get());
    Some(timeout.default.get().saturating_add(
        per_character.saturating_mul(u64::try_from(characters).unwrap_or(u64::MAX)),
    ))
}

fn with_defaults(command: &Command, given: &Given) -> Object {
    let mut defaulted = given.clone();
    for argument in command.request_arguments() {
        if let Some(default) = default_of(argument)
            && !defaulted.has(argument.name)
        {
            defaulted.set(argument.name, default);
        }
    }
    if let Some(timeout) = default_timeout(command, given)
        && !defaulted.has(ArgumentName::TimeoutMs)
    {
        defaulted.set(ArgumentName::TimeoutMs, integer(timeout));
    }
    for group in command.exclusive {
        if group
            .iter()
            .any(|name| defaulted.get(*name) == Some(&Value::Bool(true)))
        {
            for name in *group {
                if !given.has(*name) {
                    defaulted.remove(*name);
                }
            }
        }
    }
    let mut arguments = Object::new();
    for argument in command.request_arguments() {
        if let Some(value) = defaulted.remove(argument.name) {
            arguments.insert(argument.name.name(), value);
        }
    }
    arguments
}

pub(crate) fn kinds(kinds: &[TabKind]) -> String {
    kinds
        .iter()
        .map(|kind| kind.name())
        .collect::<Vec<_>>()
        .join(" or ")
}

pub(crate) fn unavailable(command: &Command, installed: Installed) -> Option<UsageError> {
    let runs_on = command.runs_on();
    let needs = match runs_on.missing(installed)? {
        Missing::Component(Component::Engine(engine)) => format!("the {} engine", engine.name()),
        Missing::Component(Component::Lighthouse) => "Lighthouse".to_owned(),
        Missing::Engine(needed) => format!("a {} engine", kinds(needed)),
    };
    let instead = runs_on
        .elsewhere
        .map(Operation::command)
        .filter(|other| other.runs_on().available(installed))
        .map_or_else(String::new, |other| {
            format!(
                "; on a {} tab, run {}",
                kinds(other.runs_on().tab.kinds()),
                other.syntax_on(installed)
            )
        });
    Some(UsageError::NotInstalled {
        path: command.path.join(" "),
        needs,
        instead,
    })
}

fn choose_engines(
    command: &Command,
    installed: Installed,
    given: &mut Given,
) -> Result<(), UsageError> {
    let offered: Vec<&'static str> = command
        .offered_engines(installed)
        .map(Engine::name)
        .collect();
    for argument in command.arguments {
        let Some((label, ValueType::Engine)) = values::value_type(argument) else {
            continue;
        };
        match given.get(argument.name) {
            Some(Value::String(chosen)) if offered.contains(&chosen.to_string().as_str()) => {}
            Some(_) => {
                return Err(UsageError::EngineNotOffered {
                    label,
                    offered: offered.join(", "),
                });
            }
            None => {
                if let Some(first) = offered.first() {
                    given.set(argument.name, text(first));
                }
            }
        }
    }
    Ok(())
}

fn parse_form(
    command: &'static Command,
    tokens: &[String],
    installed: Installed,
) -> Result<ParsedCommand, UsageError> {
    let (options, positionals): (Vec<&'static Argument>, Vec<&'static Argument>) = command
        .arguments
        .iter()
        .partition(|argument| argument.flag().is_some());
    let options: Vec<&'static Argument> = options
        .into_iter()
        .chain(
            command
                .accepted_common_options()
                .map(CommonOption::argument),
        )
        .collect();
    let scanned = scan(&options, tokens)?;
    let mut given = positional_values(command, &positionals, &scanned.positionals, installed)?;
    for option in &options {
        match scanned
            .options
            .iter()
            .find(|(name, _)| *name == option.name)
        {
            Some((_, Raw::Switch)) => given.set(option.name, Value::Bool(true)),
            Some((_, Raw::Text(raw))) => given.set(option.name, values::parse(option, raw)?),
            None => {
                if let (Need::Required, Some(flag)) = (option.need(), option.flag()) {
                    return Err(UsageError::RequiredOptionMissing(flag));
                }
            }
        }
    }
    let json = given.remove(ArgumentName::Json) == Some(Value::Bool(true));
    let debug = given.remove(ArgumentName::Debug) == Some(Value::Bool(true));
    choose_engines(command, installed, &mut given)?;
    read_files(&positionals, &mut given)?;
    command.check(&given.object(), &PathSyntax)?;
    Ok(ParsedCommand {
        command,
        arguments: with_defaults(command, &given),
        json,
        debug,
    })
}

pub(crate) fn starts(tokens: &[String], path: &[&str]) -> bool {
    tokens.len() >= path.len() && path.iter().zip(tokens).all(|(word, token)| word == token)
}

pub fn parse_command(tokens: &[String], installed: Installed) -> Result<ParsedCommand, UsageError> {
    if tokens.is_empty() {
        return Err(UsageError::NoCommand);
    }
    let named = || commands().filter(|command| starts(tokens, command.path));
    let longest = named()
        .map(|command| command.path.len())
        .max()
        .ok_or_else(|| UsageError::UnknownCommand(tokens.join(" ")))?;
    let named_forms: Vec<&'static Command> = named()
        .filter(|command| command.path.len() == longest)
        .collect();
    let forms: Vec<&'static Command> = named_forms
        .iter()
        .copied()
        .filter(|command| command.runs_on().available(installed))
        .collect();
    if forms.is_empty()
        && let Some(error) = named_forms
            .first()
            .and_then(|command| unavailable(command, installed))
    {
        return Err(error);
    }
    let rest = tokens.get(longest..).unwrap_or_default();
    let mut successes = Vec::new();
    let mut failures = Vec::new();
    for command in &forms {
        match parse_form(command, rest, installed) {
            Ok(parsed) => successes.push(parsed),
            Err(error) => failures.push(error),
        }
    }
    match (successes.pop(), failures.pop()) {
        (Some(parsed), _) if successes.is_empty() => Ok(parsed),
        (Some(_), _) => Err(UsageError::SeveralForms),
        (None, Some(error)) if failures.is_empty() => Err(error),
        (None, Some(error)) => {
            failures.push(error);
            Err(telling_failure(failures).unwrap_or_else(|| {
                UsageError::NoForm(
                    forms
                        .iter()
                        .map(|command| command.syntax_on(installed))
                        .collect::<Vec<_>>()
                        .join(" or "),
                )
            }))
        }
        (None, None) => Err(UsageError::NoForm(
            forms
                .iter()
                .map(|command| command.syntax_on(installed))
                .collect::<Vec<_>>()
                .join(" or "),
        )),
    }
}

const fn misshapen(error: &UsageError) -> bool {
    matches!(
        error,
        UsageError::NoForm(_)
            | UsageError::UnrecognizedOption(_)
            | UsageError::RepeatedOption(_)
            | UsageError::OptionWithoutValue(_)
            | UsageError::RequiredOptionMissing(_)
            | UsageError::Positionals
    )
}

fn telling_failure(mut failures: Vec<UsageError>) -> Option<UsageError> {
    let shown: Vec<String> = failures.iter().map(ToString::to_string).collect();
    if shown.windows(2).all(|pair| pair.first() == pair.last()) {
        return failures.pop();
    }
    let mut fitting: Vec<UsageError> = failures
        .into_iter()
        .filter(|error| !misshapen(error))
        .collect();
    match fitting.len() {
        1 => fitting.pop(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use betake_protocol::{Object, decode_payload};
    use betake_registry::{Installed, Operation};

    use super::{UsageError, parse_command};

    fn parsed(line: &str) -> Result<(Operation, Object), UsageError> {
        let tokens: Vec<String> = line.split(' ').map(str::to_owned).collect();
        parse_command(&tokens, Installed::SIGNED_IN)
            .map(|parsed| (parsed.command.operation, parsed.arguments))
    }

    fn sent(operation: Operation, json: &str) -> Result<(Operation, Object), String> {
        Ok((operation, decode_payload(json.as_bytes()).unwrap()))
    }

    fn shown(line: &str) -> Result<(Operation, Object), String> {
        parsed(line).map_err(|error| error.to_string())
    }

    #[test]
    fn capture_takes_an_optional_ref_label_and_way() {
        assert_eq!(
            sent(
                Operation::PageCaptureSecret,
                r#"{"via": "auto", "timeout_ms": 25000, "queue_timeout_ms": 120000}"#
            ),
            shown("capture")
        );
        assert_eq!(
            sent(
                Operation::PageCaptureSecret,
                r#"{"ref": "@e3", "label": "foo", "via": "clipboard", "timeout_ms": 25000, "queue_timeout_ms": 120000}"#
            ),
            shown("capture @e3 --label foo --via clipboard")
        );
        assert_eq!(
            sent(
                Operation::PageCaptureSecret,
                r#"{"ref": "@e3", "via": "dom", "tab_id": "tab-2", "timeout_ms": 25000, "queue_timeout_ms": 120000}"#
            ),
            shown("capture @e3 --via dom --tab tab-2")
        );
    }

    #[test]
    fn capture_reveal_and_end_are_their_own_operations() {
        assert_eq!(
            sent(
                Operation::PageCaptureReveal,
                r#"{"timeout_ms": 25000, "queue_timeout_ms": 120000}"#
            ),
            shown("capture reveal")
        );
        assert_eq!(
            sent(
                Operation::PageCaptureReveal,
                r#"{"ref": "@e12", "timeout_ms": 25000, "queue_timeout_ms": 120000}"#
            ),
            shown("capture reveal @e12")
        );
        assert_eq!(
            sent(
                Operation::PageCaptureEnd,
                r#"{"timeout_ms": 10000, "queue_timeout_ms": 120000}"#
            ),
            shown("capture end")
        );
    }

    #[test]
    fn capture_refuses_another_way_a_bad_label_or_extra_words() {
        for (line, refusal) in [
            (
                "capture @e3 --via screen",
                "auto|clipboard|dom must be one of: auto, clipboard, dom",
            ),
            ("capture --label", "option requires a value: --label"),
            (
                "capture end @e3",
                "arguments do not match betake capture end",
            ),
            ("capture reveal --via dom", "unrecognized option: --via"),
        ] {
            assert_eq!(Err(refusal.to_owned()), shown(line), "{line}");
        }
        assert_eq!(
            Err("LABEL must be 1 to 128 printable characters".to_owned()),
            parse_command(
                &[
                    "capture".to_owned(),
                    "--label".to_owned(),
                    "a\tb".to_owned()
                ],
                Installed::SIGNED_IN
            )
            .map(|parsed| parsed.command.operation)
            .map_err(|error| error.to_string())
        );
    }

    #[test]
    fn diagnostics_capture_is_not_a_secret_capture() {
        assert_eq!(
            Ok(Operation::DiagnosticsCaptureStart),
            shown("diagnostics capture start --operation page.read --duration 60m --next-failure")
                .map(|(operation, _)| operation)
        );
        assert_eq!(
            Ok(Operation::DiagnosticsCaptureStatus),
            shown("diagnostics capture status").map(|(operation, _)| operation)
        );
    }

    #[test]
    fn fetch_continuation_with_dashed_find_pattern_keeps_private() {
        for (line, pattern) in [
            (
                "fetch https://example.com/a --from 8000 --private --find -- --",
                "--",
            ),
            (
                "fetch https://example.com/a --from 8000 --private --find -- --verbose",
                "--verbose",
            ),
            (
                "fetch https://example.com/a --from 8000 --private --find -",
                "-",
            ),
        ] {
            let expected = format!(
                r#"{{"urls": ["https://example.com/a"], "from_byte": 8000, "find": "{pattern}", "private": true, "full": false, "timeout_ms": 90000, "queue_timeout_ms": 120000}}"#
            );
            assert_eq!(sent(Operation::WebFetch, &expected), shown(line), "{line}");
        }
    }
}
