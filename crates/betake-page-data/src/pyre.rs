use crate::json::INTEGER_DIGIT_LIMIT;
use crate::unicode::{
    extra_cases, is_decimal, is_space, is_word, is_xid_continue, is_xid_start, sre_is_cased,
    sre_lower, sre_upper,
};

pub const MAX_PATTERN_NESTING: usize = 480;
const MAXREPEAT: u64 = 4_294_967_295;
const MAXCODE: u128 = 4_294_967_295;
const MAXWIDTH: u128 = 1 << 64;
const BMP: u32 = 0x1_0000;

const TEMPLATE: u32 = 1;
const IGNORECASE: u32 = 2;
const LOCALE: u32 = 4;
const MULTILINE: u32 = 8;
const DOTALL: u32 = 16;
const UNICODE: u32 = 32;
const VERBOSE: u32 = 64;
const ASCII: u32 = 256;
const TYPE_FLAGS: u32 = ASCII | LOCALE | UNICODE;
const GLOBAL_FLAGS: u32 = TEMPLATE;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    #[error("the repetition number is too large")]
    RepeatTooLarge,
    #[error("the pattern nests groups deeper than {MAX_PATTERN_NESTING} levels")]
    TooDeep,
    #[error("ASCII and UNICODE flags are incompatible")]
    IncompatibleFlags,
    #[error(
        "Exceeds the limit ({INTEGER_DIGIT_LIMIT} digits) for integer string conversion: \
         value has {digits} digits; use sys.set_int_max_str_digits() to increase the limit"
    )]
    DigitLimit { digits: usize },
}

#[derive(Debug)]
enum Fail {
    Syntax,
    Fatal(PatternError),
}

impl From<PatternError> for Fail {
    fn from(error: PatternError) -> Self {
        Self::Fatal(error)
    }
}

type Parsed<T> = Result<T, Fail>;

