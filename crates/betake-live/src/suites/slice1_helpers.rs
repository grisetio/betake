use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::broker::{client_environment, project_cli};
use crate::clock;
use crate::engine::process_environ;
use crate::fixtures::{LOOPBACK, Request, Response, read_request};
use crate::harness::PROCESS_TIMEOUT;
use crate::registry::{CaseContext, CaseError, CaseOutcome, shown};
use crate::run::run_captured;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClassItem {
    Char(char),
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

impl ClassItem {
    fn holds(self, character: char) -> bool {
        match self {
            Self::Char(known) => known == character,
            Self::Range(low, high) => (low..=high).contains(&character),
            Self::Digit(positive) => character.is_numeric() == positive,
            Self::Word(positive) => (character.is_alphanumeric() || character == '_') == positive,
            Self::Space(positive) => character.is_whitespace() == positive,
        }
    }
}

#[derive(Debug, Clone)]
enum Node {
    Literal(char),
    AnyButNewline,
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
    LineStart,
    LineEnd,
    WordBoundary,
    Group {
        index: Option<usize>,
        alternatives: Vec<Vec<Node>>,
    },
    Repeat {
        node: Box<Node>,
        bounds: Bounds,
    },
    LookAhead {
        negated: bool,
        alternatives: Vec<Vec<Node>>,
    },
    LookBehind {
        negated: bool,
        node: Box<Node>,
    },
}

#[derive(Debug, Clone, Copy)]
struct Bounds {
    min: usize,
    max: Option<usize>,
    lazy: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct Flags {
    multiline: bool,
    ignore_case: bool,
}

struct Parser {
    chars: Vec<char>,
    at: usize,
    groups: usize,
    flags: Flags,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn next(&mut self) -> Result<char, String> {
        let character = self
            .peek()
            .ok_or_else(|| "the pattern ends too soon".to_owned())?;
        self.at += 1;
        Ok(character)
    }

    fn eat(&mut self, expected: &str) -> bool {
        let wanted: Vec<char> = expected.chars().collect();
        let end = self.at + wanted.len();
        if self.chars.get(self.at..end) == Some(wanted.as_slice()) {
            self.at = end;
            return true;
        }
        false
    }

    fn alternatives(&mut self) -> Result<Vec<Vec<Node>>, String> {
        let mut alternatives = vec![Vec::new()];
        while let Some(character) = self.peek() {
            match character {
                ')' => break,
                '|' => {
                    self.at += 1;
                    alternatives.push(Vec::new());
                }
                _ => {
                    let atom = self.atom()?;
                    let node = self.quantified(atom)?;
                    if let Some(last) = alternatives.last_mut() {
                        last.push(node);
                    }
                }
            }
        }
        Ok(alternatives)
    }

    fn atom(&mut self) -> Result<Node, String> {
        Ok(match self.next()? {
            '.' => Node::AnyButNewline,
            '^' => Node::LineStart,
            '$' => Node::LineEnd,
            '[' => self.class()?,
            '(' => self.group()?,
            '\\' => self.escape()?,
            '*' | '+' | '?' => return Err(format!("nothing to repeat at {}", self.at)),
            other => Node::Literal(other),
        })
    }

    fn escape(&mut self) -> Result<Node, String> {
        let class = |item| Node::Class {
            negated: false,
            items: vec![item],
        };
        Ok(match self.next()? {
            'd' => class(ClassItem::Digit(true)),
            'D' => class(ClassItem::Digit(false)),
            'w' => class(ClassItem::Word(true)),
            'W' => class(ClassItem::Word(false)),
            's' => class(ClassItem::Space(true)),
            'S' => class(ClassItem::Space(false)),
            'b' => Node::WordBoundary,
            'n' => Node::Literal('\n'),
            't' => Node::Literal('\t'),
            other => Node::Literal(other),
        })
    }

    fn class_item(&mut self) -> Result<ClassItem, String> {
        let character = self.next()?;
        if character != '\\' {
            return Ok(ClassItem::Char(character));
        }
        Ok(match self.next()? {
            'd' => ClassItem::Digit(true),
            'D' => ClassItem::Digit(false),
            'w' => ClassItem::Word(true),
            'W' => ClassItem::Word(false),
            's' => ClassItem::Space(true),
            'S' => ClassItem::Space(false),
            'n' => ClassItem::Char('\n'),
            't' => ClassItem::Char('\t'),
            other => ClassItem::Char(other),
        })
    }

    fn class(&mut self) -> Result<Node, String> {
        let negated = self.eat("^");
        let mut items = Vec::new();
        loop {
            if self.eat("]") {
                break;
            }
            let item = self.class_item()?;
            let ranged = self.peek() == Some('-')
                && self.chars.get(self.at + 1).is_some_and(|next| *next != ']');
            match (item, ranged) {
                (ClassItem::Char(low), true) => {
                    self.at += 1;
                    match self.class_item()? {
                        ClassItem::Char(high) => items.push(ClassItem::Range(low, high)),
                        ClassItem::Range(..)
                        | ClassItem::Digit(_)
                        | ClassItem::Word(_)
                        | ClassItem::Space(_) => return Err("a bad character range".into()),
                    }
                }
                (item, _) => items.push(item),
            }
        }
        Ok(Node::Class { negated, items })
    }

    fn closed(&mut self) -> Result<Vec<Vec<Node>>, String> {
        let alternatives = self.alternatives()?;
        if !self.eat(")") {
            return Err("a group is not closed".into());
        }
        Ok(alternatives)
    }

    fn group(&mut self) -> Result<Node, String> {
        if self.eat("?:") {
            return Ok(Node::Group {
                index: None,
                alternatives: self.closed()?,
            });
        }
        for (opening, negated) in [("?!", true), ("?=", false)] {
            if self.eat(opening) {
                return Ok(Node::LookAhead {
                    negated,
                    alternatives: self.closed()?,
                });
            }
        }
        for (opening, negated) in [("?<!", true), ("?<=", false)] {
            if self.eat(opening) {
                let mut alternatives = self.closed()?;
                let single = match alternatives.as_mut_slice() {
                    [only] if only.len() == 1 => only.pop(),
                    _ => None,
                };
                let Some(node) = single else {
                    return Err("a lookbehind must hold one character".into());
                };
                return Ok(Node::LookBehind {
                    negated,
                    node: Box::new(node),
                });
            }
        }
        if self.eat("?") {
            loop {
                match self.next()? {
                    'm' => self.flags.multiline = true,
                    'i' => self.flags.ignore_case = true,
                    ')' => break,
                    other => return Err(format!("an unknown flag {other}")),
                }
            }
            return Ok(Node::Group {
                index: None,
                alternatives: vec![Vec::new()],
            });
        }
        self.groups += 1;
        let index = self.groups;
        Ok(Node::Group {
            index: Some(index),
            alternatives: self.closed()?,
        })
    }

    fn quantified(&mut self, atom: Node) -> Result<Node, String> {
        let (min, max) = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some(_) | None => return Ok(atom),
        };
        self.at += 1;
        let lazy = self.eat("?");
        if matches!(self.peek(), Some('*' | '+')) {
            return Err(format!("multiple repeat at {}", self.at));
        }
        Ok(Node::Repeat {
            node: Box::new(atom),
            bounds: Bounds { min, max, lazy },
        })
    }
}

type Captures = Vec<Option<(usize, usize)>>;

struct Matcher<'t> {
    text: &'t [char],
    flags: Flags,
}

