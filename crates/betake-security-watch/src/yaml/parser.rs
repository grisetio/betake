use std::collections::HashMap;
use std::mem::discriminant;

use super::scanner::{Directive, Scanner, Token};
use super::{PyText, YamlError};

const SECONDARY_HANDLE: &str = "tag:yaml.org,2002:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    StreamStart,
    StreamEnd,
    DocumentStart,
    DocumentEnd,
    Alias(String),
    Scalar {
        anchor: Option<String>,
        tag: Option<String>,
        implicit: bool,
        value: PyText,
    },
    SequenceStart {
        anchor: Option<String>,
        tag: Option<String>,
    },
    SequenceEnd,
    MappingStart {
        anchor: Option<String>,
        tag: Option<String>,
    },
    MappingEnd,
}

#[derive(Debug, Clone, Copy)]
enum State {
    StreamStart,
    ImplicitDocumentStart,
    DocumentStart,
    DocumentEnd,
    DocumentContent,
    BlockNode,
    BlockSequenceFirstEntry,
    BlockSequenceEntry,
    IndentlessSequenceEntry,
    BlockMappingFirstKey,
    BlockMappingKey,
    BlockMappingValue,
    FlowSequenceFirstEntry,
    FlowSequenceEntry,
    FlowSequenceEntryMappingKey,
    FlowSequenceEntryMappingValue,
    FlowSequenceEntryMappingEnd,
    FlowMappingFirstKey,
    FlowMappingKey,
    FlowMappingValue,
    FlowMappingEmptyValue,
}

fn default_tag_handles() -> HashMap<String, String> {
    HashMap::from([
        ("!".to_owned(), "!".to_owned()),
        ("!!".to_owned(), SECONDARY_HANDLE.to_owned()),
    ])
}

fn empty_scalar() -> Event {
    Event::Scalar {
        anchor: None,
        tag: None,
        implicit: true,
        value: PyText::default(),
    }
}

pub struct Parser {
    scanner: Scanner,
    current: Option<Event>,
    tag_handles: HashMap<String, String>,
    states: Vec<State>,
    state: Option<State>,
}

impl Parser {
    pub fn new(source: &str) -> Self {
        Self {
            scanner: Scanner::new(source),
            current: None,
            tag_handles: HashMap::new(),
            states: Vec::new(),
            state: Some(State::StreamStart),
        }
    }

    pub fn peek_event(&mut self) -> Result<Option<&Event>, YamlError> {
        if self.current.is_none()
            && let Some(state) = self.state
        {
            self.current = Some(self.run(state)?);
        }
        Ok(self.current.as_ref())
    }

    pub fn get_event(&mut self) -> Result<Option<Event>, YamlError> {
        self.peek_event()?;
        Ok(self.current.take())
    }

    fn run(&mut self, state: State) -> Result<Event, YamlError> {
        match state {
            State::StreamStart => self.parse_stream_start(),
            State::ImplicitDocumentStart => self.parse_implicit_document_start(),
            State::DocumentStart => self.parse_document_start(),
            State::DocumentEnd => self.parse_document_end(),
            State::DocumentContent => self.parse_document_content(),
            State::BlockNode => self.parse_node(true, false),
            State::BlockSequenceFirstEntry => {
                self.get_token()?;
                self.parse_block_sequence_entry()
            }
            State::BlockSequenceEntry => self.parse_block_sequence_entry(),
            State::IndentlessSequenceEntry => self.parse_indentless_sequence_entry(),
            State::BlockMappingFirstKey => {
                self.get_token()?;
                self.parse_block_mapping_key()
            }
            State::BlockMappingKey => self.parse_block_mapping_key(),
            State::BlockMappingValue => self.parse_block_mapping_value(),
            State::FlowSequenceFirstEntry => {
                self.get_token()?;
                self.parse_flow_sequence_entry(true)
            }
            State::FlowSequenceEntry => self.parse_flow_sequence_entry(false),
            State::FlowSequenceEntryMappingKey => self.parse_flow_sequence_entry_mapping_key(),
            State::FlowSequenceEntryMappingValue => self.parse_flow_sequence_entry_mapping_value(),
            State::FlowSequenceEntryMappingEnd => {
                self.state = Some(State::FlowSequenceEntry);
                self.peek_token()?;
                Ok(Event::MappingEnd)
            }
            State::FlowMappingFirstKey => {
                self.get_token()?;
                self.parse_flow_mapping_key(true)
            }
            State::FlowMappingKey => self.parse_flow_mapping_key(false),
            State::FlowMappingValue => self.parse_flow_mapping_value(),
            State::FlowMappingEmptyValue => {
                self.state = Some(State::FlowMappingKey);
                self.peek_token()?;
                Ok(empty_scalar())
            }
        }
    }

