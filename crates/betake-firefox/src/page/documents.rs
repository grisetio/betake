use betake_adapter_protocol::Bytes;
use betake_adapter_protocol::types::{
    AdapterError, MediaBody, ShownDocument, ShownDocumentState, ShownFile,
};
use betake_core::python::base64::{Alphabet, b64decode_strict};
use betake_core::shown_documents::is_page_type;

use super::fault::Fault;
use super::reply::{field, int, is_true, object, text};
use super::{DOWNLOAD_MAX_BYTES, Host, MEDIA_WAIT_MS, Page};
use crate::wire::command::Command;
use crate::wire::json::{Json, Object};

const MOST_PADDING: usize = 2;

fn could_fit(encoded: &str, limit: usize) -> bool {
    encoded.len() / 4 * 3 <= limit.saturating_add(MOST_PADDING)
}

pub(crate) fn decoded_body(value: &Json, limit: usize) -> Option<Vec<u8>> {
    let encoded = text(value)?;
    if !could_fit(encoded, limit) {
        return None;
    }
    b64decode_strict(encoded, Alphabet::UrlSafe).filter(|content| content.len() <= limit)
}

pub(crate) fn media_reply_body(reply: &Json) -> Option<MediaBody> {
    let fields = object(reply)?;
    let content = decoded_body(field(fields, "body"), DOWNLOAD_MAX_BYTES)?;
    Some(MediaBody {
        content: Bytes::from(content),
        declared_type: text(field(fields, "type")).map(str::to_owned),
    })
}

fn state(url: String, state: ShownDocumentState) -> ShownDocument {
    ShownDocument {
        url,
        state,
        body: None,
        file_name: String::new(),
    }
}

pub(crate) fn shown_document_reply(reply: &Json) -> ShownDocument {
    let empty = Object::new();
    let fields = object(reply).unwrap_or(&empty);
    let url = text(field(fields, "url")).unwrap_or_default().to_owned();
    let Some(kept) = object(field(fields, "held")) else {
        return state(
            url,
            if is_page_type(text(field(fields, "type"))) {
                ShownDocumentState::WebPage
            } else {
                ShownDocumentState::Unkept
            },
        );
    };
    for (flag, shown) in [
        ("page", ShownDocumentState::WebPage),
        ("loading", ShownDocumentState::Loading),
        ("tooLarge", ShownDocumentState::TooLarge),
    ] {
        if is_true(field(kept, flag)) {
            return state(url, shown);
        }
    }
    let Some(body) = media_reply_body(field(fields, "held")) else {
        return state(url, ShownDocumentState::Unkept);
    };
    ShownDocument {
        url,
        state: ShownDocumentState::Kept,
        body: Some(body),
        file_name: text(field(kept, "name")).unwrap_or_default().to_owned(),
    }
}

pub(crate) fn shown_file_reply(reply: &Json) -> Option<ShownFile> {
    let empty = Object::new();
    let fields = object(reply).unwrap_or(&empty);
    let url = text(field(fields, "url"))?;
    let shown = text(field(fields, "type")).filter(|shown| !shown.is_empty())?;
    if is_page_type(Some(shown)) {
        return None;
    }
    Some(ShownFile {
        url: url.to_owned(),
        media_type: shown.to_owned(),
        file_name: text(field(fields, "name")).unwrap_or_default().to_owned(),
        size: int(field(fields, "size")).filter(|size| *size >= 0),
    })
}

impl<H: Host> Page<'_, H> {
    pub async fn shown_document(&mut self) -> Result<ShownDocument, AdapterError> {
        let reply = self
            .call(Command::DocumentShown {
                tab: self.tab.clone(),
                wait_ms: self.host.engine_timeout_ms() / 2,
            })
            .await
            .map_err(Fault::into_error)?;
        Ok(shown_document_reply(&reply))
    }

    pub async fn shown_file(&mut self) -> Result<Option<ShownFile>, AdapterError> {
        let reply = self
            .call(Command::DocumentDescribed {
                tab: self.tab.clone(),
            })
            .await
            .map_err(Fault::into_error)?;
        Ok(shown_file_reply(&reply))
    }

    pub async fn received_media(&mut self, url: &str) -> Result<Option<MediaBody>, AdapterError> {
        let reply = self
            .call(Command::MediaReceived {
                tab: self.tab.clone(),
                url: url.to_owned(),
                wait_ms: MEDIA_WAIT_MS,
            })
            .await
            .map_err(Fault::into_error)?;
        Ok(media_reply_body(&reply))
    }
}

#[cfg(test)]
mod tests {
    use super::{DOWNLOAD_MAX_BYTES, could_fit, decoded_body};
    use crate::wire::json::Json;

    fn encoded(bytes: usize) -> String {
        let quads = bytes.div_ceil(3);
        let pads = quads * 3 - bytes;
        format!(
            "{}{}",
            "QUFB".repeat(quads - 1),
            ["QUFB", "QUE=", "QQ=="][pads]
        )
    }

    #[test]
    fn a_body_of_exactly_the_limit_decodes() {
        for limit in [3, 4, 5] {
            let body = decoded_body(&Json::from(encoded(limit)), limit);
            assert_eq!(Some(vec![b'A'; limit]), body, "{limit}");
        }
    }

    #[test]
    fn a_body_one_byte_over_the_limit_is_refused() {
        for limit in [3, 4, 5] {
            assert_eq!(None, decoded_body(&Json::from(encoded(limit + 1)), limit));
        }
    }

    #[test]
    fn an_encoding_too_long_for_the_limit_is_refused_before_decoding() {
        assert!(could_fit(&encoded(DOWNLOAD_MAX_BYTES), DOWNLOAD_MAX_BYTES));
        assert!(!could_fit(
            &encoded(DOWNLOAD_MAX_BYTES + 3),
            DOWNLOAD_MAX_BYTES
        ));
        let oversized = "A".repeat(DOWNLOAD_MAX_BYTES * 2);
        assert!(!could_fit(&oversized, DOWNLOAD_MAX_BYTES));
        assert_eq!(
            None,
            decoded_body(&Json::from(oversized), DOWNLOAD_MAX_BYTES)
        );
    }
}
