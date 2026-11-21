use crate::json::{DumpOptions, JsonError, JsonObject, JsonValue, dumps, loads_bytes};
use crate::text::PyStr;
use crate::unicode::{is_word, sre_lower, strip_str};
use crate::url::{parse_qsl, quote, urlsplit, urlunsplit};

pub const REDACTED: &str = "[redacted]";
const JSON_MEDIA_TYPES: [&str; 3] = ["application/json", "text/json", "application/x-json"];
const JSON_TYPE_PREFIX: &str = "application/";
const JSON_TYPE_SUFFIX: &str = "+json";
const SECRET_PARTS: [&str; 16] = [
    "token",
    "password",
    "passwd",
    "secret",
    "apikey",
    "accesskey",
    "privatekey",
    "csrf",
    "xsrf",
    "cookie",
    "authorization",
    "credential",
    "sessionid",
    "signature",
    "jwt",
    "bearer",
];
const SECRET_NAMES: [&str; 5] = ["auth", "session", "sid", "otp", "pin"];
const SECRET_QUERY_NAMES: [&str; 3] = ["key", "sig", "code"];
const JWT_PREFIX: [u32; 3] = [0x65, 0x79, 0x4A];
const JWT_SEGMENT_MIN: usize = 8;

pub fn is_json_type(declared: Option<&str>) -> bool {
    let Some(declared) = declared else {
        return false;
    };
    let media_type = declared.split_once(';').map_or(declared, |(head, _)| head);
    let media_type = strip_str(media_type).to_lowercase();
    JSON_MEDIA_TYPES.contains(&media_type.as_str())
        || (media_type.starts_with(JSON_TYPE_PREFIX) && media_type.ends_with(JSON_TYPE_SUFFIX))
}

fn normalized(name: impl IntoIterator<Item = u32>) -> String {
    name.into_iter()
        .map(sre_lower)
        .filter_map(char::from_u32)
        .filter(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
        .collect()
}

fn is_secret_normalized(normalized: &str) -> bool {
    SECRET_NAMES.contains(&normalized) || SECRET_PARTS.iter().any(|part| normalized.contains(part))
}

pub fn is_secret_name(name: &PyStr) -> bool {
    is_secret_normalized(&normalized(name.code_points()))
}

fn is_secret_query_name(name: &str) -> bool {
    let normalized = normalized(name.chars().map(u32::from));
    is_secret_normalized(&normalized) || SECRET_QUERY_NAMES.contains(&normalized.as_str())
}

fn is_jwt_char(point: u32) -> bool {
    point == u32::from(b'-') || is_word(point)
}

fn is_jwt(text: &PyStr) -> bool {
    let points = text.to_code_points();
    let Some(rest) = points.strip_prefix(&JWT_PREFIX[..]) else {
        return false;
    };
    let mut segments = rest.split(|&point| point == u32::from(b'.'));
    let (Some(first), Some(second), Some(third), None) = (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) else {
        return false;
    };
    first.len() >= JWT_SEGMENT_MIN
        && second.len() >= JWT_SEGMENT_MIN
        && [first, second, third]
            .iter()
            .all(|segment| segment.iter().all(|&point| is_jwt_char(point)))
}

pub fn redact(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::Object(object) => JsonValue::Object(
            object
                .iter()
                .map(|(key, item)| {
                    let blanked = !matches!(item, JsonValue::Null) && is_secret_name(key);
                    let kept = if blanked {
                        JsonValue::String(PyStr::from(REDACTED))
                    } else {
                        redact(item)
                    };
                    (key.clone(), kept)
                })
                .collect::<JsonObject>(),
        ),
        JsonValue::Array(items) => JsonValue::Array(items.iter().map(redact).collect()),
        JsonValue::String(text) if is_jwt(text) => JsonValue::String(PyStr::from(REDACTED)),
        JsonValue::String(_)
        | JsonValue::Null
        | JsonValue::Bool(_)
        | JsonValue::Integer(_)
        | JsonValue::Float(_) => value.clone(),
    }
}

pub fn redacted_json(body: &[u8]) -> Result<Vec<u8>, JsonError> {
    let options = DumpOptions {
        allow_nan: false,
        ..DumpOptions::COMPACT
    };
    let text = dumps(&redact(&loads_bytes(body)?), options)?;
    if text.has_surrogates() {
        return Err(JsonError::LoneSurrogate);
    }
    Ok(text.into_surrogatepass_bytes())
}

pub fn safe_url(url: &str) -> String {
    let Ok(parts) = urlsplit(url) else {
        return String::new();
    };
    let host = parts.hostname();
    let netloc = match parts.port() {
        Ok(None) => host,
        Ok(Some(port)) => format!("{host}:{port}"),
        Err(_) => return String::new(),
    };
    let query = parse_qsl(&parts.query)
        .iter()
        .map(|(name, value)| {
            let shown = if is_secret_query_name(name) {
                REDACTED.to_owned()
            } else {
                quote(value)
            };
            format!("{}={shown}", quote(name))
        })
        .collect::<Vec<_>>()
        .join("&");
    urlunsplit(&parts.scheme, &netloc, &parts.path, &query)
}

#[cfg(test)]
mod tests {
    use super::redacted_json;

    #[test]
    fn objects_with_many_distinct_keys_redact_in_linear_time() {
        let members = (0..60_000)
            .map(|index| format!("\"n{index}\":{index}"))
            .collect::<Vec<_>>()
            .join(",");
        let body = format!("{{{members}}}");
        assert_eq!(
            Ok(body.clone().into_bytes()),
            redacted_json(body.as_bytes())
        );
    }
}