impl Matcher<'_> {
    fn same(&self, wanted: char, found: char) -> bool {
        if self.flags.ignore_case {
            wanted.to_lowercase().eq(found.to_lowercase())
        } else {
            wanted == found
        }
    }

    fn step(&self, node: &Node, at: usize) -> Option<usize> {
        let current = self.text.get(at).copied();
        match node {
            Node::Literal(wanted) => current
                .filter(|found| self.same(*wanted, *found))
                .map(|_| at + 1),
            Node::AnyButNewline => current.filter(|found| *found != '\n').map(|_| at + 1),
            Node::Class { negated, items } => current
                .filter(|found| items.iter().any(|item| item.holds(*found)) != *negated)
                .map(|_| at + 1),
            Node::LineStart => {
                let starts = at == 0
                    || (self.flags.multiline
                        && at.checked_sub(1).and_then(|before| self.text.get(before))
                            == Some(&'\n'));
                starts.then_some(at)
            }
            Node::LineEnd => {
                let ends = at == self.text.len()
                    || (current == Some('\n')
                        && (self.flags.multiline || at + 1 == self.text.len()));
                ends.then_some(at)
            }
            Node::WordBoundary => {
                let word = |index: Option<usize>| {
                    index
                        .and_then(|index| self.text.get(index))
                        .is_some_and(|found| ClassItem::Word(true).holds(*found))
                };
                (word(at.checked_sub(1)) != word(Some(at))).then_some(at)
            }
            Node::LookBehind { negated, node } => {
                let behind = at
                    .checked_sub(1)
                    .is_some_and(|before| self.step(node, before) == Some(at));
                (behind != *negated).then_some(at)
            }
            Node::Group { .. } | Node::Repeat { .. } | Node::LookAhead { .. } => None,
        }
    }

    fn sequence(
        &self,
        nodes: &[Node],
        at: usize,
        captures: &mut Captures,
        then: &mut dyn FnMut(usize, &mut Captures) -> bool,
    ) -> bool {
        let Some((node, rest)) = nodes.split_first() else {
            return then(at, captures);
        };
        match node {
            Node::Group {
                index,
                alternatives,
            } => alternatives.iter().any(|alternative| {
                self.sequence(alternative, at, captures, &mut |end, captures| {
                    let Some(index) = *index else {
                        return self.sequence(rest, end, captures, then);
                    };
                    let saved = captures.get(index).copied().flatten();
                    if let Some(slot) = captures.get_mut(index) {
                        *slot = Some((at, end));
                    }
                    if self.sequence(rest, end, captures, then) {
                        return true;
                    }
                    if let Some(slot) = captures.get_mut(index) {
                        *slot = saved;
                    }
                    false
                })
            }),
            Node::Repeat { node, bounds } => {
                self.repeat(node, *bounds, 0, at, rest, captures, then)
            }
            Node::LookAhead {
                negated,
                alternatives,
            } => {
                let ahead = alternatives.iter().any(|alternative| {
                    self.sequence(alternative, at, &mut captures.clone(), &mut |_, _| true)
                });
                ahead != *negated && self.sequence(rest, at, captures, then)
            }
            Node::Literal(_)
            | Node::AnyButNewline
            | Node::Class { .. }
            | Node::LineStart
            | Node::LineEnd
            | Node::WordBoundary
            | Node::LookBehind { .. } => self
                .step(node, at)
                .is_some_and(|next| self.sequence(rest, next, captures, then)),
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one backtracking step carries its node, count, rest and continuation"
    )]
    fn repeat(
        &self,
        node: &Node,
        bounds: Bounds,
        count: usize,
        at: usize,
        rest: &[Node],
        captures: &mut Captures,
        then: &mut dyn FnMut(usize, &mut Captures) -> bool,
    ) -> bool {
        let more = bounds.max.is_none_or(|max| count < max);
        let enough = count >= bounds.min;
        if bounds.lazy && enough && self.sequence(rest, at, captures, then) {
            return true;
        }
        if more
            && self.sequence(
                std::slice::from_ref(node),
                at,
                captures,
                &mut |end, captures| {
                    end != at && self.repeat(node, bounds, count + 1, end, rest, captures, then)
                },
            )
        {
            return true;
        }
        !bounds.lazy && enough && self.sequence(rest, at, captures, then)
    }
}

