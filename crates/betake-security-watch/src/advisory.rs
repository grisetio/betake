use std::cmp::Ordering;

use crate::crash::Crash;
use crate::pydate::{Date, local_isoformat, offset_isoformat};
use crate::pyjson::{INTEGER_DIGIT_LIMIT, PyStr};
use crate::pynum::float_repr;
use crate::pytext::{
    compare_decimal, decimal_digits, decimal_value, is_decimal, is_space, is_word,
    matches_ignoring_case, normalise_spaces,
};
use crate::python_tables::{HTML5, INVALID_CHARREFS, INVALID_CODEPOINTS};
use crate::version::{FirefoxVersion, ReleaseLine};
use crate::yaml::{Document, PyText, Value, ValueId, YamlError, safe_load};

pub const LISTING_URL_PREFIX: &str =
    "https://api.github.com/repos/mozilla/foundation-security-advisories/contents/announce/";
const FILE_URL_PREFIX: &str =
    "https://raw.githubusercontent.com/mozilla/foundation-security-advisories/main/announce/";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AdvisoryProblem {
    #[error("the advisory is unreadable")]
    Refused,
    #[error("{0}")]
    Crash(Crash),
}

impl From<Crash> for AdvisoryProblem {
    fn from(crash: Crash) -> Self {
        Self::Crash(crash)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvisoryKey {
    year: String,
    number: String,
}

impl Ord for AdvisoryKey {
    fn cmp(&self, other: &Self) -> Ordering {
        compare_decimal(&self.year, &other.year)
            .then_with(|| compare_decimal(&self.number, &other.number))
    }
}

impl PartialOrd for AdvisoryKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub fn is_advisory_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("mfsa") else {
        return false;
    };
    let characters: Vec<char> = rest.chars().collect();
    match characters.split_at_checked(4) {
        Some((year, [dash, number @ ..])) => {
            year.iter().copied().all(is_decimal)
                && *dash == '-'
                && !number.is_empty()
                && number.iter().copied().all(is_decimal)
        }
        _ => false,
    }
}

pub fn advisory_sort_key(name: &str) -> Result<AdvisoryKey, Crash> {
    if !is_advisory_name(name) {
        return Err(Crash::AdvisoryError);
    }
    let rest = name.get(4..).unwrap_or("");
    let (year, number) = rest.split_once('-').unwrap_or((rest, ""));
    if number.chars().count() > INTEGER_DIGIT_LIMIT {
        return Err(Crash::ValueError);
    }
    Ok(AdvisoryKey {
        year: decimal_digits(year).unwrap_or_default(),
        number: decimal_digits(number).unwrap_or_default(),
    })
}

pub fn advisory_file_url(name: &str) -> Result<String, Crash> {
    let key = advisory_sort_key(name)?;
    Ok(format!("{FILE_URL_PREFIX}{}/{name}.yml", key.year))
}

pub fn listing_url(year: i64) -> String {
    format!("{LISTING_URL_PREFIX}{year}")
}

fn is_word_at(characters: &[char], index: Option<usize>) -> bool {
    index
        .and_then(|index| characters.get(index))
        .is_some_and(|&character| is_word(character))
}

fn boundary(characters: &[char], index: usize) -> bool {
    is_word_at(characters, index.checked_sub(1)) != is_word_at(characters, Some(index))
}

#[derive(Clone, Copy)]
enum Piece {
    Word(&'static str),
    Spaces,
    OptionalS,
}

fn match_pieces(characters: &[char], start: usize, pieces: &[Piece]) -> Vec<usize> {
    let mut ends = vec![start];
    for piece in pieces {
        let mut next = Vec::new();
        for &position in &ends {
            match piece {
                Piece::Word(word) => {
                    let length = word.chars().count();
                    let fits = word.chars().enumerate().all(|(offset, letter)| {
                        characters
                            .get(position + offset)
                            .is_some_and(|&character| matches_ignoring_case(letter, character))
                    });
                    if fits {
                        next.push(position + length);
                    }
                }
                Piece::Spaces => {
                    let mut end = position;
                    while characters
                        .get(end)
                        .is_some_and(|&character| is_space(character))
                    {
                        end += 1;
                    }
                    next.extend((position + 1..=end).rev());
                }
                Piece::OptionalS => {
                    if characters
                        .get(position)
                        .is_some_and(|&character| matches_ignoring_case('s', character))
                    {
                        next.push(position + 1);
                    }
                    next.push(position);
                }
            }
        }
        ends = next;
    }
    ends
}

fn search(characters: &[char], alternatives: &[&[Piece]]) -> bool {
    (0..=characters.len()).any(|start| {
        boundary(characters, start)
            && alternatives.iter().any(|pieces| {
                match_pieces(characters, start, pieces)
                    .into_iter()
                    .any(|end| boundary(characters, end))
            })
    })
}

const IN_THE_WILD: &[&[Piece]] = &[&[
    Piece::Word("in"),
    Piece::Spaces,
    Piece::Word("the"),
    Piece::Spaces,
    Piece::Word("wild"),
]];

const DENIED: &[&[Piece]] = &[
    &[
        Piece::Word("not"),
        Piece::Spaces,
        Piece::Word("aware"),
        Piece::Spaces,
        Piece::Word("of"),
        Piece::Spaces,
        Piece::Word("any"),
    ],
    &[Piece::Word("not"), Piece::Spaces, Piece::Word("abused")],
    &[
        Piece::Word("not"),
        Piece::Spaces,
        Piece::Word("been"),
        Piece::Spaces,
        Piece::Word("exploited"),
    ],
    &[Piece::Word("not"), Piece::Spaces, Piece::Word("exploited")],
    &[
        Piece::Word("know"),
        Piece::Spaces,
        Piece::Word("of"),
        Piece::Spaces,
        Piece::Word("none"),
    ],
    &[Piece::Word("no"), Piece::Spaces, Piece::Word("evidence")],
    &[
        Piece::Word("no"),
        Piece::Spaces,
        Piece::Word("report"),
        Piece::OptionalS,
    ],
    &[Piece::Word("no"), Piece::Spaces, Piece::Word("known")],
];

fn sentence_break(characters: &[char], position: usize) -> Option<usize> {
    if position > 0
        && characters
            .get(position - 1)
            .is_some_and(|character| matches!(character, '.' | '!' | '?'))
        && characters
            .get(position)
            .is_some_and(|&character| is_space(character))
    {
        let mut end = position;
        while characters
            .get(end)
            .is_some_and(|&character| is_space(character))
        {
            end += 1;
        }
        return Some(end);
    }
    if characters.get(position) != Some(&'<')
        || !characters
            .get(position + 1)
            .is_some_and(|&character| matches_ignoring_case('b', character))
        || !characters
            .get(position + 2)
            .is_some_and(|&character| matches_ignoring_case('r', character))
    {
        return None;
    }
    let mut end = position + 3;
    while characters
        .get(end)
        .is_some_and(|&character| is_space(character))
    {
        end += 1;
    }
    if characters.get(end) == Some(&'/') {
        end += 1;
    }
    (characters.get(end) == Some(&'>')).then_some(end + 1)
}

fn sentences(description: &str) -> Vec<String> {
    let characters: Vec<char> = description.chars().collect();
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut position = 0;
    while position < characters.len() {
        match sentence_break(&characters, position) {
            Some(end) => {
                pieces.push(
                    characters
                        .get(start..position)
                        .unwrap_or(&[])
                        .iter()
                        .collect(),
                );
                start = end;
                position = end;
            }
            None => position += 1,
        }
    }
    pieces.push(characters.get(start..).unwrap_or(&[]).iter().collect());
    pieces
}

fn without_tags(sentence: &str) -> String {
    let characters: Vec<char> = sentence.chars().collect();
    let mut out = String::new();
    let mut position = 0;
    while let Some(&character) = characters.get(position) {
        if character == '<'
            && let Some(close) = characters
                .get(position..)
                .and_then(|rest| rest.iter().position(|&c| c == '>'))
        {
            out.push(' ');
            position += close + 1;
            continue;
        }
        out.push(character);
        position += 1;
    }
    out
}

fn html5(name: &str) -> Option<&'static str> {
    HTML5
        .binary_search_by(|(candidate, _)| (*candidate).cmp(name))
        .ok()
        .and_then(|index| HTML5.get(index))
        .map(|(_, replacement)| *replacement)
}

fn numeric_reference(digits: &str, radix: u32) -> Result<String, Crash> {
    if radix == 10 && digits.len() > INTEGER_DIGIT_LIMIT {
        return Err(Crash::ValueError);
    }
    let trimmed = digits.trim_start_matches('0');
    let point = if trimmed.len() > 8 {
        u32::MAX
    } else {
        u32::from_str_radix(if trimmed.is_empty() { "0" } else { trimmed }, radix)
            .unwrap_or(u32::MAX)
    };
    if let Some((_, replacement)) = INVALID_CHARREFS.iter().find(|(code, _)| *code == point) {
        return Ok((*replacement).to_owned());
    }
    if (0xd800..=0xdfff).contains(&point) || point > 0x10_ffff {
        return Ok("\u{fffd}".to_owned());
    }
    if INVALID_CODEPOINTS.contains(&point) {
        return Ok(String::new());
    }
    Ok(char::from_u32(point).map(String::from).unwrap_or_default())
}

pub fn html_unescape(text: &str) -> Result<String, Crash> {
    if !text.contains('&') {
        return Ok(text.to_owned());
    }
    let characters: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut position = 0;
    while let Some(&character) = characters.get(position) {
        if character != '&' {
            out.push(character);
            position += 1;
            continue;
        }
        let rest = characters.get(position + 1..).unwrap_or(&[]);
        let run = |from: usize, allowed: fn(&char) -> bool| {
            rest.get(from..)
                .unwrap_or(&[])
                .iter()
                .take_while(|c| allowed(c))
                .count()
        };
        let semicolon = |end: usize| usize::from(rest.get(end) == Some(&';'));
        if rest.first() == Some(&'#') {
            let hex = matches!(rest.get(1), Some('x' | 'X'));
            let (from, length, radix) = if hex {
                (2, run(2, char::is_ascii_hexdigit), 16)
            } else {
                (1, run(1, char::is_ascii_digit), 10)
            };
            if length > 0 {
                let digits: String = rest
                    .get(from..from + length)
                    .unwrap_or(&[])
                    .iter()
                    .collect();
                out.push_str(&numeric_reference(&digits, radix)?);
                position += 1 + from + length + semicolon(from + length);
                continue;
            }
            out.push('&');
            position += 1;
            continue;
        }
        let length = run(0, |c| {
            !matches!(c, '\t' | '\n' | '\u{c}' | ' ' | '<' | '&' | '#' | ';')
        })
        .min(32);
        if length == 0 {
            out.push('&');
            position += 1;
            continue;
        }
        let consumed = length + semicolon(length);
        let name: String = rest.get(..consumed).unwrap_or(&[]).iter().collect();
        position += 1 + consumed;
        if let Some(replacement) = html5(&name) {
            out.push_str(replacement);
            continue;
        }
        let name_characters: Vec<char> = name.chars().collect();
        let prefix = (2..name_characters.len()).rev().find_map(|cut| {
            let head: String = name_characters.get(..cut).unwrap_or(&[]).iter().collect();
            html5(&head).map(|replacement| (cut, replacement))
        });
        match prefix {
            Some((cut, replacement)) => {
                out.push_str(replacement);
                out.extend(name_characters.get(cut..).unwrap_or(&[]));
            }
            None => {
                out.push('&');
                out.push_str(&name);
            }
        }
    }
    Ok(out)
}

pub fn reports_exploitation(description: &str) -> Result<bool, Crash> {
    for sentence in sentences(description) {
        let text = normalise_spaces(&html_unescape(&without_tags(&sentence))?);
        let characters: Vec<char> = text.chars().collect();
        if search(&characters, IN_THE_WILD) && !search(&characters, DENIED) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn without_ordinals(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut position = 0;
    while let Some(&character) = characters.get(position) {
        let suffix: String = characters
            .get(position..position + 2)
            .unwrap_or(&[])
            .iter()
            .collect();
        if position > 0
            && characters
                .get(position - 1)
                .is_some_and(|&previous| is_decimal(previous))
            && matches!(suffix.as_str(), "st" | "nd" | "rd" | "th")
            && !is_word_at(&characters, Some(position + 2))
        {
            position += 2;
            continue;
        }
        out.push(character);
        position += 1;
    }
    out
}

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

fn spaces_from(characters: &[char], position: usize) -> Vec<usize> {
    let mut end = position;
    while characters
        .get(end)
        .is_some_and(|&character| is_space(character))
    {
        end += 1;
    }
    (position + 1..=end).rev().collect()
}

fn day_choices(characters: &[char], position: usize) -> Vec<usize> {
    let at = |offset: usize| characters.get(position + offset).copied();
    let ascii = |offset: usize, low: char, high: char| {
        at(offset).is_some_and(|c| (low..=high).contains(&c))
    };
    let mut choices = Vec::new();
    if at(0) == Some('3') && ascii(1, '0', '1') {
        choices.push(2);
    }
    if ascii(0, '1', '2') && at(1).is_some_and(is_decimal) {
        choices.push(2);
    }
    if at(0) == Some('0') && ascii(1, '1', '9') {
        choices.push(2);
    }
    if ascii(0, '1', '9') {
        choices.push(1);
    }
    if at(0) == Some(' ') && ascii(1, '1', '9') {
        choices.push(2);
    }
    choices
}

fn digits_value(characters: &[char]) -> i64 {
    characters.iter().fold(0, |total, &character| {
        total * 10 + i64::from(decimal_value(character).unwrap_or(0))
    })
}

fn strptime(text: &str, abbreviated: bool) -> Option<Date> {
    let characters: Vec<char> = text.chars().collect();
    let mut names: Vec<String> = MONTHS
        .iter()
        .map(|name| {
            if abbreviated {
                name.chars().take(3).collect()
            } else {
                (*name).to_owned()
            }
        })
        .collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.chars().count()));
    for name in &names {
        let length = name.chars().count();
        let matched = name.chars().enumerate().all(|(offset, letter)| {
            characters
                .get(offset)
                .is_some_and(|&character| matches_ignoring_case(letter, character))
        });
        if !matched {
            continue;
        }
        for day_start in spaces_from(&characters, length) {
            for day_length in day_choices(&characters, day_start) {
                let comma = day_start + day_length;
                if characters.get(comma) != Some(&',') {
                    continue;
                }
                for year_start in spaces_from(&characters, comma + 1) {
                    let Some(year) = characters.get(year_start..year_start + 4) else {
                        continue;
                    };
                    if !year.iter().copied().all(is_decimal) {
                        continue;
                    }
                    if year_start + 4 != characters.len() {
                        return None;
                    }
                    let found: String = characters.get(..length)?.iter().collect();
                    let lowered = found.to_lowercase();
                    let month = names_index(&lowered, abbreviated)?;
                    let day = digits_value(
                        characters
                            .get(day_start..comma)?
                            .iter()
                            .filter(|c| **c != ' ')
                            .copied()
                            .collect::<Vec<_>>()
                            .as_slice(),
                    );
                    return Date::new(digits_value(year), month, day);
                }
            }
        }
        return None;
    }
    None
}

fn names_index(lowered: &str, abbreviated: bool) -> Option<i64> {
    MONTHS
        .iter()
        .position(|name| {
            if abbreviated {
                name.get(..3) == Some(lowered)
            } else {
                *name == lowered
            }
        })
        .and_then(|index| i64::try_from(index + 1).ok())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Announced {
    Date(Date),
    DateTime { local: i64, offset: Option<i64> },
}

impl Announced {
    pub fn isoformat(self) -> String {
        match self {
            Self::Date(date) => date.isoformat(),
            Self::DateTime { local, offset } => {
                format!(
                    "{}{}",
                    local_isoformat(local),
                    offset.map(offset_isoformat).unwrap_or_default()
                )
            }
        }
    }
}

fn announced_on(document: &Document, value: Option<ValueId>) -> Option<Announced> {
    match document.value(value?) {
        Value::Date(date) => Some(Announced::Date(*date)),
        Value::DateTime { local, offset } => Some(Announced::DateTime {
            local: *local,
            offset: *offset,
        }),
        Value::Str(text) => {
            let cleaned = without_ordinals(&normalise_spaces(&text.to_text_replacing_surrogates()));
            strptime(&cleaned, false)
                .or_else(|| strptime(&cleaned, true))
                .map(Announced::Date)
        }
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Float(_)
        | Value::Bytes(_)
        | Value::List(_)
        | Value::Dict(_)
        | Value::Set(_)
        | Value::Tuple(..) => None,
    }
}

fn text_of(document: &Document, id: ValueId) -> Result<PyText, AdvisoryProblem> {
    match document.value(id) {
        Value::Str(text) => Ok(text.clone()),
        Value::Int(number) => number
            .decimal()
            .map(|digits| PyText::from(digits.as_str()))
            .map_err(|_| Crash::ValueError.into()),
        Value::Float(number) => Ok(PyText::from(float_repr(*number).as_str())),
        Value::Null
        | Value::Bool(_)
        | Value::Bytes(_)
        | Value::Date(_)
        | Value::DateTime { .. }
        | Value::List(_)
        | Value::Dict(_)
        | Value::Set(_)
        | Value::Tuple(..) => Err(AdvisoryProblem::Refused),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advisory {
    pub name: String,
    pub announced: Option<Announced>,
    pub fixed_in: Vec<PyText>,
    pub exploited: Vec<PyStr>,
}

pub fn parse_advisory(name: &str, source: &str) -> Result<Advisory, AdvisoryProblem> {
    advisory_sort_key(name).map_err(|crash| {
        if crash == Crash::AdvisoryError {
            AdvisoryProblem::Refused
        } else {
            AdvisoryProblem::Crash(crash)
        }
    })?;
    let document = safe_load(source).map_err(|error| match error {
        YamlError::Refused => AdvisoryProblem::Refused,
        YamlError::Crash(crash) => AdvisoryProblem::Crash(crash),
    })?;
    let root = document.root().ok_or(AdvisoryProblem::Refused)?;
    if !matches!(document.value(root), Value::Dict(_)) {
        return Err(AdvisoryProblem::Refused);
    }
    let fixed_in = match document.get(root, "fixed_in").map(|id| document.value(id)) {
        Some(Value::List(entries)) if !entries.is_empty() => entries.clone(),
        _ => return Err(AdvisoryProblem::Refused),
    };
    let flaws = match document
        .get(root, "advisories")
        .map(|id| document.value(id))
    {
        Some(Value::Dict(pairs)) => pairs.clone(),
        _ => return Err(AdvisoryProblem::Refused),
    };
    let mut exploited = Vec::new();
    if let Some(summary) = document.get(root, "description")
        && !matches!(document.value(summary), Value::Null)
        && reports_exploitation(&text_of(&document, summary)?.to_text_replacing_surrogates())?
    {
        exploited.push(PyStr::from(name));
    }
    for (identifier, flaw) in flaws {
        if !matches!(document.value(flaw), Value::Dict(_)) {
            return Err(AdvisoryProblem::Refused);
        }
        if let Some(description) = document.get(flaw, "description")
            && !matches!(document.value(description), Value::Null)
            && reports_exploitation(
                &text_of(&document, description)?.to_text_replacing_surrogates(),
            )?
        {
            exploited.push(text_of(&document, identifier)?.to_pystr());
        }
    }
    let announced = announced_on(&document, document.get(root, "announced"));
    let fixed_in = fixed_in
        .into_iter()
        .map(|entry| text_of(&document, entry))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Advisory {
        name: name.to_owned(),
        announced,
        fixed_in,
        exploited,
    })
}

pub fn entry_fixes(
    entry: &str,
    line: ReleaseLine,
    version: &FirefoxVersion,
) -> Result<bool, Crash> {
    let normalised = normalise_spaces(entry);
    let Some((product, number)) = normalised.rsplit_once(' ') else {
        return Ok(false);
    };
    let numeric = !product.is_empty()
        && !number.is_empty()
        && number
            .split('.')
            .all(|part| !part.is_empty() && part.chars().all(is_decimal));
    if !numeric || product != line.product() {
        return Ok(false);
    }
    if number
        .split('.')
        .any(|part| part.chars().count() > INTEGER_DIGIT_LIMIT)
    {
        return Err(Crash::ValueError);
    }
    Ok(FirefoxVersion::parse(number).is_ok_and(|parsed| parsed == *version))
}

impl Advisory {
    pub fn fixes(&self, line: ReleaseLine, version: &FirefoxVersion) -> Result<bool, Crash> {
        for entry in &self.fixed_in {
            if entry_fixes(&entry.to_text_replacing_surrogates(), line, version)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::{advisory_file_url, html_unescape, reports_exploitation, without_ordinals};
    use crate::crash::Crash;

    #[test]
    fn exploitation_reports_follow_the_python_patterns() {
        assert_eq!(
            Ok(true),
            reports_exploitation("Attackers used this <b>in the  wild</b>.")
        );
        assert_eq!(
            Ok(false),
            reports_exploitation("We know of none exploited in the wild.")
        );
        assert_eq!(
            Ok(true),
            reports_exploitation("Not aware of any<br>in the wild")
        );
        assert_eq!(Ok(false), reports_exploitation("no reports in the wild"));
        assert_eq!(Ok(true), reports_exploitation("no reportss in the wild"));
        assert_eq!(Ok(false), reports_exploitation("in the wilderness"));
    }

    #[test]
    fn character_references_follow_html_unescape() {
        assert_eq!(Ok("\u{a0}the".to_owned()), html_unescape("&nbspthe"));
        assert_eq!(Ok("\u{ac}it;".to_owned()), html_unescape("&notit;"));
        assert_eq!(Ok("\u{20ac}".to_owned()), html_unescape("&#128;"));
        assert_eq!(Ok("\u{fffd}".to_owned()), html_unescape("&#xd800;"));
        assert_eq!(Ok("&#;".to_owned()), html_unescape("&#;"));
        assert_eq!(
            Err(Crash::ValueError),
            html_unescape(&format!("&#{};", "1".repeat(4301)))
        );
    }

    #[test]
    fn names_and_ordinals_follow_python() {
        assert_eq!(
            Ok("https://raw.githubusercontent.com/mozilla/foundation-security-advisories/main/announce/2024/mfsa2024-51.yml".to_owned()),
            advisory_file_url("mfsa2024-51")
        );
        assert_eq!(Err(Crash::AdvisoryError), advisory_file_url("mfsa24-51"));
        assert_eq!("October 4, 2024", without_ordinals("October 4th, 2024"));
        assert_eq!("October 4thx, 2024", without_ordinals("October 4thx, 2024"));
    }
}
