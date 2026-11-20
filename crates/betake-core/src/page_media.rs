use betake_protocol::FiniteF64;

use crate::downloads::{
    DOWNLOAD_MAX_BYTES, DownloadName, declared_media_type, download_name, download_type,
};
use crate::inputs::{MediaBody, MediaKind};
use crate::python::base64::{Alphabet, b64decode};
use crate::python::mimetypes::guess_extension;
use crate::python::text::{decimal_value, is_space, lower, prefix, split, strip, suffix_from};
use crate::python::url::{UrlError, unquote, unquote_to_bytes, urljoin, urlsplit};

pub const MEDIA_RESPONSES_PER_TAB: usize = 256;
pub const MEDIA_TAB_MAX_BYTES: usize = 32 * 1024 * 1024;
pub const MEDIA_FETCHED_SCHEMES: [&str; 2] = ["http", "https"];
const UNTYPED: [&str; 4] = [
    "",
    "text/plain",
    "application/octet-stream",
    "binary/octet-stream",
];
const INTEGER_MAX_DIGITS: usize = 4300;
const DATA_SCHEME: &str = "data:";
const DATA_SCHEME_CHARS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SourceError {
    #[error("Exceeds the limit (4300 digits) for integer string conversion")]
    IntegerTooLong,
    #[error("int too large to convert to float")]
    WidthTooLarge,
    #[error(transparent)]
    Url(#[from] UrlError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Width(String);

impl Width {
    fn parse(digits: &str) -> Result<Self, SourceError> {
        if digits.chars().count() > INTEGER_MAX_DIGITS {
            return Err(SourceError::IntegerTooLong);
        }
        let ascii = ascii_digits(digits);
        let significant = ascii.trim_start_matches('0');
        Ok(Self(if significant.is_empty() {
            "0".to_owned()
        } else {
            significant.to_owned()
        }))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn to_f64(&self) -> Result<f64, SourceError> {
        self.0
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .ok_or(SourceError::WidthTooLarge)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SourceCandidate {
    pub url: String,
    pub width: Option<Width>,
    pub density: Option<f64>,
}

fn ascii_digits(text: &str) -> String {
    text.chars()
        .map(|character| {
            decimal_value(character)
                .and_then(|value| char::from_digit(value, 10))
                .unwrap_or(character)
        })
        .collect()
}

fn all_digits(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|character| decimal_value(character).is_some())
}

fn is_density_number(text: &str) -> bool {
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (text, None),
    };
    let exponent_fits = exponent
        .is_none_or(|exponent| all_digits(exponent.strip_prefix(['+', '-']).unwrap_or(exponent)));
    let mantissa_fits = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole.is_empty() || all_digits(whole)) && all_digits(fraction),
        None => all_digits(mantissa),
    };
    exponent_fits && mantissa_fits
}

fn read_descriptors(descriptors: &[&str]) -> Result<(Option<Width>, Option<f64>), SourceError> {
    let mut width = None;
    let mut density = None;
    for descriptor in descriptors {
        if let Some(digits) = descriptor
            .strip_suffix('w')
            .filter(|digits| all_digits(digits))
        {
            width = Some(Width::parse(digits)?);
        } else if let Some(number) = descriptor
            .strip_suffix('x')
            .filter(|number| is_density_number(number))
        {
            density = ascii_digits(number).parse::<f64>().ok();
        }
    }
    Ok((width, density))
}

pub fn parse_srcset(value: &str) -> Result<Vec<SourceCandidate>, SourceError> {
    let characters: Vec<char> = value.chars().collect();
    let at = |position: usize| characters.get(position).copied();
    let text = |start: usize, end: usize| -> String {
        characters
            .get(start..end)
            .unwrap_or_default()
            .iter()
            .collect()
    };
    let end = characters.len();
    let mut candidates = Vec::new();
    let mut position = 0;
    loop {
        while at(position).is_some_and(|character| is_space(character) || character == ',') {
            position += 1;
        }
        if position >= end {
            return Ok(candidates);
        }
        let start = position;
        while at(position).is_some_and(|character| !is_space(character)) {
            position += 1;
        }
        let mut url = text(start, position);
        let mut descriptors = String::new();
        if url.ends_with(',') {
            url = url.trim_end_matches(',').to_owned();
        } else {
            let start = position;
            let mut depth = 0usize;
            while let Some(character) = at(position) {
                if character == ',' && depth == 0 {
                    break;
                }
                match character {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                position += 1;
            }
            descriptors = text(start, position);
            position += 1;
        }
        let (width, density) = read_descriptors(&split(&descriptors).collect::<Vec<_>>())?;
        if !url.is_empty() {
            candidates.push(SourceCandidate {
                url,
                width,
                density,
            });
        }
    }
}

fn python_max(first: f64, second: f64) -> f64 {
    if second > first { second } else { first }
}

fn size(candidate: &SourceCandidate, layout_width: f64) -> Result<f64, SourceError> {
    match &candidate.width {
        Some(width) => width.to_f64(),
        None => {
            let density = candidate
                .density
                .filter(|&density| density != 0.0)
                .unwrap_or(1.0);
            Ok(density * python_max(layout_width, 1.0))
        }
    }
}

pub fn largest_source(
    base: &str,
    src: &str,
    current_src: &str,
    srcsets: &[&str],
    layout_width: FiniteF64,
) -> Result<Option<String>, SourceError> {
    let mut candidates = Vec::new();
    for srcset in srcsets {
        candidates.extend(parse_srcset(srcset)?);
    }
    let src = strip(src);
    if !src.is_empty() {
        candidates.push(SourceCandidate {
            url: src.to_owned(),
            width: None,
            density: None,
        });
    }
    let mut best: Option<(f64, &SourceCandidate)> = None;
    for candidate in &candidates {
        let size = size(candidate, layout_width.get())?;
        if best.is_none_or(|(largest, _)| size > largest) {
            best = Some((size, candidate));
        }
    }
    match best {
        Some((_, candidate)) => Ok(Some(urljoin(base, &candidate.url)?)),
        None => Ok((!current_src.is_empty()).then(|| current_src.to_owned())),
    }
}

pub fn data_url_body(url: &str) -> Option<MediaBody> {
    if lower(prefix(url, DATA_SCHEME_CHARS)) != DATA_SCHEME {
        return None;
    }
    let (header, payload) = suffix_from(url, DATA_SCHEME_CHARS).split_once(',')?;
    let parameters: Vec<&str> = header.split(';').collect();
    let declared = parameters
        .first()
        .map(|first| strip(first))
        .filter(|declared| !declared.is_empty())
        .map(str::to_owned);
    let encoded = parameters
        .iter()
        .any(|parameter| lower(strip(parameter)) == "base64");
    let content = if encoded {
        b64decode(&unquote(payload), Alphabet::Standard).ok()?
    } else {
        unquote_to_bytes(payload)
    };
    Some(MediaBody {
        content,
        declared_type: declared,
    })
}

pub fn media_file(
    kind: MediaKind,
    url: Option<&str>,
    body: &MediaBody,
) -> Result<(DownloadName, String), UrlError> {
    let mut stem = kind.value().to_owned();
    if let Some(url) = url {
        let split_url = urlsplit(url, "")?;
        if MEDIA_FETCHED_SCHEMES.contains(&lower(&split_url.scheme).as_str()) {
            let last = unquote(split_url.path.rsplit('/').next().unwrap_or_default());
            if !last.is_empty() {
                stem = last;
            }
        }
    }
    let name = download_name(&stem);
    let guessed = download_type(None, &name);
    let declared = declared_media_type(body.declared_type.as_deref());
    let media_type = if UNTYPED.contains(&declared.as_str()) {
        guessed.clone()
    } else {
        declared
    };
    match guess_extension(&media_type) {
        Some(extension) if guessed != media_type => {
            let stem = name
                .as_str()
                .rsplit_once('.')
                .map_or(name.as_str(), |(stem, _)| stem);
            Ok((download_name(&format!("{stem}{extension}")), media_type))
        }
        Some(_) | None => Ok((name, media_type)),
    }
}

pub fn is_storable(body: &MediaBody, media_type: &str) -> bool {
    (1..=DOWNLOAD_MAX_BYTES).contains(&body.content.len()) && media_type.starts_with("image/")
}