#[derive(Debug, Clone)]
pub struct Regex {
    nodes: Vec<Node>,
    groups: usize,
    flags: Flags,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub start: usize,
    pub end: usize,
    groups: Vec<Option<String>>,
}

impl Found {
    pub fn group(&self, index: usize) -> Option<&str> {
        self.groups.get(index).and_then(Option::as_deref)
    }
}

impl Regex {
    pub fn new(source: &str) -> CaseOutcome<Self> {
        let mut parser = Parser {
            chars: source.chars().collect(),
            at: 0,
            groups: 0,
            flags: Flags::default(),
        };
        let alternatives = parser
            .alternatives()
            .and_then(|alternatives| match parser.peek() {
                None => Ok(alternatives),
                Some(_) => Err(format!("unbalanced parenthesis at {}", parser.at)),
            })
            .map_err(|problem| CaseError::error("re.error", format!("{problem}: {source}")))?;
        Ok(Self {
            nodes: vec![Node::Group {
                index: None,
                alternatives,
            }],
            groups: parser.groups,
            flags: parser.flags,
        })
    }

    fn search_from(
        &self,
        chars: &[char],
        offsets: &[usize],
        text: &str,
        from: usize,
    ) -> Option<Found> {
        let matcher = Matcher {
            text: chars,
            flags: self.flags,
        };
        for start in from..=chars.len() {
            let mut captures: Captures = vec![None; self.groups + 1];
            let mut whole = None;
            if matcher.sequence(&self.nodes, start, &mut captures, &mut |end, _| {
                whole = Some(end);
                true
            }) {
                let end = whole.unwrap_or(start);
                if let Some(slot) = captures.first_mut() {
                    *slot = Some((start, end));
                }
                let byte = |index: usize| offsets.get(index).copied().unwrap_or(text.len());
                let groups = captures
                    .iter()
                    .map(|span| {
                        span.and_then(|(first, last)| text.get(byte(first)..byte(last)))
                            .map(str::to_owned)
                    })
                    .collect();
                return Some(Found { start, end, groups });
            }
        }
        None
    }

    fn prepared(text: &str) -> (Vec<char>, Vec<usize>) {
        let chars: Vec<char> = text.chars().collect();
        let mut offsets: Vec<usize> = text.char_indices().map(|(offset, _)| offset).collect();
        offsets.push(text.len());
        (chars, offsets)
    }

    pub fn search(&self, text: &str) -> Option<Found> {
        let (chars, offsets) = Self::prepared(text);
        self.search_from(&chars, &offsets, text, 0)
    }

    pub fn find_all(&self, text: &str) -> Vec<Found> {
        let (chars, offsets) = Self::prepared(text);
        let mut found = Vec::new();
        let mut from = 0;
        while from <= chars.len() {
            let Some(next) = self.search_from(&chars, &offsets, text, from) else {
                break;
            };
            from = if next.end == next.start {
                next.end + 1
            } else {
                next.end
            };
            found.push(next);
        }
        found
    }