    fn peek_token(&mut self) -> Result<&Token, YamlError> {
        self.scanner.peek_token()?.ok_or(YamlError::Refused)
    }

    fn get_token(&mut self) -> Result<Token, YamlError> {
        self.scanner.get_token()?.ok_or(YamlError::Refused)
    }

    fn check(&mut self, choices: &[Token]) -> Result<bool, YamlError> {
        let Some(token) = self.scanner.peek_token()? else {
            return Ok(false);
        };
        let kind = discriminant(token);
        Ok(choices.iter().any(|choice| discriminant(choice) == kind))
    }

    fn pop_state(&mut self) -> Result<(), YamlError> {
        self.state = Some(self.states.pop().ok_or(YamlError::Refused)?);
        Ok(())
    }

    fn parse_stream_start(&mut self) -> Result<Event, YamlError> {
        self.get_token()?;
        self.state = Some(State::ImplicitDocumentStart);
        Ok(Event::StreamStart)
    }

    fn parse_implicit_document_start(&mut self) -> Result<Event, YamlError> {
        if self.check(&[
            Token::Directive(Directive::Other),
            Token::DocumentStart,
            Token::StreamEnd,
        ])? {
            return self.parse_document_start();
        }
        self.tag_handles = default_tag_handles();
        self.peek_token()?;
        self.states.push(State::DocumentEnd);
        self.state = Some(State::BlockNode);
        Ok(Event::DocumentStart)
    }

    fn parse_document_start(&mut self) -> Result<Event, YamlError> {
        while self.check(&[Token::DocumentEnd])? {
            self.get_token()?;
        }
        if self.check(&[Token::StreamEnd])? {
            self.get_token()?;
            self.state = None;
            return Ok(Event::StreamEnd);
        }
        self.peek_token()?;
        self.process_directives()?;
        if !self.check(&[Token::DocumentStart])? {
            return Err(YamlError::Refused);
        }
        self.get_token()?;
        self.states.push(State::DocumentEnd);
        self.state = Some(State::DocumentContent);
        Ok(Event::DocumentStart)
    }

    fn parse_document_end(&mut self) -> Result<Event, YamlError> {
        self.peek_token()?;
        if self.check(&[Token::DocumentEnd])? {
            self.get_token()?;
        }
        self.state = Some(State::DocumentStart);
        Ok(Event::DocumentEnd)
    }

    fn parse_document_content(&mut self) -> Result<Event, YamlError> {
        if self.check(&[
            Token::Directive(Directive::Other),
            Token::DocumentStart,
            Token::DocumentEnd,
            Token::StreamEnd,
        ])? {
            self.peek_token()?;
            self.pop_state()?;
            return Ok(empty_scalar());
        }
        self.parse_node(true, false)
    }

    fn process_directives(&mut self) -> Result<(), YamlError> {
        let mut yaml_version_seen = false;
        self.tag_handles = HashMap::new();
        while self.check(&[Token::Directive(Directive::Other)])? {
            let Token::Directive(directive) = self.get_token()? else {
                return Err(YamlError::Refused);
            };
            match directive {
                Directive::Yaml { major_is_one } => {
                    if yaml_version_seen || !major_is_one {
                        return Err(YamlError::Refused);
                    }
                    yaml_version_seen = true;
                }
                Directive::Tag { handle, prefix } => {
                    if self.tag_handles.contains_key(&handle) {
                        return Err(YamlError::Refused);
                    }
                    self.tag_handles.insert(handle, prefix);
                }
                Directive::Other => {}
            }
        }
        for (handle, prefix) in default_tag_handles() {
            self.tag_handles.entry(handle).or_insert(prefix);
        }
        Ok(())
    }

