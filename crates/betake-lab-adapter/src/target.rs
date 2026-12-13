use betake_adapter_protocol::ElementTarget;
use serde_json::{Value, json};

pub(crate) const TOP_FRAME: u32 = 0;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Target {
    pub(crate) frame: u32,
    pub(crate) document: String,
    pub(crate) handle: String,
}

impl Target {
    pub(crate) fn new(frame: u32, document: &str, handle: &str) -> Option<Self> {
        let plain = |part: &str| !part.is_empty() && !part.contains(':');
        (plain(document) && plain(handle)).then(|| Self {
            frame,
            document: document.to_owned(),
            handle: handle.to_owned(),
        })
    }

    pub(crate) fn parse(token: &ElementTarget) -> Option<Self> {
        let mut parts = token.as_str().split(':');
        let frame = parts.next()?.parse().ok()?;
        let document = parts.next()?;
        let handle = parts.next()?;
        parts
            .next()
            .is_none()
            .then(|| Self::new(frame, document, handle))
            .flatten()
    }

    pub(crate) fn from_wire(value: &Value, frame: u32) -> Option<Self> {
        let object = value.as_object()?;
        if object.len() != 2 {
            return None;
        }
        let handle = object.get("$element")?.as_str()?;
        let document = object.get("$document")?.as_str()?;
        Self::new(frame, document, handle)
    }

    pub(crate) fn token(&self) -> Option<ElementTarget> {
        ElementTarget::new(format!("{}:{}:{}", self.frame, self.document, self.handle))
    }

    pub(crate) fn marker(&self) -> Value {
        json!({ "$element": self.handle, "$document": self.document })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_names_its_frame_document_and_handle_and_reads_back() {
        let target = Target::new(3, "0a1b", "17").unwrap();
        let token = target.token().unwrap();

        assert_eq!(token.as_str(), "3:0a1b:17");
        assert_eq!(Target::parse(&token), Some(target));
    }

    #[test]
    fn a_token_this_adapter_did_not_issue_names_no_element() {
        for foreign in [
            "17",
            "x:0a1b:17",
            "3::17",
            "3:0a1b:",
            "3:0a1b:17:9",
            "-1:a:b",
        ] {
            let token = ElementTarget::new(foreign).unwrap();

            assert_eq!(Target::parse(&token), None, "{foreign}");
        }
    }
}
