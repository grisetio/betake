use std::sync::OnceLock;

use crate::unicode::{UnicodeData, UnicodeVersion};

const MAX_LABEL_BYTES: usize = 63;
const ACE_PREFIX: &str = "xn--";
const DOTS: [char; 4] = ['.', '\u{3002}', '\u{FF0E}', '\u{FF61}'];

static UNICODE: OnceLock<Option<UnicodeData>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IdnaError {
    #[error("label empty or too long")]
    LabelLength,
    #[error("invalid character")]
    ProhibitedCharacter,
    #[error("violation of BIDI requirement 2")]
    BidiMixed,
    #[error("violation of BIDI requirement 3")]
    BidiEnds,
    #[error("label starts with ACE prefix")]
    AcePrefix,
}

fn encode_ascii(input: &str) -> Result<String, IdnaError> {
    let labels: Vec<&str> = input.split('.').collect();
    if let Some((last, leading)) = labels.split_last() {
        if leading.iter().any(|label| !label_length_allowed(label)) {
            return Err(IdnaError::LabelLength);
        }
        if last.len() > MAX_LABEL_BYTES {
            return Err(IdnaError::LabelLength);
        }
    }
    Ok(input.to_owned())
}

pub fn encode_host(input: &str) -> Result<String, IdnaError> {
    if input.is_ascii() {
        return encode_ascii(input);
    }
    let data = UNICODE
        .get_or_init(|| UnicodeData::load().ok())
        .as_ref()
        .ok_or(IdnaError::ProhibitedCharacter)?;
    encode(data, input)
}

pub fn encode_host_uts46(input: &str) -> Result<String, IdnaError> {
    if input.is_ascii() {
        return encode_ascii(&input.to_ascii_lowercase());
    }
    let data = UNICODE
        .get_or_init(|| UnicodeData::load().ok())
        .as_ref()
        .ok_or(IdnaError::ProhibitedCharacter)?;
    encode_with(data, input, to_ascii_uts46)
}

pub fn encode(data: &UnicodeData, input: &str) -> Result<String, IdnaError> {
    if input.is_ascii() {
        return encode_ascii(input);
    }
    encode_with(data, input, to_ascii)
}

fn encode_with(
    data: &UnicodeData,
    input: &str,
    convert: fn(&UnicodeData, &str) -> Result<String, IdnaError>,
) -> Result<String, IdnaError> {
    let mut labels: Vec<&str> = input.split(DOTS).collect();
    let trailing_dot = labels.last() == Some(&"");
    if trailing_dot {
        labels.pop();
    }
    let mut encoded = labels
        .into_iter()
        .map(|label| convert(data, label))
        .collect::<Result<Vec<_>, _>>()?
        .join(".");
    if trailing_dot {
        encoded.push('.');
    }
    Ok(encoded)
}

fn label_length_allowed(label: &str) -> bool {
    (1..=MAX_LABEL_BYTES).contains(&label.len())
}

fn checked_label(label: String) -> Result<String, IdnaError> {
    if label_length_allowed(&label) {
        Ok(label)
    } else {
        Err(IdnaError::LabelLength)
    }
}

fn to_ascii(data: &UnicodeData, label: &str) -> Result<String, IdnaError> {
    if label.is_ascii() {
        return checked_label(label.to_owned());
    }
    let label = nameprep(data, label)?;
    encode_prepared_label(label)
}

fn to_ascii_uts46(data: &UnicodeData, label: &str) -> Result<String, IdnaError> {
    if label.is_ascii() {
        return checked_label(label.to_ascii_lowercase());
    }
    let label = uts46_prepare(data, label)?;
    encode_prepared_label(label)
}

fn encode_prepared_label(label: String) -> Result<String, IdnaError> {
    if label.is_ascii() {
        return checked_label(label);
    }
    if label.starts_with(ACE_PREFIX) {
        return Err(IdnaError::AcePrefix);
    }
    if ACE_PREFIX.len() + label.chars().count() > MAX_LABEL_BYTES {
        return Err(IdnaError::LabelLength);
    }
    checked_label(format!("{ACE_PREFIX}{}", punycode(&label)))
}

fn uts46_prepare(data: &UnicodeData, label: &str) -> Result<String, IdnaError> {
    let mut mapped = String::with_capacity(label.len());
    for character in label.chars() {
        match character {
            '\u{00DF}' | '\u{03C2}' | '\u{200C}' | '\u{200D}' => mapped.push(character),
            '\u{1E9E}' => mapped.push('\u{00DF}'),
            _ => {
                if let Some(replacement) = data.nameprep_mapping(character) {
                    mapped.extend(replacement);
                } else if let Some(replacement) = data.lower_char(character) {
                    mapped.extend(replacement);
                } else {
                    mapped.push(character);
                }
            }
        }
    }
    let normalized = data.nfkc(&mapped, UnicodeVersion::Current);
    validate_uts46_label(data, &normalized)?;
    Ok(normalized)
}