    pub fn sub(&self, replacement: &str, text: &str) -> String {
        let (chars, _) = Self::prepared(text);
        let mut out = String::new();
        let mut copied = 0;
        for found in self.find_all(text) {
            out.extend(chars.get(copied..found.start).unwrap_or_default());
            let mut template = replacement.chars().peekable();
            while let Some(character) = template.next() {
                match (
                    character,
                    template.peek().and_then(|digit| digit.to_digit(10)),
                ) {
                    ('\\', Some(digit)) => {
                        template.next();
                        let index = usize::try_from(digit).unwrap_or(usize::MAX);
                        out.push_str(found.group(index).unwrap_or_default());
                    }
                    ('\\', None) if template.peek() == Some(&'\\') => {
                        template.next();
                        out.push('\\');
                    }
                    (other, _) => out.push(other),
                }
            }
            copied = found.end;
        }
        out.extend(chars.get(copied..).unwrap_or_default());
        out
    }
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if "()[]{}?*+-|^$\\.&~# \t\n\r\u{b}\u{c}".contains(character) {
            out.push('\\');
        }
        out.push(character);
    }
    out
}

pub fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
            value.to_string()
        }
    }
}

pub fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
    }
}

pub fn key<'v>(object: &'v Value, name: &str) -> CaseOutcome<&'v Value> {
    object
        .get(name)
        .ok_or_else(|| CaseError::error("KeyError", shown(&name)))
}

pub fn single(value: &Value) -> CaseOutcome<&Value> {
    match rows(value) {
        [only] => Ok(only),
        many => Err(CaseError::error(
            "ValueError",
            format!("expected 1 value to unpack, got {}", many.len()),
        )),
    }
}

pub fn first_where(items: &[Value], wanted: impl Fn(&Value) -> bool) -> CaseOutcome<&Value> {
    items
        .iter()
        .find(|item| wanted(item))
        .ok_or_else(|| CaseError::error("StopIteration", "no row matched"))
}

pub fn integer(value: &Value) -> CaseOutcome<i64> {
    value
        .as_i64()
        .ok_or_else(|| CaseError::error("TypeError", format!("{value} is not an integer")))
}

pub fn file_failure(path: &Path, error: &io::Error) -> CaseError {
    let kind = if error.kind() == io::ErrorKind::NotFound {
        "FileNotFoundError"
    } else if error.kind() == io::ErrorKind::PermissionDenied {
        "PermissionError"
    } else {
        "OSError"
    };
    CaseError::error(kind, format!("{}: {error}", path.display()))
}

pub fn read_bytes(path: &Path) -> CaseOutcome<Vec<u8>> {
    std::fs::read(path).map_err(|error| file_failure(path, &error))
}

pub fn read_text(path: &Path) -> CaseOutcome<String> {
    std::fs::read_to_string(path).map_err(|error| file_failure(path, &error))
}

pub fn listed(directory: &Path) -> CaseOutcome<Vec<std::path::PathBuf>> {
    let entries = std::fs::read_dir(directory).map_err(|error| file_failure(directory, &error))?;
    let mut paths = Vec::new();
    for entry in entries {
        paths.push(
            entry
                .map_err(|error| file_failure(directory, &error))?
                .path(),
        );
    }
    Ok(paths)
}

pub fn mode_of(path: &Path) -> CaseOutcome<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    let metadata = std::fs::symlink_metadata(path).map_err(|error| file_failure(path, &error))?;
    Ok(metadata.permissions().mode() & 0o777)
}

pub fn seconds(started: std::time::Instant) -> f64 {
    clock::seconds_since(started)
}

pub fn first_ref(result: &Value) -> String {
    text_of(&result["matches"][0]["ref"])
}

pub fn marker_ref(content: &str, label: &str) -> CaseOutcome<String> {
    let pattern = Regex::new(&format!(r"{} \[(@e\d+)[^\]]*\]", escape(label)))?;
    pattern
        .search(content)
        .and_then(|found| found.group(1).map(str::to_owned))
        .ok_or_else(|| {
            CaseError::Failed(format!(
                "no marker for {} in {}",
                shown(&label),
                shown(&content)
            ))
        })
}

pub fn fixture_url(
    ctx: &CaseContext<'_>,
    name: &str,
    source: impl AsRef<[u8]>,
) -> CaseOutcome<String> {
    wrote(&ctx.root.join("fixture-pages").join(name), source)?;
    Ok(pages_url(ctx, name))
}

pub fn pages_url(ctx: &CaseContext<'_>, name: &str) -> String {
    let index = ctx.pages.index_url();
    let base = index
        .rsplit_once('/')
        .map_or(index.as_str(), |(base, _)| base);
    format!("{base}/{name}")
}

pub fn wrote(path: &Path, source: impl AsRef<[u8]>) -> CaseOutcome {
    std::fs::write(path, source).map_err(|error| file_failure(path, &error))
}

fn with_message(standard: String, message: &str) -> CaseError {
    CaseError::Failed(if message.is_empty() {
        standard
    } else {
        format!("{standard} : {message}")
    })
}