fn flag_of(point: u32) -> Option<u32> {
    match char::from_u32(point)? {
        'i' => Some(IGNORECASE),
        'L' => Some(LOCALE),
        'm' => Some(MULTILINE),
        's' => Some(DOTALL),
        'x' => Some(VERBOSE),
        'a' => Some(ASCII),
        't' => Some(TEMPLATE),
        'u' => Some(UNICODE),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Char(u32),
    Escape(u32),
}

impl Token {
    fn width(self) -> usize {
        match self {
            Self::Char(_) => 1,
            Self::Escape(_) => 2,
        }
    }

    fn is(self, expected: char) -> bool {
        self == Self::Char(u32::from(expected))
    }

    fn char_in(self, set: &str) -> bool {
        match self {
            Self::Char(point) => set.chars().any(|member| u32::from(member) == point),
            Self::Escape(_) => false,
        }
    }

    fn push_to(self, out: &mut Vec<u32>) {
        match self {
            Self::Char(point) => out.push(point),
            Self::Escape(point) => {
                out.push(u32::from('\\'));
                out.push(point);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    Digit,
    NotDigit,
    Space,
    NotSpace,
    Word,
    NotWord,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SetItem {
    Negate,
    Literal(u32),
    Range(u32, u32),
    Category(Category),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AtKind {
    Beginning,
    BeginningString,
    End,
    EndString,
    Boundary,
    NonBoundary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepeatKind {
    Greedy,
    Lazy,
    Possessive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Literal(u32),
    NotLiteral(u32),
    Any,
    In(Vec<SetItem>),
    At(AtKind),
    Branch(Vec<Vec<Node>>),
    Repeat {
        min: u64,
        max: u64,
        kind: RepeatKind,
        item: Vec<Node>,
    },
    Group {
        group: Option<usize>,
        add: u32,
        del: u32,
        body: Vec<Node>,
    },
    Atomic(Vec<Node>),
    Assert {
        behind: bool,
        negate: bool,
        body: Vec<Node>,
    },
    GroupRef(usize),
    GroupRefExists {
        group: usize,
        yes: Vec<Node>,
        no: Option<Vec<Node>>,
    },
}

type Width = (u128, u128);

fn width_of(nodes: &[Node], groups: &[Option<Width>]) -> Width {
    let mut low: u128 = 0;
    let mut high: u128 = 0;
    for node in nodes {
        let (add_low, add_high) = match node {
            Node::Branch(alternatives) => {
                let mut least = MAXWIDTH;
                let mut most = 0;
                for alternative in alternatives {
                    let (alt_low, alt_high) = width_of(alternative, groups);
                    least = least.min(alt_low);
                    most = most.max(alt_high);
                }
                (least, most)
            }
            Node::Atomic(body) | Node::Group { body, .. } => width_of(body, groups),
            Node::Repeat { min, max, item, .. } => {
                let (item_low, item_high) = width_of(item, groups);
                let repeated_low = item_low.saturating_mul(u128::from(*min));
                if *max == MAXREPEAT && item_high > 0 {
                    high = MAXWIDTH;
                    (repeated_low, 0)
                } else {
                    (repeated_low, item_high.saturating_mul(u128::from(*max)))
                }
            }
            Node::Literal(_) | Node::NotLiteral(_) | Node::Any | Node::In(_) => (1, 1),
            Node::GroupRef(group) => groups.get(*group).copied().flatten().unwrap_or((0, 0)),
            Node::GroupRefExists { yes, no, .. } => {
                let (yes_low, yes_high) = width_of(yes, groups);
                match no {
                    Some(no) => {
                        let (no_low, no_high) = width_of(no, groups);
                        (yes_low.min(no_low), yes_high.max(no_high))
                    }
                    None => (0, yes_high),
                }
            }
            Node::At(_) | Node::Assert { .. } => (0, 0),
        };
        low = low.saturating_add(add_low);
        high = high.saturating_add(add_high);
    }
    (low.min(MAXWIDTH), high.min(MAXWIDTH))
}

enum Pending {
    Root,
    Group {
        group: Option<usize>,
        add: u32,
        del: u32,
        atomic: bool,
    },
    Assert {
        behind: bool,
        negate: bool,
        opened_lookbehind: bool,
    },
    Yes {
        group: usize,
    },
    No {
        group: usize,
        yes: Vec<Node>,
    },
}

struct Level {
    pending: Pending,
    alternatives: Vec<Vec<Node>>,
    out: Vec<Node>,
    sub_verbose: bool,
    verbose: bool,
    first: bool,
    top: bool,
}

impl Level {
    fn new(pending: Pending, verbose: bool, first: bool, top: bool) -> Self {
        Self {
            pending,
            alternatives: Vec::new(),
            out: Vec::new(),
            sub_verbose: verbose,
            verbose,
            first,
            top,
        }
    }
}

enum Opened {
    Node(Node),
    Nothing,
    Level(Level),
}

fn flatten(out: Vec<Node>) -> Vec<Node> {
    let mut flattened = Vec::with_capacity(out.len());
    for node in out {
        if let Node::Group {
            group: None,
            add: 0,
            del: 0,
            body,
        } = node
        {
            flattened.extend(body);
        } else {
            flattened.push(node);
        }
    }
    flattened
}

struct Parser<'a> {
    source: &'a [u32],
    index: usize,
    next: Option<Token>,
    flags: u32,
    names: Vec<(Vec<u32>, usize)>,
    widths: Vec<Option<Width>>,
    lookbehind_groups: Option<usize>,
    conditional_refs: Vec<usize>,
    depth: usize,
}

impl Parser<'_> {
    fn advance(&mut self) -> Parsed<()> {
        let Some(&point) = self.source.get(self.index) else {
            self.next = None;
            return Ok(());
        };
        if point == u32::from('\\') {
            let Some(&escaped) = self.source.get(self.index + 1) else {
                return Err(Fail::Syntax);
            };
            self.index += 2;
            self.next = Some(Token::Escape(escaped));
        } else {
            self.index += 1;
            self.next = Some(Token::Char(point));
        }
        Ok(())
    }

    fn get(&mut self) -> Parsed<Option<Token>> {
        let this = self.next;
        self.advance()?;
        Ok(this)
    }

    fn matches(&mut self, expected: char) -> Parsed<bool> {
        if self.next.is_some_and(|token| token.is(expected)) {
            self.advance()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn tell(&self) -> usize {
        self.index - self.next.map_or(0, Token::width)
    }

    fn seek(&mut self, index: usize) -> Parsed<()> {
        self.index = index;
        self.advance()
    }

    fn next_in(&self, set: &str) -> bool {
        self.next.is_some_and(|token| token.char_in(set))
    }

    fn get_while(&mut self, limit: usize, set: &str) -> Parsed<Vec<u32>> {
        let mut out = Vec::new();
        for _ in 0..limit {
            match self.next {
                Some(Token::Char(point)) if Token::Char(point).char_in(set) => {
                    out.push(point);
                    self.advance()?;
                }
                Some(_) | None => break,
            }
        }
        Ok(out)
    }

    fn get_until(&mut self, terminator: char) -> Parsed<Vec<u32>> {
        let mut out = Vec::new();
        loop {
            let token = self.next;
            self.advance()?;
            match token {
                None => return Err(Fail::Syntax),
                Some(token) if token.is(terminator) => {
                    if out.is_empty() {
                        return Err(Fail::Syntax);
                    }
                    return Ok(out);
                }
                Some(token) => token.push_to(&mut out),
            }
        }
    }

    fn groups(&self) -> usize {
        self.widths.len()
    }

    fn check_group(&self, group: usize) -> bool {
        self.widths.get(group).is_some_and(Option::is_some)
    }

    fn check_lookbehind_group(&self, group: usize) -> Parsed<()> {
        if let Some(first) = self.lookbehind_groups
            && (!self.check_group(group) || group >= first)
        {
            return Err(Fail::Syntax);
        }
        Ok(())
    }

    fn group_named(&self, name: &[u32]) -> Option<usize> {
        self.names
            .iter()
            .find_map(|(held, group)| (held == name).then_some(*group))
    }

    fn enter(&mut self) -> Parsed<()> {
        self.depth += 1;
        if self.depth > MAX_PATTERN_NESTING {
            return Err(PatternError::TooDeep.into());
        }
        Ok(())
    }

    fn parse_pattern(&mut self, verbose: bool) -> Parsed<Vec<Node>> {
        self.enter()?;
        let mut levels = vec![Level::new(Pending::Root, verbose, true, true)];
        loop {
            let Some(level) = levels.last_mut() else {
                return Err(Fail::Syntax);
            };
            if self.next.is_some_and(|token| !token.char_in("|)")) {
                if let Some(opened) = self.parse_token(level)? {
                    self.enter()?;
                    levels.push(opened);
                }
                continue;
            }
            let out = flatten(std::mem::take(&mut level.out));
            let body = match &mut level.pending {
                Pending::Yes { group } => {
                    if self.matches('|')? {
                        level.pending = Pending::No {
                            group: *group,
                            yes: out,
                        };
                        continue;
                    }
                    out
                }
                Pending::No { .. } => {
                    if self.next.is_some_and(|token| token.is('|')) {
                        return Err(Fail::Syntax);
                    }
                    out
                }
                Pending::Root | Pending::Group { .. } | Pending::Assert { .. } => {
                    level.alternatives.push(out);
                    if self.matches('|')? {
                        if level.top {
                            level.sub_verbose = self.flags & VERBOSE != 0;
                        }
                        level.verbose = level.sub_verbose;
                        level.first = false;
                        continue;
                    }
                    let mut alternatives = std::mem::take(&mut level.alternatives);
                    if alternatives.len() == 1 {
                        alternatives.pop().unwrap_or_default()
                    } else {
                        vec![Node::Branch(alternatives)]
                    }
                }
            };
            let Some(finished) = levels.pop() else {
                return Err(Fail::Syntax);
            };
            self.depth -= 1;
            if let Pending::Root = finished.pending {
                return Ok(body);
            }
            let node = self.close(finished.pending, body)?;
            if let Some(parent) = levels.last_mut() {
                parent.out.push(node);
            }
        }
    }

    fn parse_token(&mut self, level: &mut Level) -> Parsed<Option<Level>> {
        let Some(this) = self.get()? else {
            return Ok(None);
        };
        if level.verbose {
            if this.char_in(" \t\n\r\u{b}\u{c}") {
                return Ok(None);
            }
            if this.is('#') {
                loop {
                    match self.get()? {
                        None => break,
                        Some(token) if token.is('\n') => break,
                        Some(_) => {}
                    }
                }
                return Ok(None);
            }
        }
        let point = match this {
            Token::Escape(escaped) => {
                level.out.push(self.escape(escaped)?);
                return Ok(None);
            }
            Token::Char(point) => point,
        };
        match char::from_u32(point) {
            Some('[') => level.out.push(self.parse_set()?),
            Some(quantifier @ ('*' | '+' | '?' | '{')) => {
                self.parse_repeat(&mut level.out, quantifier, point)?;
            }
            Some('.') => level.out.push(Node::Any),
            Some('(') => match self.open_group(&mut level.verbose, level.first, &level.out)? {
                Opened::Node(node) => level.out.push(node),
                Opened::Nothing => {}
                Opened::Level(opened) => return Ok(Some(opened)),
            },
            Some('^') => level.out.push(Node::At(AtKind::Beginning)),
            Some('$') => level.out.push(Node::At(AtKind::End)),
            Some(_) | None => level.out.push(Node::Literal(point)),
        }
        Ok(None)
    }

    fn parse_repeat(&mut self, out: &mut Vec<Node>, quantifier: char, point: u32) -> Parsed<()> {
        let here = self.tell();
        let (min, max) = match quantifier {
            '?' => (0, 1),
            '*' => (0, MAXREPEAT),
            '+' => (1, MAXREPEAT),
            _ => {
                if self.next.is_some_and(|token| token.is('}')) {
                    out.push(Node::Literal(point));
                    return Ok(());
                }
                let mut low = Vec::new();
                let mut high = Vec::new();
                while self.next_in("0123456789") {
                    if let Some(Token::Char(digit)) = self.get()? {
                        low.push(digit);
                    }
                }
                if self.matches(',')? {
                    while self.next_in("0123456789") {
                        if let Some(Token::Char(digit)) = self.get()? {
                            high.push(digit);
                        }
                    }
                } else {
                    high.clone_from(&low);
                }
                if !self.matches('}')? {
                    out.push(Node::Literal(point));
                    return self.seek(here);
                }
                let min = if low.is_empty() {
                    0
                } else {
                    repeat_count(&low)?
                };
                let max = if high.is_empty() {
                    MAXREPEAT
                } else {
                    let max = repeat_count(&high)?;
                    if max < min {
                        return Err(Fail::Syntax);
                    }
                    max
                };
                (min, max)
            }
        };
        let Some(last) = out.pop() else {
            return Err(Fail::Syntax);
        };
        let item = match last {
            Node::At(_) | Node::Repeat { .. } => return Err(Fail::Syntax),
            Node::Group {
                group: None,
                add: 0,
                del: 0,
                body,
            } => body,
            other @ (Node::Literal(_)
            | Node::NotLiteral(_)
            | Node::Any
            | Node::In(_)
            | Node::Branch(_)
            | Node::Group { .. }
            | Node::Atomic(_)
            | Node::Assert { .. }
            | Node::GroupRef(_)
            | Node::GroupRefExists { .. }) => vec![other],
        };
        let kind = if self.matches('?')? {
            RepeatKind::Lazy
        } else if self.matches('+')? {
            RepeatKind::Possessive
        } else {
            RepeatKind::Greedy
        };
        out.push(Node::Repeat {
            min,
            max,
            kind,
            item,
        });
        Ok(())
    }

    fn parse_set(&mut self) -> Parsed<Node> {
        let mut set: Vec<SetItem> = Vec::new();
        let negate = self.matches('^')?;
        loop {
            let Some(this) = self.get()? else {
                return Err(Fail::Syntax);
            };
            if this.is(']') && !set.is_empty() {
                break;
            }
            let first = match this {
                Token::Escape(escaped) => self.class_escape(escaped)?,
                Token::Char(point) => SetItem::Literal(point),
            };
            if self.matches('-')? {
                let Some(that) = self.get()? else {
                    return Err(Fail::Syntax);
                };
                if that.is(']') {
                    set.push(first);
                    set.push(SetItem::Literal(u32::from('-')));
                    break;
                }
                let second = match that {
                    Token::Escape(escaped) => self.class_escape(escaped)?,
                    Token::Char(point) => SetItem::Literal(point),
                };
                let (SetItem::Literal(low), SetItem::Literal(high)) = (first, second) else {
                    return Err(Fail::Syntax);
                };
                if high < low {
                    return Err(Fail::Syntax);
                }
                set.push(SetItem::Range(low, high));
            } else {
                set.push(first);
            }
        }
        let mut unique: Vec<SetItem> = Vec::with_capacity(set.len());
        for item in set {
            if !unique.contains(&item) {
                unique.push(item);
            }
        }
        if let [SetItem::Literal(point)] = unique.as_slice() {
            return Ok(if negate {
                Node::NotLiteral(*point)
            } else {
                Node::Literal(*point)
            });
        }
        if negate {
            unique.insert(0, SetItem::Negate);
        }
        Ok(Node::In(unique))
    }

    fn hex_escape(&mut self, digits: usize) -> Parsed<u32> {
        let found = self.get_while(digits, "0123456789abcdefABCDEF")?;
        if found.len() != digits {
            return Err(Fail::Syntax);
        }
        let value = found
            .iter()
            .filter_map(|&point| char::from_u32(point).and_then(|digit| digit.to_digit(16)))
            .fold(0_u64, |total, digit| total << 4 | u64::from(digit));
        u32::try_from(value)
            .ok()
            .filter(|&value| value <= 0x10_FFFF)
            .ok_or(Fail::Syntax)
    }

    fn named_escape(&mut self) -> Parsed<u32> {
        if !self.matches('{')? {
            return Err(Fail::Syntax);
        }
        self.get_until('}')?;
        Err(Fail::Syntax)
    }

    fn class_escape(&mut self, escaped: u32) -> Parsed<SetItem> {
        let Some(code) = char::from_u32(escaped) else {
            return Ok(SetItem::Literal(escaped));
        };
        if let Some(point) = simple_escape(code) {
            return Ok(SetItem::Literal(point));
        }
        if let Some(category) = category_escape(code) {
            return Ok(SetItem::Category(category));
        }
        match code {
            'x' => Ok(SetItem::Literal(self.hex_escape(2)?)),
            'u' => Ok(SetItem::Literal(self.hex_escape(4)?)),
            'U' => Ok(SetItem::Literal(self.hex_escape(8)?)),
            'N' => Ok(SetItem::Literal(self.named_escape()?)),
            '0'..='7' => {
                let mut digits = vec![escaped];
                digits.extend(self.get_while(2, "01234567")?);
                let value = octal(&digits);
                if value > 0o377 {
                    return Err(Fail::Syntax);
                }
                Ok(SetItem::Literal(value))
            }
            '8' | '9' => Err(Fail::Syntax),
            letter if letter.is_ascii_alphabetic() => Err(Fail::Syntax),
            _ => Ok(SetItem::Literal(escaped)),
        }
    }

    fn escape(&mut self, escaped: u32) -> Parsed<Node> {
        let Some(code) = char::from_u32(escaped) else {
            return Ok(Node::Literal(escaped));
        };
        match code {
            'A' => return Ok(Node::At(AtKind::BeginningString)),
            'b' => return Ok(Node::At(AtKind::Boundary)),
            'B' => return Ok(Node::At(AtKind::NonBoundary)),
            'Z' => return Ok(Node::At(AtKind::EndString)),
            _ => {}
        }
        if let Some(category) = category_escape(code) {
            return Ok(Node::In(vec![SetItem::Category(category)]));
        }
        if let Some(point) = simple_escape(code) {
            return Ok(Node::Literal(point));
        }
        match code {
            'x' => Ok(Node::Literal(self.hex_escape(2)?)),
            'u' => Ok(Node::Literal(self.hex_escape(4)?)),
            'U' => Ok(Node::Literal(self.hex_escape(8)?)),
            'N' => Ok(Node::Literal(self.named_escape()?)),
            '0' => {
                let mut digits = vec![escaped];
                digits.extend(self.get_while(2, "01234567")?);
                Ok(Node::Literal(octal(&digits)))
            }
            '1'..='9' => {
                let mut digits = vec![escaped];
                if self.next_in("0123456789") {
                    if let Some(Token::Char(second)) = self.get()? {
                        digits.push(second);
                    }
                    let octal_digit =
                        |point: u32| (u32::from('0')..=u32::from('7')).contains(&point);
                    if digits.iter().all(|&point| octal_digit(point)) && self.next_in("01234567") {
                        if let Some(Token::Char(third)) = self.get()? {
                            digits.push(third);
                        }
                        let value = octal(&digits);
                        if value > 0o377 {
                            return Err(Fail::Syntax);
                        }
                        return Ok(Node::Literal(value));
                    }
                }
                let group = digits.iter().fold(0_usize, |total, &digit| {
                    total * 10 + (digit - u32::from('0')) as usize
                });
                if group < self.groups() {
                    if !self.check_group(group) {
                        return Err(Fail::Syntax);
                    }
                    self.check_lookbehind_group(group)?;
                    return Ok(Node::GroupRef(group));
                }
                Err(Fail::Syntax)
            }
            letter if letter.is_ascii_alphabetic() => Err(Fail::Syntax),
            _ => Ok(Node::Literal(escaped)),
        }
    }

    fn open_group(&mut self, verbose: &mut bool, first: bool, before: &[Node]) -> Parsed<Opened> {
        let mut capture = true;
        let mut atomic = false;
        let mut name = None;
        let mut add = 0;
        let mut del = 0;
        if self.matches('?')? {
            let Some(token) = self.get()? else {
                return Err(Fail::Syntax);
            };
            let Token::Char(point) = token else {
                return Err(Fail::Syntax);
            };
            match char::from_u32(point) {
                Some('P') => {
                    if self.matches('<')? {
                        let group_name = self.get_until('>')?;
                        check_group_name(&group_name)?;
                        name = Some(group_name);
                    } else if self.matches('=')? {
                        let group_name = self.get_until(')')?;
                        check_group_name(&group_name)?;
                        let group = self.group_named(&group_name).ok_or(Fail::Syntax)?;
                        if !self.check_group(group) {
                            return Err(Fail::Syntax);
                        }
                        self.check_lookbehind_group(group)?;
                        return Ok(Opened::Node(Node::GroupRef(group)));
                    } else {
                        return Err(Fail::Syntax);
                    }
                }
                Some(':') => capture = false,
                Some('#') => {
                    loop {
                        if self.next.is_none() {
                            return Err(Fail::Syntax);
                        }
                        if self.get()?.is_some_and(|token| token.is(')')) {
                            break;
                        }
                    }
                    return Ok(Opened::Nothing);
                }
                Some(direction @ ('=' | '!' | '<')) => {
                    return self.open_assert(*verbose, direction);
                }
                Some('(') => return self.open_conditional(*verbose),
                Some('>') => {
                    capture = false;
                    atomic = true;
                }
                Some(other) if other == '-' || flag_of(point).is_some() => {
                    match self.parse_flags(point)? {
                        None => {
                            if !first || !before.is_empty() {
                                return Err(Fail::Syntax);
                            }
                            *verbose = self.flags & VERBOSE != 0;
                            return Ok(Opened::Nothing);
                        }
                        Some((added, deleted)) => {
                            add = added;
                            del = deleted;
                            capture = false;
                        }
                    }
                }
                Some(_) | None => return Err(Fail::Syntax),
            }
        }
        let group = if capture {
            let group = self.groups();
            self.widths.push(None);
            if let Some(group_name) = name {
                if self.group_named(&group_name).is_some() {
                    return Err(Fail::Syntax);
                }
                self.names.push((group_name, group));
            }
            Some(group)
        } else {
            None
        };
        let sub_verbose = (*verbose || add & VERBOSE != 0) && del & VERBOSE == 0;
        let pending = Pending::Group {
            group,
            add,
            del,
            atomic,
        };
        Ok(Opened::Level(Level::new(
            pending,
            sub_verbose,
            false,
            false,
        )))
    }

    fn open_assert(&mut self, verbose: bool, direction: char) -> Parsed<Opened> {
        let mut kind = direction;
        let behind = direction == '<';
        let mut outer = None;
        if behind {
            let Some(token) = self.get()? else {
                return Err(Fail::Syntax);
            };
            kind = match token {
                Token::Char(point) if point == u32::from('=') => '=',
                Token::Char(point) if point == u32::from('!') => '!',
                Token::Char(_) | Token::Escape(_) => return Err(Fail::Syntax),
            };
            outer = Some(self.lookbehind_groups);
            if self.lookbehind_groups.is_none() {
                self.lookbehind_groups = Some(self.groups());
            }
        }
        let pending = Pending::Assert {
            behind,
            negate: kind == '!',
            opened_lookbehind: outer == Some(None),
        };
        Ok(Opened::Level(Level::new(pending, verbose, false, false)))
    }

    fn open_conditional(&mut self, verbose: bool) -> Parsed<Opened> {
        let name = self.get_until(')')?;
        let ascii_decimal = name
            .iter()
            .all(|&point| (u32::from('0')..=u32::from('9')).contains(&point));
        let group = if ascii_decimal {
            if name.len() > INTEGER_DIGIT_LIMIT {
                return Err(PatternError::DigitLimit { digits: name.len() }.into());
            }
            let group = name.iter().try_fold(0_usize, |total, &digit| {
                total
                    .checked_mul(10)
                    .and_then(|total| total.checked_add((digit - u32::from('0')) as usize))
            });
            match group {
                Some(0) | None => return Err(Fail::Syntax),
                Some(group) => {
                    self.conditional_refs.push(group);
                    group
                }
            }
        } else {
            check_group_name(&name)?;
            self.group_named(&name).ok_or(Fail::Syntax)?
        };
        self.check_lookbehind_group(group)?;
        let pending = Pending::Yes { group };
        Ok(Opened::Level(Level::new(pending, verbose, false, false)))
    }

    fn close(&mut self, pending: Pending, body: Vec<Node>) -> Parsed<Node> {
        if let Pending::Assert {
            opened_lookbehind: true,
            ..
        } = pending
        {
            self.lookbehind_groups = None;
        }
        if !self.matches(')')? {
            return Err(Fail::Syntax);
        }
        Ok(match pending {
            Pending::Root => Node::Group {
                group: None,
                add: 0,
                del: 0,
                body,
            },
            Pending::Group {
                group,
                add,
                del,
                atomic,
            } => {
                if let Some(group) = group {
                    let width = width_of(&body, &self.widths);
                    if let Some(slot) = self.widths.get_mut(group) {
                        *slot = Some(width);
                    }
                }
                if atomic {
                    Node::Atomic(body)
                } else {
                    Node::Group {
                        group,
                        add,
                        del,
                        body,
                    }
                }
            }
            Pending::Assert { behind, negate, .. } => Node::Assert {
                behind,
                negate,
                body,
            },
            Pending::Yes { group } => Node::GroupRefExists {
                group,
                yes: body,
                no: None,
            },
            Pending::No { group, yes } => Node::GroupRefExists {
                group,
                yes,
                no: Some(body),
            },
        })
    }

    fn parse_flags(&mut self, initial: u32) -> Parsed<Option<(u32, u32)>> {
        let mut add = 0;
        let mut del = 0;
        let mut point = initial;
        if point != u32::from('-') {
            loop {
                let flag = flag_of(point).ok_or(Fail::Syntax)?;
                if flag == LOCALE {
                    return Err(Fail::Syntax);
                }
                add |= flag;
                if flag & TYPE_FLAGS != 0 && add & TYPE_FLAGS != flag {
                    return Err(Fail::Syntax);
                }
                match self.get()? {
                    Some(Token::Char(next)) if Token::Char(next).char_in(")-:") => {
                        point = next;
                        break;
                    }
                    Some(Token::Char(next)) if flag_of(next).is_some() => point = next,
                    Some(_) | None => return Err(Fail::Syntax),
                }
            }
        }
        if point == u32::from(')') {
            self.flags |= add;
            return Ok(None);
        }
        if add & GLOBAL_FLAGS != 0 {
            return Err(Fail::Syntax);
        }
        if point == u32::from('-') {
            let mut token = self.get()?;
            loop {
                let Some(Token::Char(next)) = token else {
                    return Err(Fail::Syntax);
                };
                if next == u32::from(':') && del != 0 {
                    break;
                }
                let flag = flag_of(next).ok_or(Fail::Syntax)?;
                if flag & TYPE_FLAGS != 0 {
                    return Err(Fail::Syntax);
                }
                del |= flag;
                token = self.get()?;
            }
        }
        if del & GLOBAL_FLAGS != 0 || add & del != 0 {
            return Err(Fail::Syntax);
        }
        Ok(Some((add, del)))
    }
}

fn simple_escape(code: char) -> Option<u32> {
    match code {
        'a' => Some(0x07),
        'b' => Some(0x08),
        'f' => Some(0x0C),
        'n' => Some(0x0A),
        'r' => Some(0x0D),
        't' => Some(0x09),
        'v' => Some(0x0B),
        '\\' => Some(u32::from('\\')),
        _ => None,
    }
}

fn category_escape(code: char) -> Option<Category> {
    match code {
        'd' => Some(Category::Digit),
        'D' => Some(Category::NotDigit),
        's' => Some(Category::Space),
        'S' => Some(Category::NotSpace),
        'w' => Some(Category::Word),
        'W' => Some(Category::NotWord),
        _ => None,
    }
}

fn octal(digits: &[u32]) -> u32 {
    digits
        .iter()
        .fold(0, |total, &digit| total * 8 + (digit - u32::from('0')))
}

fn repeat_count(digits: &[u32]) -> Parsed<u64> {
    if digits.len() > INTEGER_DIGIT_LIMIT {
        return Err(PatternError::DigitLimit {
            digits: digits.len(),
        }
        .into());
    }
    let value = digits.iter().try_fold(0_u64, |total, &digit| {
        total
            .checked_mul(10)
            .and_then(|total| total.checked_add(u64::from(digit - u32::from('0'))))
    });
    match value {
        Some(value) if value < MAXREPEAT => Ok(value),
        Some(_) | None => Err(PatternError::RepeatTooLarge.into()),
    }
}

fn check_group_name(name: &[u32]) -> Parsed<()> {
    match name.split_first() {
        Some((&first, rest))
            if is_xid_start(first) && rest.iter().all(|&point| is_xid_continue(point)) =>
        {
            Ok(())
        }
        Some(_) | None => Err(Fail::Syntax),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fold {
    Exact,
    Ascii,
    Unicode,
}

impl Fold {
    fn apply(self, point: u32) -> u32 {
        match self {
            Self::Exact => point,
            Self::Ascii => ascii_lower(point),
            Self::Unicode => sre_lower(point),
        }
    }
}

fn ascii_lower(point: u32) -> u32 {
    if (u32::from('A')..=u32::from('Z')).contains(&point) {
        point + 32
    } else {
        point
    }
}

fn ascii_is_cased(point: u32) -> bool {
    u8::try_from(point).is_ok_and(|byte| byte.is_ascii_alphabetic())
}

#[derive(Debug, Clone)]
enum Member {
    Literal(u32),
    Range(u32, u32),
    RangeIgnoringCase(u32, u32),
    Category(Category, bool),
}

#[derive(Debug, Clone)]
struct CharSet {
    negate: bool,
    bitmap: Vec<u64>,
    members: Vec<Member>,
}

impl CharSet {
    fn mark(&mut self, point: u32) {
        let index = (point / 64) as usize;
        if let Some(word) = self.bitmap.get_mut(index) {
            *word |= 1 << (point % 64);
        }
    }

    fn marked(&self, point: u32) -> bool {
        self.bitmap
            .get((point / 64) as usize)
            .is_some_and(|word| word & (1 << (point % 64)) != 0)
    }

    fn contains(&self, point: u32) -> bool {
        let found = self.marked(point)
            || self.members.iter().any(|member| match *member {
                Member::Literal(literal) => literal == point,
                Member::Range(low, high) => (low..=high).contains(&point),
                Member::RangeIgnoringCase(low, high) => {
                    (low..=high).contains(&point) || (low..=high).contains(&sre_upper(point))
                }
                Member::Category(category, unicode) => in_category(category, unicode, point),
            });
        found != self.negate
    }
}

fn in_category(category: Category, unicode: bool, point: u32) -> bool {
    let ascii_digit = |point: u32| (u32::from('0')..=u32::from('9')).contains(&point);
    let ascii_space = |point: u32| matches!(point, 0x20 | 0x09..=0x0D);
    let ascii_word = |point: u32| {
        u8::try_from(point).is_ok_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    };
    match (category, unicode) {
        (Category::Digit, true) => is_decimal(point),
        (Category::NotDigit, true) => !is_decimal(point),
        (Category::Space, true) => is_space(point),
        (Category::NotSpace, true) => !is_space(point),
        (Category::Word, true) => is_word(point),
        (Category::NotWord, true) => !is_word(point),
        (Category::Digit, false) => ascii_digit(point),
        (Category::NotDigit, false) => !ascii_digit(point),
        (Category::Space, false) => ascii_space(point),
        (Category::NotSpace, false) => !ascii_space(point),
        (Category::Word, false) => ascii_word(point),
        (Category::NotWord, false) => !ascii_word(point),
    }
}

#[derive(Debug, Clone)]
enum Unit {
    Any,
    AnyAll,
    Literal(u32, Fold),
    NotLiteral(u32, Fold),
    In(Box<CharSet>, Fold),
}

impl Unit {
    fn matches(&self, point: u32) -> bool {
        match self {
            Self::Any => point != u32::from('\n'),
            Self::AnyAll => true,
            Self::Literal(literal, fold) => fold.apply(point) == *literal,
            Self::NotLiteral(literal, fold) => fold.apply(point) != *literal,
            Self::In(set, fold) => set.contains(fold.apply(point)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    Beginning,
    BeginningLine,
    BeginningString,
    End,
    EndLine,
    EndString,
    Boundary(bool),
    NonBoundary(bool),
}

#[derive(Debug, Clone)]
enum Op {
    Success,
    Unit(Unit),
    At(At),
    Mark(usize),
    Jump(usize),
    Branch(Vec<usize>),
    Repeat {
        min: u64,
        max: u64,
        until: usize,
    },
    MaxUntil,
    MinUntil,
    RepeatOne {
        min: u64,
        max: u64,
        unit: Unit,
        kind: RepeatKind,
    },
    PossessiveRepeat {
        min: u64,
        max: u64,
        next: usize,
    },
    Atomic {
        next: usize,
    },
    Assert {
        back: usize,
        negate: bool,
        next: usize,
    },
    GroupRef {
        group: usize,
        fold: Fold,
    },
    GroupRefExists {
        group: usize,
        no: usize,
    },
}

fn combine_flags(flags: u32, add: u32, del: u32) -> u32 {
    let base = if add & TYPE_FLAGS != 0 {
        flags & !TYPE_FLAGS
    } else {
        flags
    };
    (base | add) & !del
}

struct Compiler<'a> {
    ops: Vec<Op>,
    widths: &'a [Option<Width>],
}

impl Compiler<'_> {
    fn patch(&mut self, at: usize, target: usize) {
        if let Some(
            Op::Jump(next)
            | Op::PossessiveRepeat { next, .. }
            | Op::Atomic { next }
            | Op::Assert { next, .. }
            | Op::GroupRefExists { no: next, .. }
            | Op::Repeat { until: next, .. },
        ) = self.ops.get_mut(at)
        {
            *next = target;
        }
    }

    fn literal_unit(point: u32, flags: u32, negate: bool) -> Unit {
        let exact = || {
            if negate {
                Unit::NotLiteral(point, Fold::Exact)
            } else {
                Unit::Literal(point, Fold::Exact)
            }
        };
        if flags & IGNORECASE == 0 {
            return exact();
        }
        if flags & UNICODE == 0 {
            if !ascii_is_cased(point) {
                return exact();
            }
            let lower = ascii_lower(point);
            return if negate {
                Unit::NotLiteral(lower, Fold::Ascii)
            } else {
                Unit::Literal(lower, Fold::Ascii)
            };
        }
        if !sre_is_cased(point) {
            return exact();
        }
        let lower = sre_lower(point);
        let fixes = extra_cases(lower);
        if fixes.is_empty() {
            return if negate {
                Unit::NotLiteral(lower, Fold::Unicode)
            } else {
                Unit::Literal(lower, Fold::Unicode)
            };
        }
        let members = std::iter::once(lower)
            .chain(fixes.iter().copied())
            .map(Member::Literal)
            .collect();
        Unit::In(
            Box::new(CharSet {
                negate,
                bitmap: Vec::new(),
                members,
            }),
            Fold::Unicode,
        )
    }

    fn set_unit(items: &[SetItem], flags: u32) -> Unit {
        let unicode = flags & UNICODE != 0;
        let ignore = flags & IGNORECASE != 0;
        let fixup = |point: u32| match (ignore, unicode) {
            (false, _) => point,
            (true, true) => sre_lower(point),
            (true, false) => ascii_lower(point),
        };
        let is_cased = |point: u32| {
            if unicode {
                sre_is_cased(point)
            } else {
                ascii_is_cased(point)
            }
        };
        let fixes = |point: u32| {
            if ignore && unicode {
                extra_cases(point)
            } else {
                &[]
            }
        };
        let mut set = CharSet {
            negate: false,
            bitmap: vec![0; (BMP / 64) as usize],
            members: Vec::new(),
        };
        let mut has_cased = false;
        for item in items {
            match *item {
                SetItem::Negate => set.negate = true,
                SetItem::Literal(point) => {
                    let lower = fixup(point);
                    if ignore && !has_cased && is_cased(lower) {
                        has_cased = true;
                    }
                    if lower >= BMP {
                        set.members.push(Member::Literal(lower));
                        continue;
                    }
                    set.mark(lower);
                    for &fix in fixes(lower) {
                        set.mark(fix);
                    }
                }
                SetItem::Range(low, high) => {
                    let mut overflow = false;
                    for point in low..=high {
                        let lower = fixup(point);
                        if lower >= BMP {
                            overflow = true;
                            break;
                        }
                        set.mark(lower);
                        for &fix in fixes(lower) {
                            set.mark(fix);
                        }
                    }
                    if overflow {
                        if ignore {
                            has_cased = true;
                        }
                        set.members.push(if ignore && unicode {
                            Member::RangeIgnoringCase(low, high)
                        } else {
                            Member::Range(low, high)
                        });
                    } else if ignore && !has_cased {
                        has_cased = (low..=high).any(is_cased);
                    }
                }
                SetItem::Category(category) => {
                    set.members.push(Member::Category(category, unicode));
                }
            }
        }
        let fold = match (ignore && has_cased, unicode) {
            (false, _) => Fold::Exact,
            (true, true) => Fold::Unicode,
            (true, false) => Fold::Ascii,
        };
        Unit::In(Box::new(set), fold)
    }

    fn unit_of(node: &Node, flags: u32) -> Option<Unit> {
        match node {
            Node::Literal(point) => Some(Self::literal_unit(*point, flags, false)),
            Node::NotLiteral(point) => Some(Self::literal_unit(*point, flags, true)),
            Node::Any if flags & DOTALL != 0 => Some(Unit::AnyAll),
            Node::Any => Some(Unit::Any),
            Node::In(items) => Some(Self::set_unit(items, flags)),
            Node::At(_)
            | Node::Branch(_)
            | Node::Repeat { .. }
            | Node::Group { .. }
            | Node::Atomic(_)
            | Node::Assert { .. }
            | Node::GroupRef(_)
            | Node::GroupRefExists { .. } => None,
        }
    }

    fn simple_unit(item: &[Node], flags: u32) -> Option<Unit> {
        match item {
            [
                Node::Group {
                    group: None,
                    add,
                    del,
                    body,
                },
            ] => Self::simple_unit(body, combine_flags(flags, *add, *del)),
            [node] => Self::unit_of(node, flags),
            _ => None,
        }
    }

    fn compile(&mut self, nodes: &[Node], flags: u32) -> Result<(), Fail> {
        for node in nodes {
            if let Some(unit) = Self::unit_of(node, flags) {
                self.ops.push(Op::Unit(unit));
                continue;
            }
            match node {
                Node::At(kind) => {
                    let multiline = flags & MULTILINE != 0;
                    let unicode = flags & UNICODE != 0;
                    self.ops.push(Op::At(match kind {
                        AtKind::Beginning if multiline => At::BeginningLine,
                        AtKind::Beginning => At::Beginning,
                        AtKind::End if multiline => At::EndLine,
                        AtKind::End => At::End,
                        AtKind::BeginningString => At::BeginningString,
                        AtKind::EndString => At::EndString,
                        AtKind::Boundary => At::Boundary(unicode),
                        AtKind::NonBoundary => At::NonBoundary(unicode),
                    }));
                }
                Node::Branch(alternatives) => {
                    let branch = self.ops.len();
                    self.ops.push(Op::Branch(Vec::new()));
                    let mut starts = Vec::new();
                    let mut jumps = Vec::new();
                    for alternative in alternatives {
                        starts.push(self.ops.len());
                        self.compile(alternative, flags)?;
                        jumps.push(self.ops.len());
                        self.ops.push(Op::Jump(0));
                    }
                    let end = self.ops.len();
                    for jump in jumps {
                        self.patch(jump, end);
                    }
                    if let Some(Op::Branch(slots)) = self.ops.get_mut(branch) {
                        *slots = starts;
                    }
                }
                Node::Repeat {
                    min,
                    max,
                    kind,
                    item,
                } => {
                    if flags & TEMPLATE != 0 {
                        return Err(Fail::Syntax);
                    }
                    let (min, max) = (*min, *max);
                    if let Some(unit) = Self::simple_unit(item, flags) {
                        self.ops.push(Op::RepeatOne {
                            min,
                            max,
                            unit,
                            kind: *kind,
                        });
                        continue;
                    }
                    let start = self.ops.len();
                    match kind {
                        RepeatKind::Possessive => {
                            self.ops.push(Op::PossessiveRepeat { min, max, next: 0 });
                            self.compile(item, flags)?;
                            self.ops.push(Op::Success);
                            let end = self.ops.len();
                            self.patch(start, end);
                        }
                        RepeatKind::Greedy | RepeatKind::Lazy => {
                            self.ops.push(Op::Repeat { min, max, until: 0 });
                            self.compile(item, flags)?;
                            let until = self.ops.len();
                            self.ops.push(if *kind == RepeatKind::Greedy {
                                Op::MaxUntil
                            } else {
                                Op::MinUntil
                            });
                            self.patch(start, until);
                        }
                    }
                }
                Node::Group {
                    group,
                    add,
                    del,
                    body,
                } => {
                    if let Some(group) = group {
                        self.ops.push(Op::Mark((group - 1) * 2));
                    }
                    self.compile(body, combine_flags(flags, *add, *del))?;
                    if let Some(group) = group {
                        self.ops.push(Op::Mark((group - 1) * 2 + 1));
                    }
                }
                Node::Atomic(body) => {
                    let start = self.ops.len();
                    self.ops.push(Op::Atomic { next: 0 });
                    self.compile(body, flags)?;
                    self.ops.push(Op::Success);
                    let end = self.ops.len();
                    self.patch(start, end);
                }
                Node::Assert {
                    behind,
                    negate,
                    body,
                } => {
                    let back = if *behind {
                        let (low, high) = width_of(body, self.widths);
                        if low > MAXCODE || low != high {
                            return Err(Fail::Syntax);
                        }
                        usize::try_from(low).map_err(|_| Fail::Syntax)?
                    } else {
                        0
                    };
                    let start = self.ops.len();
                    self.ops.push(Op::Assert {
                        back,
                        negate: *negate,
                        next: 0,
                    });
                    self.compile(body, flags)?;
                    self.ops.push(Op::Success);
                    let end = self.ops.len();
                    self.patch(start, end);
                }
                Node::GroupRef(group) => {
                    let fold = match (flags & IGNORECASE != 0, flags & UNICODE != 0) {
                        (false, _) => Fold::Exact,
                        (true, false) => Fold::Ascii,
                        (true, true) => Fold::Unicode,
                    };
                    self.ops.push(Op::GroupRef {
                        group: group - 1,
                        fold,
                    });
                }
                Node::GroupRefExists { group, yes, no } => {
                    let start = self.ops.len();
                    self.ops.push(Op::GroupRefExists {
                        group: group - 1,
                        no: 0,
                    });
                    self.compile(yes, flags)?;
                    match no {
                        Some(no) => {
                            let jump = self.ops.len();
                            self.ops.push(Op::Jump(0));
                            let otherwise = self.ops.len();
                            self.patch(start, otherwise);
                            self.compile(no, flags)?;
                            let end = self.ops.len();
                            self.patch(jump, end);
                        }
                        None => {
                            let end = self.ops.len();
                            self.patch(start, end);
                        }
                    }
                }
                Node::Literal(_) | Node::NotLiteral(_) | Node::Any | Node::In(_) => {}
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct Regex {
    ops: Vec<Op>,
    marks: usize,
    min_width: usize,
}

#[derive(Debug)]
pub(crate) enum Compiled {
    Expression(Regex),
    Invalid,
}

pub(crate) fn compile_ignoring_case(pattern: &str) -> Result<Compiled, PatternError> {
    let source: Vec<u32> = pattern.chars().map(u32::from).collect();
    match compile_points(&source, IGNORECASE) {
        Ok(regex) => Ok(Compiled::Expression(regex)),
        Err(Fail::Syntax) => Ok(Compiled::Invalid),
        Err(Fail::Fatal(error)) => Err(error),
    }
}

fn compile_points(source: &[u32], flags: u32) -> Result<Regex, Fail> {
    let mut parser = Parser {
        source,
        index: 0,
        next: None,
        flags,
        names: Vec::new(),
        widths: vec![None],
        lookbehind_groups: None,
        conditional_refs: Vec::new(),
        depth: 0,
    };
    parser.advance()?;
    let nodes = parser.parse_pattern(flags & VERBOSE != 0)?;
    let mut flags = parser.flags;
    if flags & ASCII == 0 {
        flags |= UNICODE;
    } else if flags & UNICODE != 0 {
        return Err(PatternError::IncompatibleFlags.into());
    }
    if parser.next.is_some() {
        return Err(Fail::Syntax);
    }
    if parser
        .conditional_refs
        .iter()
        .any(|&group| group >= parser.groups())
    {
        return Err(Fail::Syntax);
    }
    let (min_width, _) = width_of(&nodes, &parser.widths);
    let mut compiler = Compiler {
        ops: Vec::new(),
        widths: &parser.widths,
    };
    compiler.compile(&nodes, flags)?;
    compiler.ops.push(Op::Success);
    Ok(Regex {
        ops: compiler.ops,
        marks: parser.widths.len().saturating_sub(1) * 2,
        min_width: usize::try_from(min_width.min(MAXCODE)).unwrap_or(usize::MAX),
    })
}

type Marks = Vec<Option<usize>>;

struct RepeatContext {
    count: i64,
    min: u64,
    max: u64,
    body: usize,
    until: usize,
    last_ptr: Option<usize>,
    prev: Option<usize>,
}

enum Frame {
    Branch {
        op: usize,
        next: usize,
        ptr: usize,
        lastmark: isize,
        marks: Option<Marks>,
    },
    RepeatOne {
        op: usize,
        count: u64,
        ptr: usize,
        lastmark: isize,
        marks: Option<Marks>,
    },
    Repeat {
        rep: usize,
    },
    UntilFirst {
        rep: usize,
        count: i64,
    },
    MaxUntilMore {
        rep: usize,
        count: i64,
        ptr: usize,
        lastmark: isize,
        marks: Marks,
        last_ptr: Option<usize>,
    },
    MaxUntilTail {
        rep: usize,
    },
    MinUntilTail {
        rep: usize,
        count: i64,
        ptr: usize,
        lastmark: isize,
        marks: Option<Marks>,
    },
    MinUntilMore {
        rep: usize,
        count: i64,
        last_ptr: Option<usize>,
    },
    Possessive {
        op: usize,
        rep: usize,
        count: u64,
        more: Option<(usize, isize, Marks)>,
    },
    Atomic {
        next: usize,
    },
    Assert {
        next: usize,
        ptr: usize,
    },
    AssertNot {
        next: usize,
        ptr: usize,
        lastmark: isize,
        marks: Option<Marks>,
    },
}

enum Flow {
    Run(usize, usize),
    Return(bool),
}

struct Machine<'a> {
    ops: &'a [Op],
    text: &'a [u32],
    marks: Marks,
    lastmark: isize,
    repeats: Vec<RepeatContext>,
    repeat: Option<usize>,
    stack: Vec<Frame>,
    success_ptr: usize,
}

impl<'a> Machine<'a> {
    fn op(&self, pc: usize) -> Option<&'a Op> {
        self.ops.get(pc)
    }

    fn at_text(&self, ptr: usize) -> Option<u32> {
        self.text.get(ptr).copied()
    }

    fn saved_marks(&self) -> Option<Marks> {
        self.repeat.map(|_| self.marks.clone())
    }

    fn restore(&mut self, lastmark: isize, marks: Option<Marks>) {
        if let Some(marks) = marks {
            self.marks = marks;
        }
        self.lastmark = lastmark;
    }

    fn rep(&mut self, rep: usize) -> Option<&mut RepeatContext> {
        self.repeats.get_mut(rep)
    }

    fn count_units(&self, unit: &Unit, ptr: usize, limit: u64) -> u64 {
        let mut count = 0;
        while count < limit
            && self
                .at_text(ptr + count as usize)
                .is_some_and(|point| unit.matches(point))
        {
            count += 1;
        }
        count
    }

    fn is_word_at(&self, ptr: usize, unicode: bool) -> bool {
        self.at_text(ptr).is_some_and(|point| {
            if unicode {
                is_word(point)
            } else {
                u8::try_from(point).is_ok_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            }
        })
    }

    fn at(&self, ptr: usize, at: At) -> bool {
        let end = self.text.len();
        let newline = u32::from('\n');
        match at {
            At::Beginning | At::BeginningString => ptr == 0,
            At::BeginningLine => ptr == 0 || self.at_text(ptr - 1) == Some(newline),
            At::End => ptr == end || (ptr + 1 == end && self.at_text(ptr) == Some(newline)),
            At::EndLine => ptr == end || self.at_text(ptr) == Some(newline),
            At::EndString => ptr == end,
            At::Boundary(unicode) | At::NonBoundary(unicode) => {
                if end == 0 {
                    return false;
                }
                let before = ptr > 0 && self.is_word_at(ptr - 1, unicode);
                let here = ptr < end && self.is_word_at(ptr, unicode);
                (before != here) == matches!(at, At::Boundary(_))
            }
        }
    }

    fn group_span(&self, group: usize) -> Option<(usize, usize)> {
        let start_mark = group * 2;
        if isize::try_from(start_mark).map_or(true, |mark| mark >= self.lastmark) {
            return None;
        }
        let start = self.marks.get(start_mark).copied().flatten()?;
        let end = self.marks.get(start_mark + 1).copied().flatten()?;
        (end >= start).then_some((start, end))
    }

    fn set_mark(&mut self, index: usize, ptr: usize) {
        let as_signed = isize::try_from(index).unwrap_or(isize::MAX);
        if as_signed > self.lastmark {
            let from = usize::try_from(self.lastmark + 1).unwrap_or(0);
            for slot in self.marks.iter_mut().take(index).skip(from) {
                *slot = None;
            }
            self.lastmark = as_signed;
        }
        if let Some(slot) = self.marks.get_mut(index) {
            *slot = Some(ptr);
        }
    }

    fn execute(&mut self, mut pc: usize, mut ptr: usize) -> Flow {
        loop {
            let Some(op) = self.op(pc) else {
                return Flow::Return(false);
            };
            match op {
                Op::Success => {
                    self.success_ptr = ptr;
                    return Flow::Return(true);
                }
                Op::Unit(unit) => {
                    if !self.at_text(ptr).is_some_and(|point| unit.matches(point)) {
                        return Flow::Return(false);
                    }
                    ptr += 1;
                    pc += 1;
                }
                Op::At(at) => {
                    if !self.at(ptr, *at) {
                        return Flow::Return(false);
                    }
                    pc += 1;
                }
                Op::Mark(index) => {
                    let index = *index;
                    self.set_mark(index, ptr);
                    pc += 1;
                }
                Op::Jump(target) => pc = *target,
                Op::Branch(alternatives) => {
                    let Some(&first) = alternatives.first() else {
                        return Flow::Return(false);
                    };
                    let frame = Frame::Branch {
                        op: pc,
                        next: 1,
                        ptr,
                        lastmark: self.lastmark,
                        marks: self.saved_marks(),
                    };
                    self.stack.push(frame);
                    pc = first;
                }
                Op::RepeatOne {
                    min,
                    max,
                    unit,
                    kind,
                } => {
                    let available = (self.text.len() - ptr) as u64;
                    if *min > available {
                        return Flow::Return(false);
                    }
                    let (min, kind) = (*min, *kind);
                    let count = match kind {
                        RepeatKind::Lazy if min == 0 => 0,
                        RepeatKind::Lazy => self.count_units(unit, ptr, min),
                        RepeatKind::Greedy | RepeatKind::Possessive => {
                            self.count_units(unit, ptr, *max)
                        }
                    };
                    if count < min {
                        return Flow::Return(false);
                    }
                    ptr += count as usize;
                    if kind != RepeatKind::Possessive {
                        let frame = Frame::RepeatOne {
                            op: pc,
                            count,
                            ptr,
                            lastmark: self.lastmark,
                            marks: self.saved_marks(),
                        };
                        self.stack.push(frame);
                    }
                    pc += 1;
                }
                Op::Repeat { min, max, until } => {
                    let context = RepeatContext {
                        count: -1,
                        min: *min,
                        max: *max,
                        body: pc + 1,
                        until: *until,
                        last_ptr: None,
                        prev: self.repeat,
                    };
                    pc = *until;
                    let rep = self.repeats.len();
                    self.repeats.push(context);
                    self.repeat = Some(rep);
                    self.stack.push(Frame::Repeat { rep });
                }
                Op::MaxUntil | Op::MinUntil => {
                    let greedy = matches!(op, Op::MaxUntil);
                    let Some(rep) = self.repeat else {
                        return Flow::Return(false);
                    };
                    return if greedy {
                        self.max_until(rep, ptr)
                    } else {
                        self.min_until(rep, ptr)
                    };
                }
                Op::PossessiveRepeat { min, max, next } => {
                    let context = RepeatContext {
                        count: -1,
                        min: *min,
                        max: *max,
                        body: pc + 1,
                        until: *next,
                        last_ptr: None,
                        prev: self.repeat,
                    };
                    let rep = self.repeats.len();
                    self.repeats.push(context);
                    self.repeat = Some(rep);
                    return self.possessive_step(pc, rep, 0, ptr, None);
                }
                Op::Atomic { next } => {
                    self.stack.push(Frame::Atomic { next: *next });
                    pc += 1;
                }
                Op::Assert { back, negate, next } => {
                    let (back, next) = (*back, *next);
                    if *negate {
                        if ptr < back {
                            pc = next;
                            continue;
                        }
                        let frame = Frame::AssertNot {
                            next,
                            ptr,
                            lastmark: self.lastmark,
                            marks: self.saved_marks(),
                        };
                        self.stack.push(frame);
                    } else {
                        if ptr < back {
                            return Flow::Return(false);
                        }
                        self.stack.push(Frame::Assert { next, ptr });
                    }
                    pc += 1;
                    ptr -= back;
                }
                Op::GroupRef { group, fold } => {
                    let Some((start, end)) = self.group_span(*group) else {
                        return Flow::Return(false);
                    };
                    for offset in 0..end - start {
                        let wanted = self.at_text(start + offset);
                        let found = self.at_text(ptr + offset);
                        match (wanted, found) {
                            (Some(wanted), Some(found))
                                if fold.apply(wanted) == fold.apply(found) => {}
                            (Some(_) | None, Some(_) | None) => return Flow::Return(false),
                        }
                    }
                    ptr += end - start;
                    pc += 1;
                }
                Op::GroupRefExists { group, no } => {
                    pc = if self.group_span(*group).is_some() {
                        pc + 1
                    } else {
                        *no
                    };
                }
            }
        }
    }

    fn max_until(&mut self, rep: usize, ptr: usize) -> Flow {
        let lastmark = self.lastmark;
        let marks = self.marks.clone();
        let Some(context) = self.rep(rep) else {
            return Flow::Return(false);
        };
        let count = context.count + 1;
        let body = context.body;
        if count < context.min as i64 {
            context.count = count;
            self.stack.push(Frame::UntilFirst { rep, count });
            return Flow::Run(body, ptr);
        }
        if ((count as u64) < context.max || context.max == MAXREPEAT)
            && context.last_ptr != Some(ptr)
        {
            context.count = count;
            let last_ptr = context.last_ptr.replace(ptr);
            self.stack.push(Frame::MaxUntilMore {
                rep,
                count,
                ptr,
                lastmark,
                marks,
                last_ptr,
            });
            return Flow::Run(body, ptr);
        }
        self.max_until_tail(rep, ptr)
    }

    fn max_until_tail(&mut self, rep: usize, ptr: usize) -> Flow {
        let Some(context) = self.repeats.get(rep) else {
            return Flow::Return(false);
        };
        let tail = context.until + 1;
        self.repeat = context.prev;
        self.stack.push(Frame::MaxUntilTail { rep });
        Flow::Run(tail, ptr)
    }

    fn min_until(&mut self, rep: usize, ptr: usize) -> Flow {
        let Some(context) = self.rep(rep) else {
            return Flow::Return(false);
        };
        let count = context.count + 1;
        let body = context.body;
        let tail = context.until + 1;
        let prev = context.prev;
        if count < context.min as i64 {
            context.count = count;
            self.stack.push(Frame::UntilFirst { rep, count });
            return Flow::Run(body, ptr);
        }
        self.repeat = prev;
        let frame = Frame::MinUntilTail {
            rep,
            count,
            ptr,
            lastmark: self.lastmark,
            marks: self.saved_marks(),
        };
        self.stack.push(frame);
        Flow::Run(tail, ptr)
    }

    fn possessive_step(
        &mut self,
        op: usize,
        rep: usize,
        count: u64,
        state_ptr: usize,
        previous: Option<usize>,
    ) -> Flow {
        let Some(context) = self.repeats.get(rep) else {
            return Flow::Return(false);
        };
        let (min, max, body, next, prev) = (
            context.min,
            context.max,
            context.body,
            context.until,
            context.prev,
        );
        if count < min {
            self.stack.push(Frame::Possessive {
                op,
                rep,
                count,
                more: None,
            });
            return Flow::Run(body, state_ptr);
        }
        if (count < max || max == MAXREPEAT) && previous != Some(state_ptr) {
            let frame = Frame::Possessive {
                op,
                rep,
                count,
                more: Some((state_ptr, self.lastmark, self.marks.clone())),
            };
            self.stack.push(frame);
            return Flow::Run(body, state_ptr);
        }
        self.repeat = prev;
        self.repeats.truncate(rep);
        Flow::Run(next, state_ptr)
    }

    fn resume(&mut self, frame: Frame, ret: bool) -> Flow {
        match frame {
            Frame::Branch {
                op,
                next,
                ptr,
                lastmark,
                marks,
            } => {
                if ret {
                    return Flow::Return(true);
                }
                if let Some(saved) = &marks {
                    self.marks.clone_from(saved);
                }
                self.lastmark = lastmark;
                let Some(Op::Branch(alternatives)) = self.op(op) else {
                    return Flow::Return(false);
                };
                let Some(&start) = alternatives.get(next) else {
                    return Flow::Return(false);
                };
                self.stack.push(Frame::Branch {
                    op,
                    next: next + 1,
                    ptr,
                    lastmark,
                    marks,
                });
                Flow::Run(start, ptr)
            }
            Frame::RepeatOne {
                op,
                count,
                ptr,
                lastmark,
                marks,
            } => {
                if ret {
                    return Flow::Return(true);
                }
                let Some(Op::RepeatOne {
                    min,
                    max,
                    unit,
                    kind,
                }) = self.op(op)
                else {
                    return Flow::Return(false);
                };
                let (min, max, greedy) = (*min, *max, *kind == RepeatKind::Greedy);
                let (count, ptr) = if greedy {
                    if count <= min {
                        return Flow::Return(false);
                    }
                    (count - 1, ptr - 1)
                } else {
                    let matched = self.at_text(ptr).is_some_and(|point| unit.matches(point));
                    if !matched || (max != MAXREPEAT && count + 1 > max) {
                        return Flow::Return(false);
                    }
                    (count + 1, ptr + 1)
                };
                if let Some(saved) = &marks {
                    self.marks.clone_from(saved);
                }
                self.lastmark = lastmark;
                self.stack.push(Frame::RepeatOne {
                    op,
                    count,
                    ptr,
                    lastmark,
                    marks,
                });
                Flow::Run(op + 1, ptr)
            }
            Frame::Repeat { rep } => {
                self.repeat = self.repeats.get(rep).and_then(|context| context.prev);
                self.repeats.truncate(rep);
                Flow::Return(ret)
            }
            Frame::UntilFirst { rep, count } => {
                if !ret && let Some(context) = self.rep(rep) {
                    context.count = count - 1;
                }
                Flow::Return(ret)
            }
            Frame::MaxUntilMore {
                rep,
                count,
                ptr,
                lastmark,
                marks,
                last_ptr,
            } => {
                if let Some(context) = self.rep(rep) {
                    context.last_ptr = last_ptr;
                }
                if ret {
                    return Flow::Return(true);
                }
                self.marks = marks;
                self.lastmark = lastmark;
                if let Some(context) = self.rep(rep) {
                    context.count = count - 1;
                }
                self.max_until_tail(rep, ptr)
            }
            Frame::MaxUntilTail { rep } => {
                self.repeat = Some(rep);
                Flow::Return(ret)
            }
            Frame::MinUntilTail {
                rep,
                count,
                ptr,
                lastmark,
                marks,
            } => {
                self.repeat = Some(rep);
                if ret {
                    return Flow::Return(true);
                }
                self.restore(lastmark, marks);
                let Some(context) = self.rep(rep) else {
                    return Flow::Return(false);
                };
                if (context.max != MAXREPEAT && count as u64 >= context.max)
                    || context.last_ptr == Some(ptr)
                {
                    return Flow::Return(false);
                }
                context.count = count;
                let last_ptr = context.last_ptr.replace(ptr);
                let body = context.body;
                self.stack.push(Frame::MinUntilMore {
                    rep,
                    count,
                    last_ptr,
                });
                Flow::Run(body, ptr)
            }
            Frame::MinUntilMore {
                rep,
                count,
                last_ptr,
            } => {
                if let Some(context) = self.rep(rep) {
                    context.last_ptr = last_ptr;
                    if !ret {
                        context.count = count - 1;
                    }
                }
                Flow::Return(ret)
            }
            Frame::Possessive {
                op,
                rep,
                count,
                more,
            } => match (ret, more) {
                (true, more) => {
                    let previous = more.map(|(previous, _, _)| previous);
                    let success = self.success_ptr;
                    self.possessive_step(op, rep, count + 1, success, previous)
                }
                (false, None) => {
                    self.repeat = self.repeats.get(rep).and_then(|context| context.prev);
                    self.repeats.truncate(rep);
                    Flow::Return(false)
                }
                (false, Some((previous, lastmark, marks))) => {
                    self.marks = marks;
                    self.lastmark = lastmark;
                    let Some(context) = self.repeats.get(rep) else {
                        return Flow::Return(false);
                    };
                    let next = context.until;
                    self.repeat = context.prev;
                    self.repeats.truncate(rep);
                    Flow::Run(next, previous)
                }
            },
            Frame::Atomic { next } => {
                if ret {
                    Flow::Run(next, self.success_ptr)
                } else {
                    Flow::Return(false)
                }
            }
            Frame::Assert { next, ptr } => {
                if ret {
                    Flow::Run(next, ptr)
                } else {
                    Flow::Return(false)
                }
            }
            Frame::AssertNot {
                next,
                ptr,
                lastmark,
                marks,
            } => {
                if ret {
                    return Flow::Return(false);
                }
                self.restore(lastmark, marks);
                Flow::Run(next, ptr)
            }
        }
    }

    fn run(&mut self, start: usize) -> bool {
        let mut flow = Flow::Run(0, start);
        loop {
            flow = match flow {
                Flow::Run(pc, ptr) => self.execute(pc, ptr),
                Flow::Return(ret) => match self.stack.pop() {
                    Some(frame) => self.resume(frame, ret),
                    None => return ret,
                },
            };
        }
    }
}

impl Regex {
    pub fn search(&self, text: &[u32]) -> bool {
        let Some(last_start) = text.len().checked_sub(self.min_width) else {
            return false;
        };
        let mut machine = Machine {
            ops: &self.ops,
            text,
            marks: vec![None; self.marks],
            lastmark: -1,
            repeats: Vec::new(),
            repeat: None,
            stack: Vec::new(),
            success_ptr: 0,
        };
        (0..=last_start).any(|start| {
            machine.lastmark = -1;
            machine.repeat = None;
            machine.repeats.clear();
            machine.stack.clear();
            machine.run(start)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Compiled, PatternError, compile_ignoring_case};

    fn found(pattern: &str, text: &str) -> bool {
        let points: Vec<u32> = text.chars().map(u32::from).collect();
        match compile_ignoring_case(pattern) {
            Ok(Compiled::Expression(regex)) => regex.search(&points),
            Ok(Compiled::Invalid) | Err(_) => panic!("{pattern} did not compile"),
        }
    }

    #[test]
    fn long_subjects_do_not_exhaust_the_stack() {
        let text = "ab".repeat(50_000);
        assert!(found("(?:a|b)*$", &text));
        assert!(found("(a|b)+?$", &text));
        assert!(!found("(?:ab)*c", &"ab".repeat(2_000)));
    }

    #[test]
    fn subjects_shorter_than_the_pattern_minimum_are_not_searched() {
        assert!(!found("(?:ab){12001}", &"ab".repeat(12_000)));
        assert!(found("(?:ab){12000}$", &"ab".repeat(12_000)));
    }

    #[test]
    fn deep_groups_are_refused_before_recursing_far() {
        let deep = format!("{}a{}", "(".repeat(5_000), ")".repeat(5_000));
        assert_eq!(
            Some(PatternError::TooDeep),
            compile_ignoring_case(&deep).err()
        );
    }
}
