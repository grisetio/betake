use std::fmt::Write as _;
use std::iter::Peekable;
use std::str::Chars;

use crate::unicode::{CodePointSet, UnicodeData};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternFlags {
    IgnoreCase,
    IgnoreCaseMultiline,
}

impl PatternFlags {
    pub fn multiline(self) -> bool {
        match self {
            Self::IgnoreCase => false,
            Self::IgnoreCaseMultiline => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    #[error("unexpected end of pattern")]
    UnexpectedEnd,
    #[error("unbalanced parenthesis at character {0}")]
    UnbalancedParenthesis(usize),
    #[error("unsupported syntax {0:?}")]
    Unsupported(String),
    #[error("Python's \\b has no Rust equivalent")]
    WordBoundary,
    #[error("$ without MULTILINE is supported only where nothing can follow it")]
    DollarBeforeMore,
    #[error("non-ASCII character {0:?} under IGNORECASE")]
    NonAsciiIgnoreCase(char),
    #[error("negated class with letters under IGNORECASE")]
    NegatedCasedClass,
    #[error("empty class")]
    EmptyClass,
}

#[derive(Clone, Debug)]
enum Node {
    Literal(char),
    Class(CodePointSet),
    Start,
    End,
    Group(Vec<Vec<Item>>),
}

#[derive(Clone, Debug)]
struct Item {
    node: Node,
    repeat: Option<String>,
}

pub fn translate(
    data: &UnicodeData,
    pattern: &str,
    flags: PatternFlags,
) -> Result<String, PatternError> {
    let mut parser = Parser {
        data,
        characters: pattern.chars().peekable(),
        position: 0,
    };
    let branches = parser.alternation()?;
    if parser.characters.peek().is_some() {
        return Err(PatternError::UnbalancedParenthesis(parser.position));
    }
    let mut output = String::new();
    render_alternation(data, &branches, flags, true, &mut output)?;
    Ok(output)
}

struct Parser<'pattern> {
    data: &'pattern UnicodeData,
    characters: Peekable<Chars<'pattern>>,
    position: usize,
}

impl Parser<'_> {
    fn next(&mut self) -> Result<char, PatternError> {
        self.position += 1;
        self.characters.next().ok_or(PatternError::UnexpectedEnd)
    }

    fn eat(&mut self, expected: char) -> bool {
        if self.characters.peek() == Some(&expected) {
            self.position += 1;
            self.characters.next();
            true
        } else {
            false
        }
    }

    fn alternation(&mut self) -> Result<Vec<Vec<Item>>, PatternError> {
        let mut branches = vec![self.sequence()?];
        while self.eat('|') {
            branches.push(self.sequence()?);
        }
        Ok(branches)
    }

    fn sequence(&mut self) -> Result<Vec<Item>, PatternError> {
        let mut items = Vec::new();
        while let Some(&next) = self.characters.peek() {
            if next == '|' || next == ')' {
                break;
            }
            let node = self.atom()?;
            let repeat = self.repeat()?;
            items.push(Item { node, repeat });
        }
        Ok(items)
    }

    fn atom(&mut self) -> Result<Node, PatternError> {
        match self.next()? {
            '(' => {
                if self.eat('?') && !self.eat(':') {
                    return Err(PatternError::Unsupported("(?".to_owned()));
                }
                let opened = self.position;
                let branches = self.alternation()?;
                if !self.eat(')') {
                    return Err(PatternError::UnbalancedParenthesis(opened));
                }
                Ok(Node::Group(branches))
            }
            '[' => self.class(),
            '.' => Ok(Node::Class(
                CodePointSet::from_ranges(vec![(u32::from('\n'), u32::from('\n'))]).complement(),
            )),
            '^' => Ok(Node::Start),
            '$' => Ok(Node::End),
            '\\' => self.escape(),
            character @ ('*' | '+' | '?' | '{' | ')') => {
                Err(PatternError::Unsupported(character.to_string()))
            }
            character => Ok(Node::Literal(character)),
        }
    }

    fn escape(&mut self) -> Result<Node, PatternError> {
        match self.next()? {
            'b' => Err(PatternError::WordBoundary),
            'n' => Ok(Node::Literal('\n')),
            category @ ('d' | 's' | 'S' | 'w' | 'W') => Ok(Node::Class(self.category(category))),
            character if character.is_ascii_punctuation() => Ok(Node::Literal(character)),
            character => Err(PatternError::Unsupported(format!("\\{character}"))),
        }
    }

    fn category(&self, category: char) -> CodePointSet {
        match category {
            'd' => self.data.decimal.clone(),
            's' => self.data.space.clone(),
            'S' => self.data.space.complement(),
            'w' => self.data.word.clone(),
            _ => self.data.word.complement(),
        }
    }

