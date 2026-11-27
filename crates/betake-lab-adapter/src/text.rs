use betake_adapter_protocol::types::{RenderedPart, RenderedText};

pub(crate) fn is_python_space(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

pub(crate) fn squeezed(text: &str) -> String {
    text.split(is_python_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn normalized(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\0', "")
}

struct Rendering {
    pieces: String,
    at_line_start: bool,
    frames: u64,
}

impl Rendering {
    fn text(&mut self, text: &str) {
        self.pieces.push_str(text);
        let normalized = normalized(text);
        if !normalized.is_empty() {
            self.at_line_start = normalized.ends_with('\n');
        }
    }

    fn marker(&mut self, marker: &str) {
        if !self.at_line_start {
            self.text("\n");
        }
        self.text(marker);
        self.text("\n");
    }

    fn number(&mut self) -> u64 {
        self.frames += 1;
        self.frames
    }

    fn visit(&mut self, rendered: &RenderedText) {
        for part in &rendered.parts {
            match part {
                RenderedPart::Text(chunk) => self.text(&chunk.text),
                RenderedPart::Control(_) => {}
                RenderedPart::Frame(child) => {
                    let number = self.number();
                    match &child.document {
                        None => self.marker(&format!("[frame {number} unavailable]")),
                        Some(document) => {
                            self.marker(&format!("[frame {number}]"));
                            self.visit(document);
                            self.marker(&format!("[/frame {number}]"));
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn page_text(rendered: &RenderedText) -> String {
    let mut rendering = Rendering {
        pieces: String::new(),
        at_line_start: true,
        frames: 0,
    };
    rendering.visit(rendered);
    normalized(&rendering.pieces)
}

#[derive(Debug)]
enum Piece {
    Any,
    One,
    Literal(char),
    Set {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

fn set(pattern: &[char], opening: usize) -> Option<(Piece, usize)> {
    let mut end = opening + 1;
    if pattern.get(end) == Some(&'!') {
        end += 1;
    }
    if pattern.get(end) == Some(&']') {
        end += 1;
    }
    while pattern.get(end).is_some_and(|character| *character != ']') {
        end += 1;
    }
    pattern.get(end)?;
    let mut body = pattern.get(opening + 1..end)?;
    let negated = body.first() == Some(&'!');
    if negated {
        body = body.get(1..)?;
    }
    let mut ranges = Vec::new();
    let mut index = 0;
    while let Some(low) = body.get(index).copied() {
        match (body.get(index + 1), body.get(index + 2)) {
            (Some('-'), Some(high)) => {
                ranges.push((low, *high));
                index += 3;
            }
            _ => {
                ranges.push((low, low));
                index += 1;
            }
        }
    }
    Some((Piece::Set { negated, ranges }, end + 1))
}

fn pieces(glob: &str) -> Vec<Piece> {
    let pattern: Vec<char> = glob.chars().collect();
    let mut pieces = Vec::new();
    let mut index = 0;
    while let Some(character) = pattern.get(index).copied() {
        index += 1;
        match character {
            '*' => {
                if !matches!(pieces.last(), Some(Piece::Any)) {
                    pieces.push(Piece::Any);
                }
            }
            '?' => pieces.push(Piece::One),
            '[' => match set(&pattern, index - 1) {
                Some((piece, next)) => {
                    pieces.push(piece);
                    index = next;
                }
                None => pieces.push(Piece::Literal('[')),
            },
            literal => pieces.push(Piece::Literal(literal)),
        }
    }
    pieces
}

fn admits(piece: &Piece, character: char) -> bool {
    match piece {
        Piece::Any | Piece::One => true,
        Piece::Literal(literal) => *literal == character,
        Piece::Set { negated, ranges } => {
            ranges
                .iter()
                .any(|(low, high)| (*low..=*high).contains(&character))
                != *negated
        }
    }
}

pub(crate) fn glob_matches(glob: &str, text: &str) -> bool {
    let pieces = pieces(glob);
    let text: Vec<char> = text.chars().collect();
    let (mut piece, mut at) = (0, 0);
    let mut resume: Option<(usize, usize)> = None;
    while at < text.len() {
        match (pieces.get(piece), text.get(at)) {
            (Some(Piece::Any), _) => {
                resume = Some((piece, at));
                piece += 1;
            }
            (Some(other), Some(character)) if admits(other, *character) => {
                piece += 1;
                at += 1;
            }
            _ => match resume {
                Some((star, from)) => {
                    resume = Some((star, from + 1));
                    piece = star + 1;
                    at = from + 1;
                }
                None => return false,
            },
        }
    }
    pieces
        .get(piece..)
        .is_some_and(|rest| rest.iter().all(|piece| matches!(piece, Piece::Any)))
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::{ChildFrame, TextChunk};
    use serde_json::Value;

    use super::*;
    use crate::values::tests::python;

    fn rendered(parts: &Value) -> RenderedText {
        RenderedText {
            parts: parts
                .as_array()
                .unwrap()
                .iter()
                .map(|part| match part {
                    Value::String(text) => RenderedPart::Text(TextChunk { text: text.clone() }),
                    Value::Null => RenderedPart::Frame(ChildFrame { document: None }),
                    framed @ (Value::Bool(_)
                    | Value::Number(_)
                    | Value::Array(_)
                    | Value::Object(_)) => RenderedPart::Frame(ChildFrame {
                        document: Some(rendered(&framed["frame"])),
                    }),
                })
                .collect(),
        }
    }

    #[test]
    fn a_url_glob_matches_what_python_s_fnmatchcase_matches() {
        for case in python()["url_globs"].as_array().unwrap() {
            let glob = case["glob"].as_str().unwrap();
            let url = case["url"].as_str().unwrap();

            assert_eq!(
                Value::Bool(glob_matches(glob, url)),
                case["matches"],
                "{glob:?} against {url:?}"
            );
        }
    }

    #[test]
    fn page_text_reads_as_python_renders_it() {
        for case in python()["rendered_texts"].as_array().unwrap() {
            assert_eq!(
                Value::String(page_text(&rendered(&case["parts"]))),
                case["text"],
                "{}",
                case["parts"]
            );
        }
    }
}