fn is_joining_script_letter(character: char) -> bool {
    matches!(
        u32::from(character),
        0x0620..=0x064A
            | 0x066E..=0x06D5
            | 0x06EE..=0x06EF
            | 0x06FA..=0x06FF
            | 0x0710..=0x072F
            | 0x074D..=0x077F
            | 0x07CA..=0x07EA
            | 0x0840..=0x0858
            | 0x08A0..=0x08C9
    )
}

fn is_bidi_digit(character: char) -> bool {
    character.is_ascii_digit() || matches!(u32::from(character), 0x0660..=0x0669 | 0x06F0..=0x06F9)
}

fn validate_uts46_label(data: &UnicodeData, normalized: &str) -> Result<(), IdnaError> {
    let chars: Vec<char> = normalized.chars().collect();
    for (index, &character) in chars.iter().enumerate() {
        if character == '\u{200C}' {
            let prev = index.checked_sub(1).and_then(|before| {
                chars[..=before]
                    .iter()
                    .rev()
                    .copied()
                    .find(|&c| data.combining_class(c) == 0)
            });
            let after_virama = index
                .checked_sub(1)
                .is_some_and(|before| data.combining_class(chars[before]) == 9);
            let next = chars[index + 1..]
                .iter()
                .copied()
                .find(|&c| data.combining_class(c) == 0);
            let joins = prev.is_some_and(is_joining_script_letter)
                && next.is_some_and(is_joining_script_letter);
            if !(after_virama || joins) {
                return Err(IdnaError::ProhibitedCharacter);
            }
            continue;
        }
        if character == '\u{200D}' {
            let after_virama = index
                .checked_sub(1)
                .is_some_and(|before| data.combining_class(chars[before]) == 9);
            if !after_virama {
                return Err(IdnaError::ProhibitedCharacter);
            }
            continue;
        }
        if character.is_control()
            || character.is_whitespace()
            || matches!(
                character,
                '#' | '/' | ':' | '<' | '>' | '?' | '@' | '[' | '\\' | ']' | '^' | '|' | '%'
            )
        {
            return Err(IdnaError::ProhibitedCharacter);
        }
    }
    if chars
        .iter()
        .any(|&character| data.randal_3_2.contains(character))
    {
        if chars
            .iter()
            .any(|&character| data.l_3_2.contains(character))
        {
            return Err(IdnaError::BidiMixed);
        }
        let starts_rtl = chars
            .first()
            .is_some_and(|&character| data.randal_3_2.contains(character));
        let ends_ok = chars
            .iter()
            .rev()
            .copied()
            .find(|&character| data.combining_class(character) == 0)
            .is_some_and(|character| {
                data.randal_3_2.contains(character) || is_bidi_digit(character)
            });
        if !(starts_rtl && ends_ok) {
            return Err(IdnaError::BidiEnds);
        }
    }
    Ok(())
}

fn nameprep(data: &UnicodeData, label: &str) -> Result<String, IdnaError> {
    let mut mapped = String::with_capacity(label.len());
    for character in label.chars() {
        match data.nameprep_mapping(character) {
            Some(replacement) => mapped.extend(replacement),
            None => mapped.push(character),
        }
    }
    let normalized = data.nfkc(&mapped, UnicodeVersion::Unicode32);
    validate_label(data, &normalized)?;
    Ok(normalized)
}

fn validate_label(data: &UnicodeData, normalized: &str) -> Result<(), IdnaError> {
    if normalized
        .chars()
        .any(|character| data.nameprep_prohibited.contains(character))
    {
        return Err(IdnaError::ProhibitedCharacter);
    }
    if normalized
        .chars()
        .any(|character| data.randal_3_2.contains(character))
    {
        if normalized
            .chars()
            .any(|character| data.l_3_2.contains(character))
        {
            return Err(IdnaError::BidiMixed);
        }
        let ends_are_randal = [normalized.chars().next(), normalized.chars().next_back()]
            .into_iter()
            .all(|end| end.is_some_and(|character| data.randal_3_2.contains(character)));
        if !ends_are_randal {
            return Err(IdnaError::BidiEnds);
        }
    }
    Ok(())
}