    fn class(&mut self) -> Result<Node, PatternError> {
        let negated = self.eat('^');
        let mut ranges = Vec::new();
        let mut categories = CodePointSet::default();
        let mut first = true;
        loop {
            let character = self.next()?;
            if character == ']' && !first {
                break;
            }
            first = false;
            let low = if character == '\\' {
                match self.next()? {
                    'n' => '\n',
                    category @ ('d' | 's' | 'S' | 'w' | 'W') => {
                        categories = categories.union(&self.category(category));
                        continue;
                    }
                    escaped if escaped.is_ascii_punctuation() => escaped,
                    escaped => return Err(PatternError::Unsupported(format!("\\{escaped}"))),
                }
            } else {
                character
            };
            let high = if self.characters.peek() == Some(&'-') {
                let mut lookahead = self.characters.clone();
                lookahead.next();
                match lookahead.next() {
                    Some(']') | None => low,
                    Some('\\') => {
                        return Err(PatternError::Unsupported("escaped range end".to_owned()));
                    }
                    Some(high) => {
                        self.next()?;
                        self.next()?;
                        high
                    }
                }
            } else {
                low
            };
            ranges.push((low, high));
        }
        let mut members = Vec::new();
        for (low, high) in ranges {
            for code in u32::from(low)..=u32::from(high) {
                let Some(character) = char::from_u32(code) else {
                    continue;
                };
                members.extend(self.case_variants(character, negated)?);
            }
        }
        let set = CodePointSet::from_ranges(
            members
                .into_iter()
                .map(|member| (u32::from(member), u32::from(member)))
                .collect(),
        )
        .union(&categories);
        let set = if negated { set.complement() } else { set };
        if set.is_empty() {
            return Err(PatternError::EmptyClass);
        }
        Ok(Node::Class(set))
    }

    fn case_variants(&self, character: char, negated: bool) -> Result<Vec<char>, PatternError> {
        if !character.is_ascii() {
            return Err(PatternError::NonAsciiIgnoreCase(character));
        }
        match self
            .data
            .ignorecase_variants(character.to_ascii_lowercase())
        {
            Some(_) if negated => Err(PatternError::NegatedCasedClass),
            Some(variants) => Ok(variants.to_vec()),
            None => Ok(vec![character]),
        }
    }

    fn repeat(&mut self) -> Result<Option<String>, PatternError> {
        let repeat = match self.characters.peek() {
            Some('*' | '+' | '?') => self.next()?.to_string(),
            Some('{') => {
                let mut repeat = String::new();
                loop {
                    let character = self.next()?;
                    repeat.push(character);
                    if character == '}' {
                        break;
                    }
                    if !(character.is_ascii_digit() || character == ',' || character == '{') {
                        return Err(PatternError::Unsupported(repeat));
                    }
                }
                let counts = repeat.trim_start_matches('{').trim_end_matches('}');
                let well_formed = match counts.split_once(',') {
                    Some((low, high)) => {
                        !low.is_empty() && (high.is_empty() || high.parse::<u32>().is_ok())
                    }
                    None => !counts.is_empty(),
                };
                if !well_formed {
                    return Err(PatternError::Unsupported(repeat));
                }
                repeat
            }
            Some(_) | None => return Ok(None),
        };
        if matches!(self.characters.peek(), Some('?' | '+' | '*' | '{')) {
            return Err(PatternError::Unsupported(format!(
                "{repeat}{}",
                self.characters.peek().copied().unwrap_or_default()
            )));
        }
        Ok(Some(repeat))
    }
}

fn render_alternation(
    data: &UnicodeData,
    branches: &[Vec<Item>],
    flags: PatternFlags,
    tail: bool,
    output: &mut String,
) -> Result<(), PatternError> {
    for (index, branch) in branches.iter().enumerate() {
        if index > 0 {
            output.push('|');
        }
        for (position, item) in branch.iter().enumerate() {
            let item_tail = tail && item.repeat.is_none() && position + 1 == branch.len();
            render_node(data, &item.node, flags, item_tail, output)?;
            if let Some(repeat) = &item.repeat {
                output.push_str(repeat);
            }
        }
    }
    Ok(())
}

fn render_node(
    data: &UnicodeData,
    node: &Node,
    flags: PatternFlags,
    tail: bool,
    output: &mut String,
) -> Result<(), PatternError> {
    match node {
        Node::Literal(character) => {
            if !character.is_ascii() {
                return Err(PatternError::NonAsciiIgnoreCase(*character));
            }
            match data.ignorecase_variants(character.to_ascii_lowercase()) {
                Some(variants) => render_class(
                    &CodePointSet::from_ranges(
                        variants
                            .iter()
                            .map(|&variant| (u32::from(variant), u32::from(variant)))
                            .collect(),
                    ),
                    output,
                ),
                None => output.push_str(&regex::escape(&character.to_string())),
            }
        }
        Node::Class(set) => render_class(set, output),
        Node::Start => output.push_str(if flags.multiline() { "(?m:^)" } else { r"\A" }),
        Node::End => {
            if flags.multiline() {
                output.push_str("(?m:$)");
            } else if tail {
                output.push_str(r"(?:\n?\z)");
            } else {
                return Err(PatternError::DollarBeforeMore);
            }
        }
        Node::Group(branches) => {
            output.push_str("(?:");
            render_alternation(data, branches, flags, tail, output)?;
            output.push(')');
        }
    }
    Ok(())
}

fn render_class(set: &CodePointSet, output: &mut String) {
    output.push('[');
    for (low, high) in set.scalar_ranges() {
        let _ = write!(output, r"\x{{{:X}}}", u32::from(low));
        if high != low {
            let _ = write!(output, r"-\x{{{:X}}}", u32::from(high));
        }
    }
    output.push(']');
}