pub trait MoreChecks {
    fn assert_regex(&self, text: &str, pattern: &str) -> CaseOutcome {
        if Regex::new(pattern)?.search(text).is_some() {
            return Ok(());
        }
        Err(CaseError::Failed(format!(
            "Regex didn't match: {} not found in {}",
            shown(&pattern),
            shown(&text)
        )))
    }

    fn assert_less(&self, first: f64, second: f64, message: &str) -> CaseOutcome {
        if first < second {
            return Ok(());
        }
        Err(with_message(
            format!("{first} not less than {second}"),
            message,
        ))
    }

    fn assert_less_equal(&self, first: f64, second: f64) -> CaseOutcome {
        if first <= second {
            return Ok(());
        }
        Err(with_message(
            format!("{first} not less than or equal to {second}"),
            "",
        ))
    }

    fn assert_greater(&self, first: f64, second: f64) -> CaseOutcome {
        if first > second {
            return Ok(());
        }
        Err(with_message(
            format!("{first} not greater than {second}"),
            "",
        ))
    }

    fn assert_not_equal(&self, first: impl Serialize, second: impl Serialize) -> CaseOutcome {
        let first =
            serde_json::to_value(first).map_err(|error| CaseError::error("TypeError", error))?;
        let second =
            serde_json::to_value(second).map_err(|error| CaseError::error("TypeError", error))?;
        if !crate::registry::python_equal(&first, &second) {
            return Ok(());
        }
        Err(with_message(format!("{first} == {second}"), ""))
    }

    fn assert_has_key(&self, key: &str, object: &Value, message: &str) -> CaseOutcome {
        if object.get(key).is_some() {
            return Ok(());
        }
        Err(with_message(
            format!("{} not found in {}", shown(&key), shown(object)),
            message,
        ))
    }

    fn assert_in_message(&self, needle: &str, haystack: &str, message: &str) -> CaseOutcome {
        if haystack.contains(needle) {
            return Ok(());
        }
        Err(with_message(
            format!("{} not found in {}", shown(&needle), shown(&haystack)),
            message,
        ))
    }
}

impl MoreChecks for CaseContext<'_> {}

pub fn session_call(socket_path: &Path, session: &str, arguments: &[&str]) -> CaseOutcome<Value> {
    let mut arguments = arguments.to_vec();
    if !arguments.contains(&"--json") {
        arguments.push("--json");
    }
    let mut command = Command::new(project_cli(&process_environ())?);
    command
        .args(&arguments)
        .env_clear()
        .envs(client_environment(socket_path, Some(session)))
        .stdin(Stdio::null());
    let completed = run_captured(command, PROCESS_TIMEOUT)?;
    let said = format!(
        "betake {}: {}{}",
        arguments.join(" "),
        completed.stdout,
        completed.stderr
    );
    if completed.status != Some(0) {
        return Err(CaseError::Failed(format!(
            "0 != {} : {said}",
            shown(&completed.status)
        )));
    }
    let payload: Value = serde_json::from_str(&completed.stdout)
        .map_err(|error| CaseError::error("JSONDecodeError", format!("{error}: {said}")))?;
    if payload["status"] != "succeeded" {
        return Err(CaseError::Failed(format!(
            "\"succeeded\" != {} : {payload}",
            shown(&payload["status"])
        )));
    }
    Ok(payload["result"].clone())
}

#[derive(Debug, Default)]
pub struct Signal {
    set: Mutex<bool>,
    changed: Condvar,
}

impl Signal {
    pub fn set(&self) {
        *self.set.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.changed.notify_all();
    }

    pub fn clear(&self) {
        *self.set.lock().unwrap_or_else(PoisonError::into_inner) = false;
    }

