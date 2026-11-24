use std::collections::{BTreeMap, VecDeque};

use super::YamlError;
use crate::crash::Crash;

const PYTHON_INT_MAX_STR_DIGITS: usize = 4300;
const SIMPLE_KEY_MAX_LENGTH: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Directive {
    Yaml { major_is_one: bool },
    Tag { handle: String, prefix: String },
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    StreamStart,
    StreamEnd,
    Directive(Directive),
    DocumentStart,
    DocumentEnd,
    BlockSequenceStart,
    BlockMappingStart,
    BlockEnd,
    FlowSequenceStart,
    FlowMappingStart,
    FlowSequenceEnd,
    FlowMappingEnd,
    BlockEntry,
    FlowEntry,
    Key,
    Value,
    Alias(String),
    Anchor(String),
    Tag {
        handle: Option<String>,
        suffix: String,
    },
    Scalar {
        value: String,
        plain: bool,
    },
}

struct SimpleKey {
    token_number: usize,
    required: bool,
    index: usize,
    line: usize,
    column: usize,
}

const fn is_break(character: char) -> bool {
    matches!(character, '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

const fn is_break_or_end(character: char) -> bool {
    character == '\0' || is_break(character)
}

const fn is_space_or_end(character: char) -> bool {
    character == ' ' || is_break_or_end(character)
}

const fn is_blank_or_end(character: char) -> bool {
    character == '\t' || is_space_or_end(character)
}

const fn is_word(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
}

const fn escape_replacement(character: char) -> Option<char> {
    Some(match character {
        '0' => '\0',
        'a' => '\u{7}',
        'b' => '\u{8}',
        't' | '\t' => '\t',
        'n' => '\n',
        'v' => '\u{b}',
        'f' => '\u{c}',
        'r' => '\r',
        'e' => '\u{1b}',
        ' ' => ' ',
        '"' => '"',
        '\\' => '\\',
        '/' => '/',
        'N' => '\u{85}',
        '_' => '\u{a0}',
        'L' => '\u{2028}',
        'P' => '\u{2029}',
        _ => return None,
    })
}

const fn escape_length(character: char) -> Option<usize> {
    match character {
        'x' => Some(2),
        'u' => Some(4),
        'U' => Some(8),
        _ => None,
    }
}

fn python_int_is_one(digits: &str) -> Result<bool, YamlError> {
    if digits.chars().count() > PYTHON_INT_MAX_STR_DIGITS {
        return Err(Crash::ValueError.into());
    }
    Ok(digits.trim_start_matches('0') == "1")
}

pub struct Scanner {
    characters: Vec<char>,
    index: usize,
    line: usize,
    column: usize,
    done: bool,
    flow_level: isize,
    tokens: VecDeque<Token>,
    tokens_taken: usize,
    indent: isize,
    indents: Vec<isize>,
    allow_simple_key: bool,
    possible_simple_keys: BTreeMap<isize, SimpleKey>,
}

impl Scanner {
    pub fn new(source: &str) -> Self {
        Self {
            characters: source.chars().collect(),
            index: 0,
            line: 0,
            column: 0,
            done: false,
            flow_level: 0,
            tokens: VecDeque::from([Token::StreamStart]),
            tokens_taken: 0,
            indent: -1,
            indents: Vec::new(),
            allow_simple_key: true,
            possible_simple_keys: BTreeMap::new(),
        }
    }

    pub fn peek_token(&mut self) -> Result<Option<&Token>, YamlError> {
        while self.need_more_tokens()? {
            self.fetch_more_tokens()?;
        }
        Ok(self.tokens.front())
    }

    pub fn get_token(&mut self) -> Result<Option<Token>, YamlError> {
        while self.need_more_tokens()? {
            self.fetch_more_tokens()?;
        }
        let token = self.tokens.pop_front();
        if token.is_some() {
            self.tokens_taken += 1;
        }
        Ok(token)
    }

    fn peek_at(&self, offset: usize) -> char {
        self.characters
            .get(self.index + offset)
            .copied()
            .unwrap_or('\0')
    }

    fn peek(&self) -> char {
        self.peek_at(0)
    }

    fn prefix(&self, length: usize) -> String {
        (0..length)
            .map_while(|offset| self.characters.get(self.index + offset).copied())
            .collect()
    }

    fn at_document_separator(&self) -> bool {
        let prefix = self.prefix(3);
        (prefix == "---" || prefix == "...") && is_blank_or_end(self.peek_at(3))
    }

    fn forward(&mut self, length: usize) {
        for _ in 0..length {
            let character = self.peek();
            self.index += 1;
            if matches!(character, '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
                || (character == '\r' && self.peek() != '\n')
            {
                self.line += 1;
                self.column = 0;
            } else if character != '\u{feff}' {
                self.column += 1;
            }
        }
    }

    fn column(&self) -> isize {
        isize::try_from(self.column).unwrap_or(isize::MAX)
    }

    fn in_flow(&self) -> bool {
        self.flow_level != 0
    }

    fn need_more_tokens(&mut self) -> Result<bool, YamlError> {
        if self.done {
            return Ok(false);
        }
        if self.tokens.is_empty() {
            return Ok(true);
        }
        self.stale_possible_simple_keys()?;
        Ok(self.next_possible_simple_key() == Some(self.tokens_taken))
    }

    fn fetch_more_tokens(&mut self) -> Result<(), YamlError> {
        self.scan_to_next_token();
        self.stale_possible_simple_keys()?;
        self.unwind_indent(self.column());
        let character = self.peek();
        match character {
            '\0' => self.fetch_stream_end(),
            '%' if self.column == 0 => self.fetch_directive(),
            '-' if self.column == 0 && self.at_document_separator() => {
                self.fetch_document_indicator(Token::DocumentStart)
            }
            '.' if self.column == 0 && self.at_document_separator() => {
                self.fetch_document_indicator(Token::DocumentEnd)
            }
            '[' => self.fetch_flow_collection_start(Token::FlowSequenceStart),
            '{' => self.fetch_flow_collection_start(Token::FlowMappingStart),
            ']' => self.fetch_flow_collection_end(Token::FlowSequenceEnd),
            '}' => self.fetch_flow_collection_end(Token::FlowMappingEnd),
            ',' => self.fetch_flow_entry(),
            '-' if is_blank_or_end(self.peek_at(1)) => self.fetch_block_entry(),
            '?' if self.in_flow() || is_blank_or_end(self.peek_at(1)) => self.fetch_key(),
            ':' if self.in_flow() || is_blank_or_end(self.peek_at(1)) => self.fetch_value(),
            '*' => {
                self.save_possible_simple_key()?;
                self.allow_simple_key = false;
                let token = self.scan_anchor(Token::Alias)?;
                self.tokens.push_back(token);
                Ok(())
            }
            '&' => {
                self.save_possible_simple_key()?;
                self.allow_simple_key = false;
                let token = self.scan_anchor(Token::Anchor)?;
                self.tokens.push_back(token);
                Ok(())
            }
            '!' => {
                self.save_possible_simple_key()?;
                self.allow_simple_key = false;
                let token = self.scan_tag()?;
                self.tokens.push_back(token);
                Ok(())
            }
            '|' | '>' if !self.in_flow() => {
                self.allow_simple_key = true;
                self.remove_possible_simple_key()?;
                let token = self.scan_block_scalar(character == '>')?;
                self.tokens.push_back(token);
                Ok(())
            }
            '\'' | '"' => {
                self.save_possible_simple_key()?;
                self.allow_simple_key = false;
                let token = self.scan_flow_scalar(character == '"')?;
                self.tokens.push_back(token);
                Ok(())
            }
            _ if self.check_plain() => {
                self.save_possible_simple_key()?;
                self.allow_simple_key = false;
                let token = self.scan_plain();
                self.tokens.push_back(token);
                Ok(())
            }
            _ => Err(YamlError::Refused),
        }
    }

    fn next_possible_simple_key(&self) -> Option<usize> {
        self.possible_simple_keys
            .values()
            .map(|key| key.token_number)
            .min()
    }

    fn stale_possible_simple_keys(&mut self) -> Result<(), YamlError> {
        let mut stale = Vec::new();
        for (&level, key) in &self.possible_simple_keys {
            if key.line != self.line || self.index - key.index > SIMPLE_KEY_MAX_LENGTH {
                if key.required {
                    return Err(YamlError::Refused);
                }
                stale.push(level);
            }
        }
        for level in stale {
            self.possible_simple_keys.remove(&level);
        }
        Ok(())
    }

    fn save_possible_simple_key(&mut self) -> Result<(), YamlError> {
        let required = !self.in_flow() && self.indent == self.column();
        if self.allow_simple_key {
            self.remove_possible_simple_key()?;
            let key = SimpleKey {
                token_number: self.tokens_taken + self.tokens.len(),
                required,
                index: self.index,
                line: self.line,
                column: self.column,
            };
            self.possible_simple_keys.insert(self.flow_level, key);
        }
        Ok(())
    }

    fn remove_possible_simple_key(&mut self) -> Result<(), YamlError> {
        if let Some(key) = self.possible_simple_keys.remove(&self.flow_level)
            && key.required
        {
            return Err(YamlError::Refused);
        }
        Ok(())
    }

    fn unwind_indent(&mut self, column: isize) {
        if self.in_flow() {
            return;
        }
        while self.indent > column {
            self.indent = self.indents.pop().unwrap_or(-1);
            self.tokens.push_back(Token::BlockEnd);
        }
    }

    fn add_indent(&mut self, column: isize) -> bool {
        if self.indent < column {
            self.indents.push(self.indent);
            self.indent = column;
            return true;
        }
        false
    }

    fn fetch_stream_end(&mut self) -> Result<(), YamlError> {
        self.unwind_indent(-1);
        self.remove_possible_simple_key()?;
        self.allow_simple_key = false;
        self.possible_simple_keys.clear();
        self.tokens.push_back(Token::StreamEnd);
        self.done = true;
        Ok(())
    }

    fn fetch_directive(&mut self) -> Result<(), YamlError> {
        self.unwind_indent(-1);
        self.remove_possible_simple_key()?;
        self.allow_simple_key = false;
        let token = self.scan_directive()?;
        self.tokens.push_back(token);
        Ok(())
    }

    fn fetch_document_indicator(&mut self, token: Token) -> Result<(), YamlError> {
        self.unwind_indent(-1);
        self.remove_possible_simple_key()?;
        self.allow_simple_key = false;
        self.forward(3);
        self.tokens.push_back(token);
        Ok(())
    }

    fn fetch_flow_collection_start(&mut self, token: Token) -> Result<(), YamlError> {
        self.save_possible_simple_key()?;
        self.flow_level += 1;
        self.allow_simple_key = true;
        self.forward(1);
        self.tokens.push_back(token);
        Ok(())
    }

    fn fetch_flow_collection_end(&mut self, token: Token) -> Result<(), YamlError> {
        self.remove_possible_simple_key()?;
        self.flow_level -= 1;
        self.allow_simple_key = false;
        self.forward(1);
        self.tokens.push_back(token);
        Ok(())
    }

    fn fetch_flow_entry(&mut self) -> Result<(), YamlError> {
        self.allow_simple_key = true;
        self.remove_possible_simple_key()?;
        self.forward(1);
        self.tokens.push_back(Token::FlowEntry);
        Ok(())
    }

    fn fetch_block_entry(&mut self) -> Result<(), YamlError> {
        if !self.in_flow() {
            if !self.allow_simple_key {
                return Err(YamlError::Refused);
            }
            if self.add_indent(self.column()) {
                self.tokens.push_back(Token::BlockSequenceStart);
            }
        }
        self.allow_simple_key = true;
        self.remove_possible_simple_key()?;
        self.forward(1);
        self.tokens.push_back(Token::BlockEntry);
        Ok(())
    }

    fn fetch_key(&mut self) -> Result<(), YamlError> {
        if !self.in_flow() {
            if !self.allow_simple_key {
                return Err(YamlError::Refused);
            }
            if self.add_indent(self.column()) {
                self.tokens.push_back(Token::BlockMappingStart);
            }
        }
        self.allow_simple_key = !self.in_flow();
        self.remove_possible_simple_key()?;
        self.forward(1);
        self.tokens.push_back(Token::Key);
        Ok(())
    }

    fn fetch_value(&mut self) -> Result<(), YamlError> {
        if let Some(key) = self.possible_simple_keys.remove(&self.flow_level) {
            let position = key
                .token_number
                .checked_sub(self.tokens_taken)
                .ok_or(YamlError::Refused)?
                .min(self.tokens.len());
            self.tokens.insert(position, Token::Key);
            let key_column = isize::try_from(key.column).unwrap_or(isize::MAX);
            if !self.in_flow() && self.add_indent(key_column) {
                self.tokens.insert(position, Token::BlockMappingStart);
            }
            self.allow_simple_key = false;
        } else {
            if !self.in_flow() {
                if !self.allow_simple_key {
                    return Err(YamlError::Refused);
                }
                if self.add_indent(self.column()) {
                    self.tokens.push_back(Token::BlockMappingStart);
                }
            }
            self.allow_simple_key = !self.in_flow();
            self.remove_possible_simple_key()?;
        }
        self.forward(1);
        self.tokens.push_back(Token::Value);
        Ok(())
    }

    fn check_plain(&self) -> bool {
        let character = self.peek();
        !matches!(
            character,
            '\0' | ' '
                | '\t'
                | '\r'
                | '\n'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
                | '-'
                | '?'
                | ':'
                | ','
                | '['
                | ']'
                | '{'
                | '}'
                | '#'
                | '&'
                | '*'
                | '!'
                | '|'
                | '>'
                | '\''
                | '"'
                | '%'
                | '@'
                | '`'
        ) || (!is_blank_or_end(self.peek_at(1))
            && (character == '-' || (!self.in_flow() && matches!(character, '?' | ':'))))
    }

    fn scan_line_break(&mut self) -> Option<char> {
        let character = self.peek();
        if matches!(character, '\r' | '\n' | '\u{85}') {
            if character == '\r' && self.peek_at(1) == '\n' {
                self.forward(2);
            } else {
                self.forward(1);
            }
            return Some('\n');
        }
        if matches!(character, '\u{2028}' | '\u{2029}') {
            self.forward(1);
            return Some(character);
        }
        None
    }

    fn skip_spaces(&mut self) {
        while self.peek() == ' ' {
            self.forward(1);
        }
    }

    fn skip_comment(&mut self) {
        if self.peek() == '#' {
            while !is_break_or_end(self.peek()) {
                self.forward(1);
            }
        }
    }

    fn scan_to_next_token(&mut self) {
        if self.index == 0 && self.peek() == '\u{feff}' {
            self.forward(1);
        }
        loop {
            self.skip_spaces();
            self.skip_comment();
            if self.scan_line_break().is_none() {
                return;
            }
            if !self.in_flow() {
                self.allow_simple_key = true;
            }
        }
    }

    fn word_length(&self, from: usize) -> usize {
        let mut length = from;
        while is_word(self.peek_at(length)) {
            length += 1;
        }
        length
    }

    fn scan_directive(&mut self) -> Result<Token, YamlError> {
        self.forward(1);
        let length = self.word_length(0);
        if length == 0 {
            return Err(YamlError::Refused);
        }
        let name = self.prefix(length);
        self.forward(length);
        if !is_space_or_end(self.peek()) {
            return Err(YamlError::Refused);
        }
        let directive = match name.as_str() {
            "YAML" => self.scan_yaml_directive_value()?,
            "TAG" => self.scan_tag_directive_value()?,
            _ => {
                while !is_break_or_end(self.peek()) {
                    self.forward(1);
                }
                Directive::Other
            }
        };
        self.skip_spaces();
        self.skip_comment();
        if !is_break_or_end(self.peek()) {
            return Err(YamlError::Refused);
        }
        self.scan_line_break();
        Ok(Token::Directive(directive))
    }

    fn scan_yaml_directive_value(&mut self) -> Result<Directive, YamlError> {
        self.skip_spaces();
        let major_is_one = self.scan_yaml_directive_number()?;
        if self.peek() != '.' {
            return Err(YamlError::Refused);
        }
        self.forward(1);
        self.scan_yaml_directive_number()?;
        if !is_space_or_end(self.peek()) {
            return Err(YamlError::Refused);
        }
        Ok(Directive::Yaml { major_is_one })
    }

    fn scan_yaml_directive_number(&mut self) -> Result<bool, YamlError> {
        if !self.peek().is_ascii_digit() {
            return Err(YamlError::Refused);
        }
        let mut length = 0;
        while self.peek_at(length).is_ascii_digit() {
            length += 1;
        }
        let digits = self.prefix(length);
        let is_one = python_int_is_one(&digits)?;
        self.forward(length);
        Ok(is_one)
    }

    fn scan_tag_directive_value(&mut self) -> Result<Directive, YamlError> {
        self.skip_spaces();
        let handle = self.scan_tag_handle()?;
        if self.peek() != ' ' {
            return Err(YamlError::Refused);
        }
        self.skip_spaces();
        let prefix = self.scan_tag_uri()?;
        if !is_space_or_end(self.peek()) {
            return Err(YamlError::Refused);
        }
        Ok(Directive::Tag { handle, prefix })
    }

    fn scan_anchor(&mut self, token: fn(String) -> Token) -> Result<Token, YamlError> {
        self.forward(1);
        let length = self.word_length(0);
        if length == 0 {
            return Err(YamlError::Refused);
        }
        let name = self.prefix(length);
        self.forward(length);
        let next = self.peek();
        if !(is_blank_or_end(next) || matches!(next, '?' | ':' | ',' | ']' | '}' | '%' | '@' | '`'))
        {
            return Err(YamlError::Refused);
        }
        Ok(token(name))
    }

    fn scan_tag(&mut self) -> Result<Token, YamlError> {
        let mut character = self.peek_at(1);
        let (handle, suffix) = if character == '<' {
            self.forward(2);
            let suffix = self.scan_tag_uri()?;
            if self.peek() != '>' {
                return Err(YamlError::Refused);
            }
            self.forward(1);
            (None, suffix)
        } else if is_blank_or_end(character) {
            self.forward(1);
            (None, "!".to_owned())
        } else {
            let mut length = 1;
            let mut use_handle = false;
            while !is_space_or_end(character) {
                if character == '!' {
                    use_handle = true;
                    break;
                }
                length += 1;
                character = self.peek_at(length);
            }
            let handle = if use_handle {
                self.scan_tag_handle()?
            } else {
                self.forward(1);
                "!".to_owned()
            };
            (Some(handle), self.scan_tag_uri()?)
        };
        if !is_space_or_end(self.peek()) {
            return Err(YamlError::Refused);
        }
        Ok(Token::Tag { handle, suffix })
    }

    fn scan_block_scalar(&mut self, folded: bool) -> Result<Token, YamlError> {
        let mut chunks = String::new();
        self.forward(1);
        let (chomping, increment) = self.scan_block_scalar_indicators()?;
        self.skip_spaces();
        self.skip_comment();
        if !is_break_or_end(self.peek()) {
            return Err(YamlError::Refused);
        }
        self.scan_line_break();
        let min_indent = (self.indent + 1).max(1);
        let (mut breaks, indent) = match increment {
            None => {
                let (breaks, max_indent) = self.scan_block_scalar_indentation();
                (breaks, min_indent.max(max_indent))
            }
            Some(increment) => {
                let indent = min_indent + increment - 1;
                (self.scan_block_scalar_breaks(indent), indent)
            }
        };
        let mut line_break = None;
        while self.column() == indent && self.peek() != '\0' {
            chunks.push_str(&breaks);
            let leading_non_space = !matches!(self.peek(), ' ' | '\t');
            let mut length = 0;
            while !is_break_or_end(self.peek_at(length)) {
                length += 1;
            }
            chunks.push_str(&self.prefix(length));
            self.forward(length);
            line_break = self.scan_line_break();
            breaks = self.scan_block_scalar_breaks(indent);
            if self.column() == indent && self.peek() != '\0' {
                if folded
                    && line_break == Some('\n')
                    && leading_non_space
                    && !matches!(self.peek(), ' ' | '\t')
                {
                    if breaks.is_empty() {
                        chunks.push(' ');
                    }
                } else {
                    chunks.extend(line_break);
                }
            } else {
                break;
            }
        }
        if chomping != Some(false) {
            chunks.extend(line_break);
        }
        if chomping == Some(true) {
            chunks.push_str(&breaks);
        }
        Ok(Token::Scalar {
            value: chunks,
            plain: false,
        })
    }

    fn scan_block_scalar_indicators(&mut self) -> Result<(Option<bool>, Option<isize>), YamlError> {
        let indentation = |character: char| -> Result<Option<isize>, YamlError> {
            if !character.is_ascii_digit() {
                return Ok(None);
            }
            match character.to_digit(10).map(isize::try_from) {
                Some(Ok(0)) | Some(Err(_)) | None => Err(YamlError::Refused),
                Some(Ok(digit)) => Ok(Some(digit)),
            }
        };
        let mut chomping = None;
        let character = self.peek();
        let increment = if matches!(character, '+' | '-') {
            chomping = Some(character == '+');
            self.forward(1);
            let increment = indentation(self.peek())?;
            if increment.is_some() {
                self.forward(1);
            }
            increment
        } else {
            let increment = indentation(character)?;
            if increment.is_some() {
                self.forward(1);
                let character = self.peek();
                if matches!(character, '+' | '-') {
                    chomping = Some(character == '+');
                    self.forward(1);
                }
            }
            increment
        };
        if !is_space_or_end(self.peek()) {
            return Err(YamlError::Refused);
        }
        Ok((chomping, increment))
    }

    fn scan_block_scalar_indentation(&mut self) -> (String, isize) {
        let mut chunks = String::new();
        let mut max_indent = 0;
        while matches!(self.peek(), ' ') || is_break(self.peek()) {
            if self.peek() == ' ' {
                self.forward(1);
                max_indent = max_indent.max(self.column());
            } else {
                chunks.extend(self.scan_line_break());
            }
        }
        (chunks, max_indent)
    }

    fn scan_block_scalar_breaks(&mut self, indent: isize) -> String {
        let mut chunks = String::new();
        while self.column() < indent && self.peek() == ' ' {
            self.forward(1);
        }
        while is_break(self.peek()) {
            chunks.extend(self.scan_line_break());
            while self.column() < indent && self.peek() == ' ' {
                self.forward(1);
            }
        }
        chunks
    }

    fn scan_flow_scalar(&mut self, double: bool) -> Result<Token, YamlError> {
        let mut chunks = String::new();
        let quote = self.peek();
        self.forward(1);
        self.scan_flow_scalar_non_spaces(double, &mut chunks)?;
        while self.peek() != quote {
            self.scan_flow_scalar_spaces(&mut chunks)?;
            self.scan_flow_scalar_non_spaces(double, &mut chunks)?;
        }
        self.forward(1);
        Ok(Token::Scalar {
            value: chunks,
            plain: false,
        })
    }

    fn scan_flow_scalar_non_spaces(
        &mut self,
        double: bool,
        chunks: &mut String,
    ) -> Result<(), YamlError> {
        loop {
            let mut length = 0;
            while !matches!(self.peek_at(length), '\'' | '"' | '\\' | ' ' | '\t')
                && !is_break_or_end(self.peek_at(length))
            {
                length += 1;
            }
            if length > 0 {
                chunks.push_str(&self.prefix(length));
                self.forward(length);
            }
            let character = self.peek();
            if !double && character == '\'' && self.peek_at(1) == '\'' {
                chunks.push('\'');
                self.forward(2);
            } else if (double && character == '\'') || (!double && matches!(character, '"' | '\\'))
            {
                chunks.push(character);
                self.forward(1);
            } else if double && character == '\\' {
                self.forward(1);
                let escaped = self.peek();
                if let Some(replacement) = escape_replacement(escaped) {
                    chunks.push(replacement);
                    self.forward(1);
                } else if let Some(length) = escape_length(escaped) {
                    self.forward(1);
                    if !(0..length).all(|offset| self.peek_at(offset).is_ascii_hexdigit()) {
                        return Err(YamlError::Refused);
                    }
                    let code = u32::from_str_radix(&self.prefix(length), 16)
                        .map_err(|_| YamlError::Refused)?;
                    if code > 0x0010_ffff {
                        return Err(Crash::ValueError.into());
                    }
                    chunks.push(char::from_u32(code).ok_or(YamlError::Refused)?);
                    self.forward(length);
                } else if is_break(escaped) {
                    self.scan_line_break();
                    chunks.push_str(&self.scan_flow_scalar_breaks()?);
                } else {
                    return Err(YamlError::Refused);
                }
            } else {
                return Ok(());
            }
        }
    }

    fn scan_flow_scalar_spaces(&mut self, chunks: &mut String) -> Result<(), YamlError> {
        let mut length = 0;
        while matches!(self.peek_at(length), ' ' | '\t') {
            length += 1;
        }
        let whitespaces = self.prefix(length);
        self.forward(length);
        let character = self.peek();
        if character == '\0' {
            return Err(YamlError::Refused);
        }
        if is_break(character) {
            let line_break = self.scan_line_break();
            let breaks = self.scan_flow_scalar_breaks()?;
            if line_break != Some('\n') {
                chunks.extend(line_break);
            } else if breaks.is_empty() {
                chunks.push(' ');
            }
            chunks.push_str(&breaks);
        } else {
            chunks.push_str(&whitespaces);
        }
        Ok(())
    }

    fn scan_flow_scalar_breaks(&mut self) -> Result<String, YamlError> {
        let mut chunks = String::new();
        loop {
            if self.at_document_separator() {
                return Err(YamlError::Refused);
            }
            while matches!(self.peek(), ' ' | '\t') {
                self.forward(1);
            }
            if is_break(self.peek()) {
                chunks.extend(self.scan_line_break());
            } else {
                return Ok(chunks);
            }
        }
    }

    fn ends_plain(&self, offset: usize) -> bool {
        let character = self.peek_at(offset);
        let flow_indicator = |character: char| matches!(character, ',' | '[' | ']' | '{' | '}');
        is_blank_or_end(character)
            || (character == ':'
                && (is_blank_or_end(self.peek_at(offset + 1))
                    || (self.in_flow() && flow_indicator(self.peek_at(offset + 1)))))
            || (self.in_flow() && (character == '?' || flow_indicator(character)))
    }

    fn scan_plain(&mut self) -> Token {
        let mut chunks = String::new();
        let indent = self.indent + 1;
        let mut spaces = String::new();
        loop {
            if self.peek() == '#' {
                break;
            }
            let mut length = 0;
            while !self.ends_plain(length) {
                length += 1;
            }
            if length == 0 {
                break;
            }
            self.allow_simple_key = false;
            chunks.push_str(&spaces);
            chunks.push_str(&self.prefix(length));
            self.forward(length);
            spaces = self.scan_plain_spaces();
            if spaces.is_empty()
                || self.peek() == '#'
                || (!self.in_flow() && self.column() < indent)
            {
                break;
            }
        }
        Token::Scalar {
            value: chunks,
            plain: true,
        }
    }

    fn scan_plain_spaces(&mut self) -> String {
        let mut chunks = String::new();
        let mut length = 0;
        while self.peek_at(length) == ' ' {
            length += 1;
        }
        let whitespaces = self.prefix(length);
        self.forward(length);
        if is_break(self.peek()) {
            let line_break = self.scan_line_break();
            self.allow_simple_key = true;
            if self.at_document_separator() {
                return String::new();
            }
            let mut breaks = String::new();
            while self.peek() == ' ' || is_break(self.peek()) {
                if self.peek() == ' ' {
                    self.forward(1);
                } else {
                    breaks.extend(self.scan_line_break());
                    if self.at_document_separator() {
                        return String::new();
                    }
                }
            }
            if line_break != Some('\n') {
                chunks.extend(line_break);
            } else if breaks.is_empty() {
                chunks.push(' ');
            }
            chunks.push_str(&breaks);
        } else {
            chunks.push_str(&whitespaces);
        }
        chunks
    }

    fn scan_tag_handle(&mut self) -> Result<String, YamlError> {
        if self.peek() != '!' {
            return Err(YamlError::Refused);
        }
        let mut length = 1;
        if self.peek_at(1) != ' ' {
            length = self.word_length(1);
            if self.peek_at(length) != '!' {
                return Err(YamlError::Refused);
            }
            length += 1;
        }
        let handle = self.prefix(length);
        self.forward(length);
        Ok(handle)
    }

    fn scan_tag_uri(&mut self) -> Result<String, YamlError> {
        let uri_character = |character: char| {
            character.is_ascii_alphanumeric() || "-;/?:@&=+$,_.!~*'()[]%".contains(character)
        };
        let mut chunks = String::new();
        let mut consumed = false;
        let mut length = 0;
        while uri_character(self.peek_at(length)) {
            if self.peek_at(length) == '%' {
                chunks.push_str(&self.prefix(length));
                self.forward(length);
                length = 0;
                chunks.push_str(&self.scan_uri_escapes()?);
                consumed = true;
            } else {
                length += 1;
            }
        }
        if length > 0 {
            chunks.push_str(&self.prefix(length));
            self.forward(length);
            consumed = true;
        }
        if !consumed {
            return Err(YamlError::Refused);
        }
        Ok(chunks)
    }

    fn scan_uri_escapes(&mut self) -> Result<String, YamlError> {
        let mut codes = Vec::new();
        while self.peek() == '%' {
            self.forward(1);
            if !(0..2).all(|offset| self.peek_at(offset).is_ascii_hexdigit()) {
                return Err(YamlError::Refused);
            }
            let code = u8::from_str_radix(&self.prefix(2), 16).map_err(|_| YamlError::Refused)?;
            codes.push(code);
            self.forward(2);
        }
        String::from_utf8(codes).map_err(|_| YamlError::Refused)
    }
}