    fn parse_node(&mut self, block: bool, indentless_sequence: bool) -> Result<Event, YamlError> {
        if self.check(&[Token::Alias(String::new())])? {
            let Token::Alias(name) = self.get_token()? else {
                return Err(YamlError::Refused);
            };
            self.pop_state()?;
            return Ok(Event::Alias(name));
        }
        let mut anchor = None;
        let mut tag = None;
        let anchor_token = Token::Anchor(String::new());
        let tag_token = Token::Tag {
            handle: None,
            suffix: String::new(),
        };
        if self.check(std::slice::from_ref(&anchor_token))? {
            anchor = self.take_anchor()?;
            if self.check(std::slice::from_ref(&tag_token))? {
                tag = self.take_tag()?;
            }
        } else if self.check(std::slice::from_ref(&tag_token))? {
            tag = self.take_tag()?;
            if self.check(std::slice::from_ref(&anchor_token))? {
                anchor = self.take_anchor()?;
            }
        }
        let tag = match tag {
            Some((Some(handle), suffix)) => {
                let prefix = self.tag_handles.get(&handle).ok_or(YamlError::Refused)?;
                Some(format!("{prefix}{suffix}"))
            }
            Some((None, suffix)) => Some(suffix),
            None => None,
        };
        let non_specific = tag.as_deref().is_none_or(|tag| tag == "!");
        if indentless_sequence && self.check(&[Token::BlockEntry])? {
            self.state = Some(State::IndentlessSequenceEntry);
            return Ok(Event::SequenceStart { anchor, tag });
        }
        if self.check(&[Token::Scalar {
            value: PyText::default(),
            plain: false,
        }])? {
            let Token::Scalar { value, plain } = self.get_token()? else {
                return Err(YamlError::Refused);
            };
            let implicit = (plain && tag.is_none()) || tag.as_deref() == Some("!");
            self.pop_state()?;
            return Ok(Event::Scalar {
                anchor,
                tag,
                implicit,
                value,
            });
        }
        let (event, state) = if self.check(&[Token::FlowSequenceStart])? {
            (
                Event::SequenceStart { anchor, tag },
                State::FlowSequenceFirstEntry,
            )
        } else if self.check(&[Token::FlowMappingStart])? {
            (
                Event::MappingStart { anchor, tag },
                State::FlowMappingFirstKey,
            )
        } else if block && self.check(&[Token::BlockSequenceStart])? {
            (
                Event::SequenceStart { anchor, tag },
                State::BlockSequenceFirstEntry,
            )
        } else if block && self.check(&[Token::BlockMappingStart])? {
            (
                Event::MappingStart { anchor, tag },
                State::BlockMappingFirstKey,
            )
        } else if anchor.is_some() || tag.is_some() {
            self.pop_state()?;
            return Ok(Event::Scalar {
                anchor,
                tag,
                implicit: non_specific,
                value: PyText::default(),
            });
        } else {
            return Err(YamlError::Refused);
        };
        self.state = Some(state);
        Ok(event)
    }

    fn take_anchor(&mut self) -> Result<Option<String>, YamlError> {
        let Token::Anchor(name) = self.get_token()? else {
            return Err(YamlError::Refused);
        };
        Ok(Some(name))
    }

    fn take_tag(&mut self) -> Result<Option<(Option<String>, String)>, YamlError> {
        let Token::Tag { handle, suffix } = self.get_token()? else {
            return Err(YamlError::Refused);
        };
        Ok(Some((handle, suffix)))
    }

    fn parse_block_sequence_entry(&mut self) -> Result<Event, YamlError> {
        if self.check(&[Token::BlockEntry])? {
            self.get_token()?;
            if !self.check(&[Token::BlockEntry, Token::BlockEnd])? {
                self.states.push(State::BlockSequenceEntry);
                return self.parse_node(true, false);
            }
            self.state = Some(State::BlockSequenceEntry);
            return Ok(empty_scalar());
        }
        if !self.check(&[Token::BlockEnd])? {
            self.peek_token()?;
            return Err(YamlError::Refused);
        }
        self.get_token()?;
        self.pop_state()?;
        Ok(Event::SequenceEnd)
    }

    fn parse_indentless_sequence_entry(&mut self) -> Result<Event, YamlError> {
        if self.check(&[Token::BlockEntry])? {
            self.get_token()?;
            if !self.check(&[Token::BlockEntry, Token::Key, Token::Value, Token::BlockEnd])? {
                self.states.push(State::IndentlessSequenceEntry);
                return self.parse_node(true, false);
            }
            self.state = Some(State::IndentlessSequenceEntry);
            return Ok(empty_scalar());
        }
        self.peek_token()?;
        self.pop_state()?;
        Ok(Event::SequenceEnd)
    }