    pub fn wait(&self, timeout: Duration) -> bool {
        let deadline = clock::now() + timeout;
        let mut set = self.set.lock().unwrap_or_else(PoisonError::into_inner);
        while !*set {
            let now = clock::now();
            if now >= deadline {
                return false;
            }
            set = self
                .changed
                .wait_timeout(set, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }
}

pub const PAPER_PATH: &str = "/papers/tidewater.pdf";
pub const ATTACHED_PATH: &str = "/papers/tidewater-attached.pdf";
pub const REVISED_PATH: &str = "/notes/revised.txt";
pub const NOTES_PATH: &str = "/notes/";
pub const NOTES: &[u8] = b"<!doctype html><title>Field notes</title>";
pub const REDIRECT_PATH: &str = "/doi/tidewater";
pub const LANDING_PATH: &str = "/abs/tidewater";
pub const PAPER_NAME: &str = "tidewater.pdf";
pub const CSRF_TOKEN: &str = "csrf-sentinel-6f1c";
pub const PAPER_AUTHORS: [&str; 2] = ["Mara Lindqvist", "Jonas Ekholm"];
pub const PLATES_PATH: &str = "/papers/plates.pdf";
pub const ATLAS_PATH: &str = "/papers/atlas.pdf";
pub const CORRUPT_PATH: &str = "/papers/corrupt.pdf";
pub const ATLAS_NAME: &str = "atlas.pdf";
pub const PLATE_TEXTS: [&str; 3] = [
    "Atlas of estuary channels",
    "Plate two shows the northern delta",
    "Plate three closes the survey",
];
const ATLAS_PADDING: usize = 3 * 1024 * 1024;
const ATLAS_CHUNK: usize = 128 * 1024;
const ATLAS_CHUNK_PAUSE: Duration = Duration::from_millis(100);
const CORRUPT: &[u8] = b"%PDF-1.4\nnot valid pdf data\n";
const SITE_READ_TIMEOUT: Duration = Duration::from_secs(30);
const SITE_CLOSE_JOIN: Duration = Duration::from_secs(5);

pub fn pdf_document(texts: &[&str], padding: usize) -> Vec<u8> {
    let font = 3 + 2 * texts.len();
    let pages: Vec<usize> = (0..texts.len()).map(|index| 3 + 2 * index).collect();
    let kids: Vec<String> = pages.iter().map(|page| format!("{page} 0 R")).collect();
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            texts.len()
        )
        .into_bytes(),
    ];
    for (page, text) in pages.iter().zip(texts) {
        let stream = format!("BT /F1 18 Tf 20 70 Td ({text}) Tj ET");
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 144] /Contents {} 0 R /Resources << /Font << /F1 {font} 0 R >> >> >>",
                page + 1
            )
            .into_bytes(),
        );
        objects.push(
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            )
            .into_bytes(),
        );
    }
    objects.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    if padding > 0 {
        let mut padded = format!("<< /Length {padding} >>\nstream\n").into_bytes();
        padded.extend(std::iter::repeat_n(b'0', padding));
        padded.extend_from_slice(b"\nendstream");
        objects.push(padded);
    }
    let mut document = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (number, body) in objects.iter().enumerate() {
        offsets.push(document.len());
        document.extend_from_slice(format!("{} 0 obj\n", number + 1).as_bytes());
        document.extend_from_slice(body);
        document.extend_from_slice(b"\nendobj\n");
    }
    let table = document.len();
    let mut tail = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for offset in offsets {
        let _ = writeln!(tail, "{offset:010} 00000 n ");
    }
    let _ = write!(
        tail,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n",
        objects.len() + 1
    );
    document.extend_from_slice(tail.as_bytes());
    document
}

pub static PAPER: LazyLock<Vec<u8>> =
    LazyLock::new(|| pdf_document(&["Tidewater sediment survey"], 0));
pub static PLATES: LazyLock<Vec<u8>> = LazyLock::new(|| pdf_document(&PLATE_TEXTS, 0));
pub static ATLAS: LazyLock<Vec<u8>> = LazyLock::new(|| pdf_document(&PLATE_TEXTS, ATLAS_PADDING));

pub fn revision(number: u32) -> Vec<u8> {
    format!("Tidewater field notes, revision {number}\n").into_bytes()
}

pub fn landing_page(base_url: &str) -> String {
    let authors: String = PAPER_AUTHORS
        .iter()
        .map(|author| format!("<meta name=\"citation_author\" content=\"{author}\">"))
        .collect();
    format!(
        "<!doctype html><html><head><title>Tidewater sediment survey</title>\
         <meta charset=\"utf-8\">\
         <meta name=\"citation_title\" content=\"Tidewater sediment survey\">\
         {authors}\
         <meta name=\"citation_pdf_url\" content=\"{base_url}{PAPER_PATH}\">\
         <meta name=\"csrf-token\" content=\"{CSRF_TOKEN}\">\
         <meta property=\"og:type\" content=\"article\">\
         </head><body><h1>Tidewater sediment survey</h1>\
         <a href=\"{PAPER_PATH}\">Full text (PDF)</a></body></html>"
    )
}

#[derive(Debug, Default)]
struct PaperRecord {
    served: BTreeMap<String, u32>,
    ranges: Vec<String>,
}

#[derive(Debug)]
struct PaperState {
    base_url: String,
    record: Mutex<PaperRecord>,
}

fn byte_range(asked: &str) -> Option<(usize, Option<usize>)> {
    let (first, last) = asked.strip_prefix("bytes=")?.split_once('-')?;
    let digits = |part: &str| part.chars().all(|digit| digit.is_ascii_digit());
    if first.is_empty() || !digits(first) || !digits(last) {
        return None;
    }
    Some((first.parse().ok()?, last.parse().ok()))
}

fn stored_response(kind: &str, body: &[u8], disposition: Option<&str>, stored: bool) -> Response {
    let mut response = Response::bytes(kind, body.to_vec());
    if !stored {
        response = response.with_header("Cache-Control", "no-store");
    }
    if let Some(disposition) = disposition {
        response = response.with_header("Content-Disposition", disposition);
    }
    response
}

impl PaperState {
    fn count(&self, path: &str) -> u32 {
        let mut record = self.record.lock().unwrap_or_else(PoisonError::into_inner);
        let served = record.served.entry(path.to_owned()).or_default();
        *served += 1;
        *served
    }

