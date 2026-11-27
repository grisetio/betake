use betake_adapter_protocol::Bytes;
use betake_adapter_protocol::types::{MediaBody, ShownDocument, ShownDocumentState, ShownFile};
use betake_webkit::protocol::network::{RequestId, Response};
use serde_json::Value;

pub(crate) const PAGE_TYPES: [&str; 2] = ["application/xhtml+xml", "text/html"];
pub(crate) const BODY_LIMIT: usize = 25 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Body {
    Loading,
    Finished,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MainResponse {
    pub(crate) request: RequestId,
    pub(crate) media_type: String,
    pub(crate) file_name: String,
    pub(crate) length: Option<i64>,
    pub(crate) body: Body,
}

fn header_value<'a>(headers: &'a Value, wanted: &str) -> Option<&'a str> {
    let map = headers.as_object()?;
    map.iter().find_map(|(name, value)| {
        name.eq_ignore_ascii_case(wanted)
            .then(|| value.as_str())
            .flatten()
    })
}

impl MainResponse {
    pub(crate) fn new(request: RequestId, response: &Response) -> Self {
        let length = header_value(&response.headers, "content-encoding")
            .is_none_or(|encoding| encoding.trim().eq_ignore_ascii_case("identity"))
            .then(|| {
                header_value(&response.headers, "content-length")?
                    .trim()
                    .parse::<i64>()
                    .ok()
            })
            .flatten()
            .filter(|length| *length >= 0);
        Self {
            request,
            media_type: media_type(&response.mime_type),
            file_name: header_value(&response.headers, "content-disposition")
                .and_then(disposition_name)
                .unwrap_or_default(),
            length,
            body: Body::Loading,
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

fn media_type(declared: &str) -> String {
    declared
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn parameters(header: &str) -> Vec<(String, String)> {
    let mut parameters = Vec::new();
    let mut rest = header.split_once(';').map_or("", |(_, rest)| rest);
    while !rest.is_empty() {
        let (name, after) = rest.split_at(rest.find([';', '=']).unwrap_or(rest.len()));
        let Some(after) = after.strip_prefix('=') else {
            rest = after.strip_prefix(';').unwrap_or_default();
            continue;
        };
        let after = after.trim_start();
        let (value, next) = if let Some(quoted) = after.strip_prefix('"') {
            let mut value = String::new();
            let mut chars = quoted.char_indices();
            let mut end = quoted.len();
            while let Some((index, character)) = chars.next() {
                match character {
                    '\\' => value.extend(chars.next().map(|(_, escaped)| escaped)),
                    '"' => {
                        end = index + 1;
                        break;
                    }
                    character => value.push(character),
                }
            }
            let next = quoted
                .get(end..)
                .unwrap_or_default()
                .split_once(';')
                .map_or("", |(_, next)| next);
            (value, next)
        } else {
            let (value, next) = after.split_once(';').unwrap_or((after, ""));
            (value.trim().to_owned(), next)
        };
        parameters.push((name.trim().to_ascii_lowercase(), value));
        rest = next;
    }
    parameters
}

fn percent_decoded(encoded: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut rest = encoded.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        if byte == b'%' {
            let hex = after.get(..2)?;
            bytes.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            rest = after.get(2..)?;
        } else {
            bytes.push(byte);
            rest = after;
        }
    }
    Some(bytes)
}

fn extended_value(value: &str) -> Option<String> {
    let mut parts = value.splitn(3, '\'');
    let charset = parts.next()?.trim();
    let _language = parts.next()?;
    let bytes = percent_decoded(parts.next()?)?;
    if charset.eq_ignore_ascii_case("utf-8") {
        String::from_utf8(bytes).ok()
    } else if charset.eq_ignore_ascii_case("iso-8859-1") {
        Some(bytes.into_iter().map(char::from).collect())
    } else {
        None
    }
}

pub(crate) fn disposition_name(header: &str) -> Option<String> {
    let parameters = parameters(header);
    parameters
        .iter()
        .find(|(name, _)| name == "filename*")
        .and_then(|(_, value)| extended_value(value))
        .or_else(|| {
            parameters
                .into_iter()
                .find(|(name, _)| name == "filename")
                .map(|(_, value)| value)
        })
        .filter(|name| !name.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Shown<'a> {
    Answered(ShownDocumentState),
    Read(&'a MainResponse),
}

pub(crate) fn answered(url: String, state: ShownDocumentState) -> ShownDocument {
    ShownDocument {
        url,
        state,
        body: None,
        file_name: String::new(),
    }
}

pub(crate) fn shown(response: Option<&MainResponse>) -> Shown<'_> {
    match response {
        None => Shown::Answered(ShownDocumentState::WebPage),
        Some(response) if response.page() => Shown::Answered(ShownDocumentState::WebPage),
        Some(response) if response.too_large() => Shown::Answered(ShownDocumentState::TooLarge),
        Some(response) => match response.body {
            Body::Loading => Shown::Answered(ShownDocumentState::Loading),
            Body::Failed => Shown::Answered(ShownDocumentState::Unkept),
            Body::Finished => Shown::Read(response),
        },
    }
}

pub(crate) fn read(url: String, response: &MainResponse, body: Option<Vec<u8>>) -> ShownDocument {
    match body {
        None => answered(url, ShownDocumentState::Unkept),
        Some(body) if body.len() > BODY_LIMIT => answered(url, ShownDocumentState::TooLarge),
        Some(body) => ShownDocument {
            url,
            state: ShownDocumentState::Kept,
            body: Some(MediaBody {
                content: Bytes::from(body),
                declared_type: Some(response.media_type.clone()),
            }),
            file_name: response.file_name.clone(),
        },
    }
}

pub(crate) fn file(url: String, response: Option<&MainResponse>) -> Option<ShownFile> {
    let response =
        response.filter(|response| !response.page() && !response.media_type.is_empty())?;
    Some(ShownFile {
        url,
        media_type: response.media_type.clone(),
        file_name: response.file_name.clone(),
        size: response.length,
    })
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::ShownDocumentState;
    use betake_webkit::protocol::network::{RequestId, Response};
    use serde_json::json;

    use super::{
        BODY_LIMIT, Body, MainResponse, PAGE_TYPES, Shown, disposition_name, file, read, shown,
    };

    fn response(mime_type: &str, headers: serde_json::Value) -> MainResponse {
        let response: Response = serde_json::from_value(json!({
            "url": "http://lab/data.json",
            "status": 200,
            "statusText": "OK",
            "mimeType": mime_type,
            "source": "network",
            "headers": headers,
        }))
        .unwrap();
        MainResponse::new(RequestId("R1".to_owned()), &response)
    }

    #[test]
    fn the_page_types_and_body_limit_match_betake_core() {
        assert_eq!(
            betake_core::shown_documents::DOCUMENT_PAGE_TYPES,
            PAGE_TYPES
        );
        assert_eq!(betake_core::downloads::DOWNLOAD_MAX_BYTES, BODY_LIMIT);
    }

    #[test]
    fn a_web_page_is_shown_as_a_page_and_a_file_is_kept_with_headers() {
        let page = response("text/html; charset=utf-8", json!({"Content-Length": "10"}));
        assert_eq!(
            Shown::Answered(ShownDocumentState::WebPage),
            shown(Some(&page))
        );
        assert_eq!(None, file("http://lab/".to_owned(), Some(&page)));

        let mut data = response(
            "application/json",
            json!({"Content-Length": "2", "Content-Disposition": "inline; filename=\"data.json\""}),
        );
        data.body = Body::Finished;
        assert_eq!(Shown::Read(&data), shown(Some(&data)));
        let kept = read(
            "http://lab/data.json".to_owned(),
            &data,
            Some(b"{}".to_vec()),
        );
        assert_eq!(ShownDocumentState::Kept, kept.state);
        assert_eq!("data.json", kept.file_name);
        assert_eq!(
            Some("caf\u{e9}.txt".to_owned()),
            disposition_name("attachment; filename*=iso-8859-1'en'caf%E9.txt")
        );
    }
}
