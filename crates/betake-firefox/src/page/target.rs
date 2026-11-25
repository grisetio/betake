use betake_adapter_protocol::ElementTarget;
use betake_observation::{Escape, json_quoted};

use super::reply::{int, list, text};
use crate::wire::ids::{ElementMarker, FrameId};
use crate::wire::json::{Json, Object};

pub const TOP_FRAME: i64 = 0;

#[derive(Debug, Clone)]
pub struct Target {
    frame: i64,
    document: String,
    handle: String,
    token: ElementTarget,
}

impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        self.frame == other.frame && self.document == other.document && self.handle == other.handle
    }
}

impl Eq for Target {}

impl Target {
    pub fn new(frame: i64, document: impl Into<String>, handle: impl Into<String>) -> Option<Self> {
        let (document, handle) = (document.into(), handle.into());
        let token = ElementTarget::new(format!(
            "[{frame}, {}, {}]",
            json_quoted(&document, Escape::NonAscii),
            json_quoted(&handle, Escape::NonAscii)
        ))?;
        Some(Self {
            frame,
            document,
            handle,
            token,
        })
    }

    pub fn parse(token: &ElementTarget) -> Option<Self> {
        let parsed = Json::parse(token.as_str()).ok()?;
        let [frame, document, handle] = list(&parsed)? else {
            return None;
        };
        Self::new(int(frame)?, text(document)?, text(handle)?)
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

    pub fn token(&self) -> &ElementTarget {
        &self.token
    }

    pub fn marker(&self) -> ElementMarker {
        ElementMarker {
            element: self.handle.clone(),
            document: self.document.clone(),
        }
    }

    pub fn in_top_frame(&self) -> bool {
        self.frame == TOP_FRAME
    }

    pub(crate) fn wire(&self) -> Json {
        Json::from(&self.marker())
    }

    pub(crate) fn pair(&self) -> Json {
        Json::from(vec![self.document.as_str(), self.handle.as_str()])
    }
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
    Target::new(frame, object.text("$document")?, object.text("$element")?)
}

pub(crate) fn scoped(token: &ElementTarget) -> Option<Target> {
    Target::parse(token)
}