    fn serve(&self, connection: &mut TcpStream) -> io::Result<()> {
        connection.set_read_timeout(Some(SITE_READ_TIMEOUT))?;
        let Some(request) = read_request(connection)? else {
            return Ok(());
        };
        if request.method != "GET" {
            return connection.write_all(&Response::status(501).encode(false));
        }
        let path = request.path.clone();
        let count = self.count(&path);
        let response = match path.as_str() {
            REDIRECT_PATH => {
                return connection.write_all(
                    format!("HTTP/1.0 302 Found\r\nLocation: {PAPER_PATH}?from=doi\r\n\r\n")
                        .as_bytes(),
                );
            }
            PAPER_PATH | ATTACHED_PATH => {
                let disposition = if path == ATTACHED_PATH {
                    "attachment"
                } else {
                    "inline"
                };
                stored_response(
                    "application/pdf",
                    &PAPER,
                    Some(&format!("{disposition}; filename=\"{PAPER_NAME}\"")),
                    false,
                )
            }
            PLATES_PATH => stored_response("application/pdf", &PLATES, None, false),
            CORRUPT_PATH => stored_response("application/pdf", CORRUPT, None, false),
            ATLAS_PATH => return self.ranged(&request, connection, &ATLAS),
            REVISED_PATH => stored_response("text/plain", &revision(count), None, true),
            NOTES_PATH => stored_response("text/html; charset=utf-8", NOTES, None, true),
            LANDING_PATH => stored_response(
                "text/html; charset=utf-8",
                landing_page(&self.base_url).as_bytes(),
                None,
                false,
            ),
            _ => Response {
                status: 404,
                headers: Vec::new(),
                body: Vec::new(),
            },
        };
        connection.write_all(&response.encode(false))
    }

    fn ranged(&self, request: &Request, connection: &mut TcpStream, body: &[u8]) -> io::Result<()> {
        let asked = request.header("Range").map(str::to_owned);
        let Some((asked, (first, last))) =
            asked.and_then(|asked| byte_range(&asked).map(|range| (asked, range)))
        else {
            connection.write_all(
                format!(
                    "HTTP/1.0 200 OK\r\nContent-Type: application/pdf\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .as_bytes(),
            )?;
            for chunk in body.chunks(ATLAS_CHUNK) {
                connection.write_all(chunk)?;
                connection.flush()?;
                clock::pause(ATLAS_CHUNK_PAUSE);
            }
            return Ok(());
        };
        self.record
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ranges
            .push(asked);
        let end = body.len().saturating_sub(1);
        let last = last.unwrap_or(end).min(end);
        let part = body.get(first..=last).unwrap_or_default();
        connection.write_all(
            format!(
                "HTTP/1.0 206 Partial Content\r\nContent-Type: application/pdf\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {first}-{last}/{}\r\nContent-Length: {}\r\n\r\n",
                body.len(),
                part.len()
            )
            .as_bytes(),
        )?;
        connection.write_all(part)
    }
}

#[derive(Debug)]
pub struct PaperSite {
    address: SocketAddr,
    state: Arc<PaperState>,
    stopped: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

impl PaperSite {
    pub fn start() -> CaseOutcome<Self> {
        let listener = TcpListener::bind((LOOPBACK, 0))
            .and_then(|listener| listener.local_addr().map(|address| (listener, address)));
        let (listener, address) = listener.map_err(|error| {
            CaseError::error("OSError", format!("the paper site did not start: {error}"))
        })?;
        let state = Arc::new(PaperState {
            base_url: format!("http://{LOOPBACK}:{}", address.port()),
            record: Mutex::default(),
        });
        let stopped = Arc::new(AtomicBool::new(false));
        let accept = {
            let state = Arc::clone(&state);
            let stopped = Arc::clone(&stopped);
            thread::spawn(move || {
                for connection in listener.incoming() {
                    if stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(mut connection) = connection else {
                        continue;
                    };
                    let state = Arc::clone(&state);
                    thread::spawn(move || {
                        let _ = state.serve(&mut connection);
                    });
                }
            })
        };
        Ok(Self {
            address,
            state,
            stopped,
            accept: Some(accept),
        })
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.state.base_url)
    }

    pub fn served(&self) -> BTreeMap<String, u32> {
        self.state
            .record
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .served
            .clone()
    }

    pub fn served_of(&self, path: &str) -> u32 {
        self.served().get(path).copied().unwrap_or(0)
    }

    pub fn ranges(&self) -> Vec<String> {
        self.state
            .record
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ranges
            .clone()
    }