    fn parse_block_mapping_key(&mut self) -> Result<Event, YamlError> {
        if self.check(&[Token::Key])? {
            self.get_token()?;
            if !self.check(&[Token::Key, Token::Value, Token::BlockEnd])? {
                self.states.push(State::BlockMappingValue);
                return self.parse_node(true, true);
            }
            self.state = Some(State::BlockMappingValue);
            return Ok(empty_scalar());
        }
        if !self.check(&[Token::BlockEnd])? {
            self.peek_token()?;
            return Err(YamlError::Refused);
        }
        self.get_token()?;
        self.pop_state()?;
        Ok(Event::MappingEnd)
    }

    fn parse_block_mapping_value(&mut self) -> Result<Event, YamlError> {
        if self.check(&[Token::Value])? {
            self.get_token()?;
            if !self.check(&[Token::Key, Token::Value, Token::BlockEnd])? {
                self.states.push(State::BlockMappingKey);
                return self.parse_node(true, true);
            }
            self.state = Some(State::BlockMappingKey);
            return Ok(empty_scalar());
        }
        self.state = Some(State::BlockMappingKey);
        self.peek_token()?;
        Ok(empty_scalar())
    }

    fn parse_flow_sequence_entry(&mut self, first: bool) -> Result<Event, YamlError> {
        if !self.check(&[Token::FlowSequenceEnd])? {
            if !first {
                if self.check(&[Token::FlowEntry])? {
                    self.get_token()?;
                } else {
                    self.peek_token()?;
                    return Err(YamlError::Refused);
                }
            }
            if self.check(&[Token::Key])? {
                self.peek_token()?;
                self.state = Some(State::FlowSequenceEntryMappingKey);
                return Ok(Event::MappingStart {
                    anchor: None,
                    tag: None,
                });
            }
            if !self.check(&[Token::FlowSequenceEnd])? {
                self.states.push(State::FlowSequenceEntry);
                return self.parse_node(false, false);
            }
        }
        self.get_token()?;
        self.pop_state()?;
        Ok(Event::SequenceEnd)
    }

    fn parse_flow_sequence_entry_mapping_key(&mut self) -> Result<Event, YamlError> {
        self.get_token()?;
        if !self.check(&[Token::Value, Token::FlowEntry, Token::FlowSequenceEnd])? {
            self.states.push(State::FlowSequenceEntryMappingValue);
            return self.parse_node(false, false);
        }
        self.state = Some(State::FlowSequenceEntryMappingValue);
        Ok(empty_scalar())
    }

    fn parse_flow_sequence_entry_mapping_value(&mut self) -> Result<Event, YamlError> {
        if self.check(&[Token::Value])? {
            self.get_token()?;
            if !self.check(&[Token::FlowEntry, Token::FlowSequenceEnd])? {
                self.states.push(State::FlowSequenceEntryMappingEnd);
                return self.parse_node(false, false);
            }
            self.state = Some(State::FlowSequenceEntryMappingEnd);
            return Ok(empty_scalar());
        }
        self.state = Some(State::FlowSequenceEntryMappingEnd);
        self.peek_token()?;
        Ok(empty_scalar())
    }

    fn parse_flow_mapping_key(&mut self, first: bool) -> Result<Event, YamlError> {
        if !self.check(&[Token::FlowMappingEnd])? {
            if !first {
                if self.check(&[Token::FlowEntry])? {
                    self.get_token()?;
                } else {
                    self.peek_token()?;
                    return Err(YamlError::Refused);
                }
            }
            if self.check(&[Token::Key])? {
                self.get_token()?;
                if !self.check(&[Token::Value, Token::FlowEntry, Token::FlowMappingEnd])? {
                    self.states.push(State::FlowMappingValue);
                    return self.parse_node(false, false);
                }
                self.state = Some(State::FlowMappingValue);
                return Ok(empty_scalar());
            }
            if !self.check(&[Token::FlowMappingEnd])? {
                self.states.push(State::FlowMappingEmptyValue);
                return self.parse_node(false, false);
            }
        }
        self.get_token()?;
        self.pop_state()?;
        Ok(Event::MappingEnd)
    }

    fn parse_flow_mapping_value(&mut self) -> Result<Event, YamlError> {
        if self.check(&[Token::Value])? {
            self.get_token()?;
            if !self.check(&[Token::FlowEntry, Token::FlowMappingEnd])? {
                self.states.push(State::FlowMappingKey);
                return self.parse_node(false, false);
            }
            self.state = Some(State::FlowMappingKey);
            return Ok(empty_scalar());
        }
        self.state = Some(State::FlowMappingKey);
        self.peek_token()?;
        Ok(empty_scalar())
    }
}
