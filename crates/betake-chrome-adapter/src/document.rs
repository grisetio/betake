use betake_adapter_protocol::Bytes;
use betake_adapter_protocol::types::{MediaBody, ShownDocument, ShownDocumentState, ShownFile};
use betake_cdp::protocol::network::{LoaderId, RequestId, Response};

pub(crate) const PAGE_TYPES: [&str; 2] = ["application/xhtml+xml", "text/html"];
pub(crate) const BODY_LIMIT: usize = 25 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MainResponse {
    pub(crate) request: RequestId,
    pub(crate) loader: LoaderId,
    pub(crate) media_type: String,
    pub(crate) length: Option<i64>,
    pub(crate) finished: bool,
}

impl MainResponse {
    pub(crate) fn new(request: RequestId, loader: LoaderId, response: &Response) -> Self {
        let length = response
            .header("content-encoding")
            .is_none_or(|encoding| encoding.trim().eq_ignore_ascii_case("identity"))
            .then(|| {
                response
                    .header("content-length")?
                    .trim()
                    .parse::<i64>()
                    .ok()
            })
            .flatten()
            .filter(|length| *length >= 0);
        Self {
            request,
            loader,
            media_type: response.mime_type.to_ascii_lowercase(),
            length,
            finished: false,
        }
    }

    pub(crate) fn page(&self) -> bool {
        PAGE_TYPES.contains(&self.media_type.as_str())
    }

    fn too_large(&self) -> bool {
        self.length
            .is_some_and(|length| usize::try_from(length).map_or(true, |len| len > BODY_LIMIT))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Shown {
    Answered(ShownDocumentState),
    Read(RequestId),
}

pub(crate) fn answered(url: String, state: ShownDocumentState) -> ShownDocument {
    ShownDocument {
        url,
        state,
        body: None,
        file_name: String::new(),
    }
}

pub(crate) fn shown(response: Option<&MainResponse>) -> Shown {
    match response {
        None => Shown::Answered(ShownDocumentState::WebPage),
        Some(response) if response.page() => Shown::Answered(ShownDocumentState::WebPage),
        Some(response) if response.too_large() => Shown::Answered(ShownDocumentState::TooLarge),
        Some(response) if !response.finished => Shown::Answered(ShownDocumentState::Loading),
        Some(response) => Shown::Read(response.request.clone()),
    }
}

pub(crate) fn read(url: String, media_type: &str, body: Option<Vec<u8>>) -> ShownDocument {
    match body {
        None => answered(url, ShownDocumentState::Unkept),
        Some(body) if body.len() > BODY_LIMIT => answered(url, ShownDocumentState::TooLarge),
        Some(body) => ShownDocument {
            url,
            state: ShownDocumentState::Kept,
            body: Some(MediaBody {
                content: Bytes::from(body),
                declared_type: Some(media_type.to_owned()),
            }),
            file_name: String::new(),
        },
    }
}

pub(crate) fn file(url: String, response: Option<&MainResponse>) -> Option<ShownFile> {
    let response = response.filter(|response| !response.page())?;
    Some(ShownFile {
        url,
        media_type: response.media_type.clone(),
        file_name: String::new(),
        size: response.length,
    })
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::ShownDocumentState;
    use betake_cdp::protocol::network::Response;
    use serde_json::json;

    use super::{BODY_LIMIT, MainResponse, PAGE_TYPES, Shown, file, read, shown};

    fn response(mime_type: &str, headers: serde_json::Value) -> MainResponse {
        let response: Response = serde_json::from_value(json!({
            "url": "http://lab/data.json",
            "status": 200,
            "mimeType": mime_type,
            "headers": headers,
        }))
        .unwrap();
        MainResponse::new(
            serde_json::from_value(json!("R1")).unwrap(),
            serde_json::from_value(json!("L1")).unwrap(),
            &response,
        )
    }

    #[test]
    fn the_page_types_and_body_limit_are_the_ones_betake_core_keeps_for_shown_documents() {
        assert_eq!(
            betake_core::shown_documents::DOCUMENT_PAGE_TYPES,
            PAGE_TYPES
        );
        assert_eq!(betake_core::downloads::DOWNLOAD_MAX_BYTES, BODY_LIMIT);
    }

    #[test]
    fn a_web_page_is_shown_as_a_page_and_names_no_file() {
        let page = response("text/html", json!({"Content-Length": "10"}));
        assert_eq!(
            Shown::Answered(ShownDocumentState::WebPage),
            shown(Some(&page))
        );
        assert_eq!(Shown::Answered(ShownDocumentState::WebPage), shown(None));
        assert_eq!(None, file("http://lab/".to_owned(), Some(&page)));
        assert_eq!(None, file("http://lab/".to_owned(), None));
    }

    #[test]
    fn a_file_is_read_once_loaded_and_refused_past_the_limit() {
        let mut data = response("application/json", json!({"Content-Length": "2"}));
        assert_eq!(
            Shown::Answered(ShownDocumentState::Loading),
            shown(Some(&data))
        );
        data.finished = true;
        assert_eq!(Shown::Read(data.request.clone()), shown(Some(&data)));
        let kept = read(
            "http://lab/data.json".to_owned(),
            "application/json",
            Some(b"{}".to_vec()),
        );
        assert_eq!(ShownDocumentState::Kept, kept.state);
        assert_eq!(
            Some(Some("application/json".to_owned())),
            kept.body.map(|body| body.declared_type)
        );
        let huge = response(
            "application/json",
            json!({"content-length": (BODY_LIMIT + 1).to_string()}),
        );
        assert_eq!(
            Shown::Answered(ShownDocumentState::TooLarge),
            shown(Some(&huge))
        );
        assert_eq!(
            ShownDocumentState::Unkept,
            read("http://lab/data.json".to_owned(), "application/json", None).state
        );
    }

    #[test]
    fn a_files_size_is_its_length_only_when_it_was_sent_unencoded() {
        let plain = response("application/pdf", json!({"Content-Length": "42"}));
        let squeezed = response(
            "application/pdf",
            json!({"Content-Length": "42", "Content-Encoding": "gzip"}),
        );
        assert_eq!(
            Some(Some(42)),
            file("http://lab/a.pdf".to_owned(), Some(&plain)).map(|shown| shown.size)
        );
        assert_eq!(
            Some(None),
            file("http://lab/a.pdf".to_owned(), Some(&squeezed)).map(|shown| shown.size)
        );
    }
}
