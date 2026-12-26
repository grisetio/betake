use crate::python::{mimetypes, text};

pub use betake_protocol::MAX_FILE_BYTES as DOWNLOAD_MAX_BYTES;
pub const MAX_PENDING_DOWNLOADS_PER_TAB: usize = 8;
pub const DOWNLOADS_PER_TAKE: usize = (betake_adapter_protocol::MAX_MESSAGE_BYTES
    - betake_adapter_protocol::MAX_FRAME_BYTES)
    / DOWNLOAD_MAX_BYTES;
const _: () = assert!(MAX_PENDING_DOWNLOADS_PER_TAB.is_multiple_of(DOWNLOADS_PER_TAKE));

pub fn take_download_batch<T>(pending: &mut Vec<T>) -> Vec<T> {
    pending
        .drain(..pending.len().min(DOWNLOADS_PER_TAKE))
        .collect()
}

pub const DOWNLOAD_NAME_MAX_CHARS: usize = 100;
pub const DOWNLOAD_FALLBACK_NAME: &str = "download";
pub const DOWNLOAD_FALLBACK_TYPE: &str = "application/octet-stream";
const EXTENSION_MAX_CHARS: usize = 16;
const EDGES: &[char] = &['.', '_', '-'];
const MEDIA_KIND_MAX_CHARS: usize = 64;
const MEDIA_SUBTYPE_MAX_CHARS: usize = 127;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DownloadName(String);

fn is_name_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
}

impl DownloadName {
    pub fn new(name: &str) -> Option<Self> {
        let edges_are_alphanumeric = name.starts_with(|first: char| first.is_ascii_alphanumeric())
            && name.ends_with(|last: char| last.is_ascii_alphanumeric());
        (edges_are_alphanumeric
            && name.len() <= DOWNLOAD_NAME_MAX_CHARS
            && name.chars().all(is_name_char))
        .then(|| Self(name.to_owned()))
    }

    pub fn fallback() -> Self {
        Self(DOWNLOAD_FALLBACK_NAME.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn replace_unsafe_runs(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    let mut in_run = false;
    for character in text.chars() {
        if is_name_char(character) {
            cleaned.push(character);
            in_run = false;
        } else if !in_run {
            cleaned.push('_');
            in_run = true;
        }
    }
    cleaned
}

pub fn download_name(suggested: &str) -> DownloadName {
    let base = suggested.rsplit(['/', '\\']).next().unwrap_or(suggested);
    let cleaned = replace_unsafe_runs(&text::ascii_fold(base));
    let (stem, extension) = match cleaned.rsplit_once('.') {
        Some((stem, extension)) => {
            let extension = extension.trim_matches(EDGES);
            if extension.is_empty() || text::char_len(extension) > EXTENSION_MAX_CHARS {
                (cleaned.as_str(), "")
            } else {
                (stem, extension)
            }
        }
        None => (cleaned.as_str(), ""),
    };
    let stem = match stem.trim_matches(EDGES) {
        "" => DOWNLOAD_FALLBACK_NAME,
        trimmed => trimmed,
    };
    let name = if extension.is_empty() {
        text::prefix(stem, DOWNLOAD_NAME_MAX_CHARS)
            .trim_end_matches(EDGES)
            .to_owned()
    } else {
        let kept = DOWNLOAD_NAME_MAX_CHARS - (text::char_len(extension) + 1);
        format!(
            "{}.{extension}",
            text::prefix(stem, kept).trim_end_matches(EDGES)
        )
    };
    DownloadName::new(&name).unwrap_or_else(DownloadName::fallback)
}

fn is_media_token(token: &str, max_chars: usize) -> bool {
    token
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && token.len() <= max_chars
        && token.chars().all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || "!#$&^_.+-".contains(character)
        })
}

fn is_media_type(text: &str) -> bool {
    text.split_once('/').is_some_and(|(kind, subtype)| {
        is_media_token(kind, MEDIA_KIND_MAX_CHARS)
            && is_media_token(subtype, MEDIA_SUBTYPE_MAX_CHARS)
    })
}

pub fn declared_media_type(declared: Option<&str>) -> String {
    let declared = declared.unwrap_or_default();
    let essence = declared
        .split_once(';')
        .map_or(declared, |(essence, _)| essence);
    text::lower(text::strip(essence))
}

pub fn download_type(declared: Option<&str>, name: &DownloadName) -> String {
    let media_type = declared_media_type(declared);
    if is_media_type(&media_type) && media_type != DOWNLOAD_FALLBACK_TYPE {
        return media_type;
    }
    mimetypes::guess_file_type(name.as_str())
        .unwrap_or(DOWNLOAD_FALLBACK_TYPE)
        .to_owned()
}