const BASE: u64 = 36;
const T_MIN: u64 = 1;
const T_MAX: u64 = 26;
const SKEW: u64 = 38;
const DAMP: u64 = 700;
const INITIAL_BIAS: u64 = 72;
const INITIAL_N: u32 = 0x80;
const DIGITS: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

fn punycode(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let basic: String = characters.iter().filter(|c| c.is_ascii()).collect();
    let mut extended: Vec<char> = characters
        .iter()
        .copied()
        .filter(|c| !c.is_ascii())
        .collect();
    extended.sort_unstable();
    extended.dedup();
    let deltas = insertion_unsort(&characters, &extended);
    let encoded = generate_integers(basic.len() as u64, &deltas);
    if basic.is_empty() {
        encoded
    } else {
        format!("{basic}-{encoded}")
    }
}

fn insertion_unsort(characters: &[char], extended: &[char]) -> Vec<u64> {
    let mut result = Vec::new();
    let mut old_character = INITIAL_N;
    let mut old_index: i64 = -1;
    for &character in extended {
        let code = u32::from(character);
        let current_length = characters
            .iter()
            .filter(|&&other| other < character)
            .count();
        let mut delta = (current_length as i64 + 1) * i64::from(code - old_character);
        let mut index: i64 = -1;
        for &other in characters {
            if other == character {
                index += 1;
                delta += index - old_index;
                result.push(u64::try_from(delta - 1).unwrap_or(u64::MAX));
                old_index = index;
                delta = 0;
            } else if other < character {
                index += 1;
            }
        }
        old_character = code;
    }
    result
}

fn threshold(position: u64, bias: u64) -> u64 {
    (BASE * (position + 1))
        .saturating_sub(bias)
        .clamp(T_MIN, T_MAX)
}

fn generate_integers(basic_length: u64, deltas: &[u64]) -> String {
    let mut result = String::new();
    let mut bias = INITIAL_BIAS;
    for (points, &delta) in (0u64..).zip(deltas) {
        let mut remaining = delta;
        let mut position = 0;
        loop {
            let t = threshold(position, bias);
            if remaining < t {
                result.push(digit(remaining));
                break;
            }
            result.push(digit(t + (remaining - t) % (BASE - t)));
            remaining = (remaining - t) / (BASE - t);
            position += 1;
        }
        bias = adapt(delta, points == 0, basic_length + points + 1);
    }
    result
}

fn digit(value: u64) -> char {
    usize::try_from(value)
        .ok()
        .and_then(|index| DIGITS.get(index))
        .map_or('?', |&byte| char::from(byte))
}

fn adapt(delta: u64, first: bool, characters: u64) -> u64 {
    let mut delta = if first { delta / DAMP } else { delta / 2 };
    delta += delta / characters;
    let mut divisions = 0;
    while delta > ((BASE - T_MIN) * T_MAX) / 2 {
        delta /= BASE - T_MIN;
        divisions += BASE;
    }
    divisions + (BASE * delta) / (delta + SKEW)
}

#[cfg(test)]
mod tests {
    use super::encode_host_uts46;

    #[test]
    fn uts46_non_transitional_matches_browser_host_normalization() {
        for (input, expected) in [
            ("straße.de", "xn--strae-oqa.de"),
            ("STRAẞE.de", "xn--strae-oqa.de"),
            ("strasse.de", "strasse.de"),
            ("xn--strae-oqa.de", "xn--strae-oqa.de"),
            ("münchen.de", "xn--mnchen-3ya.de"),
            ("mu\u{0308}nchen.de", "xn--mnchen-3ya.de"),
            ("MÜNCHEN.DE", "xn--mnchen-3ya.de"),
            ("βόλος.com", "xn--nxasmm1c.com"),
            ("ΒΌΛΟΣ.com", "xn--nxasmq6b.com"),
            ("خانه‌ها.ir", "xn--mgbat1hfa2927b.ir"),
            ("أخبار24.com", "xn--24-ysdqe9ax.com"),
            ("বাংলা.com", "xn--54b7fta0cc.com"),
            ("தமிழ்.com", "xn--rlcus7b3d.com"),
            ("日本語.jp", "xn--wgv71a119e.jp"),
            ("한국어.kr", "xn--3e0bk47br7k.kr"),
            ("faß.de", "xn--fa-hia.de"),
            ("ﬁle.de", "file.de"),
            ("foo\u{ff0e}bar\u{3002}com\u{ff61}jp", "foo.bar.com.jp"),
        ] {
            assert_eq!(encode_host_uts46(input), Ok(expected.to_owned()), "{input}");
        }
        assert!(encode_host_uts46("a\u{200c}b.com").is_err());
        assert!(encode_host_uts46("a\u{200d}b.com").is_err());
    }
}
