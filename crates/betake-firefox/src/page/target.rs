use std::sync::Arc;

use betake_adapter_protocol::ElementTarget;
use betake_adapter_protocol::types::ErrorCode;
use betake_observation::{Escape, json_quoted};

use super::HARD_OUTPUT_BYTES;
use super::fault::{Fault, Step, refused};
use super::reply::{int, list, text};
use crate::wire::ids::{ElementMarker, FrameId};
use crate::wire::json::{Json, Object};

pub const TOP_FRAME: i64 = 0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    frame: i64,
    document: Arc<str>,
    handle: String,
}

impl Target {
    pub fn new(frame: i64, document: impl Into<Arc<str>>, handle: impl Into<String>) -> Self {
        Self {
            frame,
            document: document.into(),
            handle: handle.into(),
        }
    }

    pub fn parse(token: &ElementTarget) -> Option<Self> {
        let parsed = Json::parse(token.as_str()).ok()?;
        let [frame, document, handle] = list(&parsed)? else {
            return None;
        };
        Some(Self::new(int(frame)?, text(document)?, text(handle)?))
    }

    pub fn frame(&self) -> i64 {
        self.frame
    }

    pub fn document(&self) -> &str {
        &self.document
    }

    pub fn handle(&self) -> &str {
        &self.handle
    }

    pub fn token(&self) -> Option<ElementTarget> {
        ElementTarget::new(format!(
            "[{}, {}, {}]",
            self.frame,
            json_quoted(&self.document, Escape::NonAscii),
            json_quoted(&self.handle, Escape::NonAscii)
        ))
    }

    pub fn token_len(&self) -> usize {
        "[, , ]".len()
            + self.frame.to_string().len()
            + quoted_len(&self.document)
            + quoted_len(&self.handle)
    }

    pub fn marker(&self) -> ElementMarker {
        ElementMarker {
            element: self.handle.clone(),
            document: self.document.as_ref().to_owned(),
        }
    }

    pub fn in_top_frame(&self) -> bool {
        self.frame == TOP_FRAME
    }

    pub(crate) fn wire(&self) -> Json {
        Json::from(&self.marker())
    }

    pub(crate) fn pair(&self) -> Json {
        Json::from(vec![self.document.as_ref(), self.handle.as_str()])
    }
}

fn quoted_len(text: &str) -> usize {
    "\"\"".len()
        + text
            .chars()
            .map(|character| match character {
                '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
                ' '..='~' => 1,
                _ => "\\u0000".len() * character.len_utf16(),
            })
            .sum::<usize>()
}

pub(crate) fn frame_id(frame: i64) -> Option<FrameId> {
    u64::try_from(frame).ok().map(FrameId::new)
}

pub(crate) fn markers<'a>(targets: impl IntoIterator<Item = &'a Target>) -> Json {
    Json::Array(targets.into_iter().map(Target::wire).collect())
}

pub(crate) fn optional_marker(target: Option<&Target>) -> Json {
    target.map_or(Json::Null, Target::wire)
}

pub(crate) fn top_or_null<'a>(targets: impl IntoIterator<Item = &'a Target>) -> Json {
    Json::Array(
        targets
            .into_iter()
            .map(|target| {
                if target.in_top_frame() {
                    target.wire()
                } else {
                    Json::Null
                }
            })
            .collect(),
    )
}

pub(crate) fn element(object: &Object, frame: i64) -> Option<Target> {
    if object.len() != 2 {
        return None;
    }
    Some(Target::new(
        frame,
        object.text("$document")?,
        object.text("$element")?,
    ))
}

pub(crate) fn scoped(token: &ElementTarget) -> Option<Target> {
    Target::parse(token)
}

pub const TARGETS_TOO_LARGE_DETAIL: &str =
    "the browser returned element targets beyond the output limit";

pub(crate) struct Tokens {
    left: usize,
}

impl Tokens {
    pub(crate) fn within(limit: usize) -> Self {
        Self { left: limit }
    }

    pub(crate) fn output() -> Self {
        Self::within(HARD_OUTPUT_BYTES)
    }

    pub(crate) fn token(&mut self, target: &Target) -> Step<ElementTarget> {
        self.left = self
            .left
            .checked_sub(target.token_len())
            .ok_or_else(|| refused(ErrorCode::OutputTooLarge, TARGETS_TOO_LARGE_DETAIL))?;
        target.token().ok_or(Fault::Malformed)
    }
}

#[cfg(test)]
mod tests {
    use super::Target;

    #[test]
    fn a_token_is_as_long_as_its_length_says_before_it_is_written() {
        for (frame, document, handle) in [
            (0, "doc", "1"),
            (-12, "quote\"back\\slash", "\n\r\t\u{8}\u{c}\u{1}"),
            (4_000_000_000, "caf\u{e9} \u{1f600}", "~ \u{7f}"),
        ] {
            let target = Target::new(frame, document, handle);
            assert_eq!(
                target.token().unwrap().as_str().len(),
                target.token_len(),
                "{target:?}"
            );
        }
    }
}