    pub fn close(&mut self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = TcpStream::connect_timeout(&self.address, SITE_CLOSE_JOIN);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

impl Drop for PaperSite {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::net::TcpStream;
    use std::time::Duration;

    use super::{
        ATLAS, LANDING_PATH, PAPER, PAPER_PATH, PaperSite, REDIRECT_PATH, REVISED_PATH, Regex,
        escape, marker_ref, revision,
    };
    use crate::fixtures::LOOPBACK;

    fn get(port: u16, target: &str, headers: &str) -> (String, Vec<u8>) {
        use std::io::Write as _;
        let mut connection = TcpStream::connect((LOOPBACK, port)).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        write!(
            connection,
            "GET {target} HTTP/1.1\r\nHost: x\r\n{headers}\r\n"
        )
        .unwrap();
        let mut raw = Vec::new();
        connection.read_to_end(&mut raw).unwrap();
        let split = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap();
        (
            String::from_utf8_lossy(&raw[..split]).into_owned(),
            raw[split + 4..].to_vec(),
        )
    }

    #[test]
    fn patterns_search_like_python() {
        let marked = Regex::new(r"Name \[@e\d+ textbox empty\]").unwrap();
        assert!(marked.search("x\nName [@e12 textbox empty]\n").is_some());
        assert!(marked.search("Name [@e textbox empty]").is_none());
        let whole = Regex::new(r"^One \[@e\d+\] after$").unwrap();
        assert!(whole.search("One [@e3] after\n").is_some());
        assert!(whole.search("One [@e3] after\nmore").is_none());
        let lines = Regex::new(r"(?m)^r\d+ response$").unwrap();
        assert!(lines.search("first\nr12 response\nlast").is_some());
        let lazy = Regex::new(r"report (\{.*?\})(?:\n|$)").unwrap();
        assert_eq!(
            Some(r#"{"a": {"b": 1}}"#),
            lazy.search("x report {\"a\": {\"b\": 1}}\nrest")
                .as_ref()
                .and_then(|found| found.group(1))
        );
        let repeated = Regex::new(r"^…lead2\d( lead2\d)* lead29 R").unwrap();
        assert!(repeated.search("…lead27 lead28 lead29 R").is_some());
        let bounded = Regex::new(r"(?i)(?<![\w.])1,?500(?![\w]|\.\d)").unwrap();
        assert!(bounded.search("costs 1,500 extra").is_some());
        assert!(bounded.search("costs 11500").is_none());
        assert!(bounded.search("costs 1500.5").is_none());
        assert!(
            Regex::new("EMBER red")
                .unwrap()
                .search("Ember Red")
                .is_none()
        );
        assert!(
            Regex::new("(?i)EMBER red")
                .unwrap()
                .search("Ember Red")
                .is_some()
        );
    }

    #[test]
    fn substitution_and_find_all_follow_python() {
        let refs = Regex::new(r" \[@e\d+\]").unwrap();
        assert_eq!("a b", refs.sub("", "a [@e1] b [@e22]"));
        let tags = Regex::new(r"<(/?)(?:button|a)\b[^>]*>").unwrap();
        assert!(tags.search("<b>").is_none());
        assert_eq!(
            "<span>x</span>",
            tags.sub(r"<\1span>", "<button type=\"button\">x</button>")
        );
        let found: Vec<String> = Regex::new(r"\[(@e\d+) radio")
            .unwrap()
            .find_all("[@e1 radio checked] [@e2 radio]")
            .iter()
            .filter_map(|found| found.group(1).map(str::to_owned))
            .collect();
        assert_eq!(vec!["@e1", "@e2"], found);
        assert_eq!(
            "@e4",
            marker_ref("Next page [@e4]\nPlain (x) [@e5 link]", "Next page").unwrap()
        );
        assert_eq!(
            "@e5",
            marker_ref("Plain (x) [@e5 link]", "Plain (x)").unwrap()
        );
        assert_eq!(r"Bar\ \(4×1\)", escape("Bar (4×1)"));
    }

    #[test]
    fn the_paper_site_serves_counts_and_ranges() {
        let mut site = PaperSite::start().unwrap();
        let port = site.address.port();
        let (head, body) = get(port, PAPER_PATH, "");
        assert!(
            head.contains("Content-Disposition: inline; filename=\"tidewater.pdf\""),
            "{head}"
        );
        assert_eq!(PAPER.as_slice(), body.as_slice());
        let (head, _) = get(port, REDIRECT_PATH, "");
        assert!(
            head.contains("Location: /papers/tidewater.pdf?from=doi"),
            "{head}"
        );
        assert_eq!(revision(1), get(port, REVISED_PATH, "").1);
        assert_eq!(revision(2), get(port, REVISED_PATH, "").1);
        let (head, part) = get(port, "/papers/atlas.pdf", "Range: bytes=0-9\r\n");
        assert!(head.starts_with("HTTP/1.0 206"), "{head}");
        assert_eq!(&ATLAS[..10], part.as_slice());
        let (_, landing) = get(port, LANDING_PATH, "");
        assert!(String::from_utf8_lossy(&landing).contains("citation_pdf_url"));
        assert_eq!(2, site.served_of(REVISED_PATH));
        assert_eq!(vec!["bytes=0-9".to_owned()], site.ranges());
        site.close();
    }
}
