use std::cmp::Ordering;
use std::fmt;

use crate::pyjson::PyStr;

const MICROS_PER_SECOND: i64 = 1_000_000;
const MICROS_PER_DAY: i64 = 86_400 * MICROS_PER_SECOND;
const MAX_OFFSET_MICROS: i64 = MICROS_PER_DAY;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let year_of_era = shifted - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

impl Date {
    pub fn new(year: i64, month: i64, day: i64) -> Option<Self> {
        if !(1..=9999).contains(&year)
            || !(1..=12).contains(&month)
            || day < 1
            || day > days_in_month(year, month)
        {
            return None;
        }
        Some(Self {
            year: u16::try_from(year).ok()?,
            month: u8::try_from(month).ok()?,
            day: u8::try_from(day).ok()?,
        })
    }

    pub fn year(self) -> i64 {
        i64::from(self.year)
    }

    fn days(self) -> i64 {
        days_from_civil(
            i64::from(self.year),
            i64::from(self.month),
            i64::from(self.day),
        )
    }

    fn from_days(days: i64) -> Option<Self> {
        let (year, month, day) = civil_from_days(days);
        Self::new(year, month, day)
    }

    pub fn add_days(self, days: i64) -> Option<Self> {
        Self::from_days(self.days().checked_add(days)?)
    }

    pub fn days_since(self, earlier: Self) -> i64 {
        self.days() - earlier.days()
    }

    pub fn weekday(self) -> i64 {
        (self.days() - days_from_civil(1970, 1, 1) + 3).rem_euclid(7)
    }

    pub fn midnight_utc(self) -> Instant {
        Instant {
            local: self.days() * MICROS_PER_DAY,
            offset: 0,
        }
    }

    pub fn isoformat(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    pub fn from_isoformat(text: &PyStr) -> Option<Self> {
        let source = text.to_utf8()?;
        let bytes = source.as_bytes();
        if !matches!(bytes.len(), 7 | 8 | 10) {
            return None;
        }
        let (year, month, day) = parse_date(&Bytes(bytes), bytes.len())?;
        Self::new(year, month, day)
    }
}

impl fmt::Display for Date {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.isoformat())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Instant {
    local: i64,
    offset: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Span(i64);

impl Span {
    pub const ZERO: Self = Self(0);

    pub const fn days(days: i64) -> Self {
        Self(days * MICROS_PER_DAY)
    }

    pub const fn hours(hours: i64) -> Self {
        Self(hours * 3600 * MICROS_PER_SECOND)
    }

    pub fn micros(self) -> i64 {
        self.0
    }

    pub fn total_seconds(self) -> f64 {
        let sign = if self.0 < 0 { "-" } else { "" };
        let magnitude = self.0.unsigned_abs();
        let micros_per_second = MICROS_PER_SECOND.unsigned_abs();
        format!(
            "{sign}{}.{:06}",
            magnitude / micros_per_second,
            magnitude % micros_per_second
        )
        .parse()
        .unwrap_or(f64::NAN)
    }
}

impl std::ops::Sub for Span {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self(self.0 - other.0)
    }
}

impl std::ops::Add for Span {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(self.0 + other.0)
    }
}

impl Instant {
    pub fn from_unix_micros(micros: i64) -> Self {
        Self {
            local: days_from_civil(1970, 1, 1) * MICROS_PER_DAY + micros,
            offset: 0,
        }
    }

    fn utc(self) -> i64 {
        self.local - self.offset
    }

    pub fn since(self, earlier: Self) -> Span {
        Span(self.utc() - earlier.utc())
    }

    pub fn minus(self, span: Span) -> Option<Self> {
        let moved = Self {
            local: self.local.checked_sub(span.0)?,
            offset: self.offset,
        };
        moved.local_date().map(|_| moved)
    }

    pub fn local_date(self) -> Option<Date> {
        Date::from_days(self.local.div_euclid(MICROS_PER_DAY))
    }

    pub fn isoformat(self) -> String {
        format!(
            "{}{}",
            local_isoformat(self.local),
            offset_isoformat(self.offset)
        )
    }
}

#[cfg(feature = "fetch")]
pub(crate) fn local_micros(date: Date, hour: i64, minute: i64, second: i64, micro: i64) -> i64 {
    date.days() * MICROS_PER_DAY + ((hour * 60 + minute) * 60 + second) * MICROS_PER_SECOND + micro
}

pub(crate) fn local_isoformat(local: i64) -> String {
    let date =
        Date::from_days(local.div_euclid(MICROS_PER_DAY)).map_or_else(String::new, Date::isoformat);
    let within = local.rem_euclid(MICROS_PER_DAY);
    let seconds = within / MICROS_PER_SECOND;
    let micros = within % MICROS_PER_SECOND;
    let mut text = format!(
        "{date}T{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    );
    if micros != 0 {
        text.push_str(&format!(".{micros:06}"));
    }
    text
}

pub(crate) fn offset_isoformat(offset: i64) -> String {
    let sign = if offset < 0 { '-' } else { '+' };
    let magnitude = offset.abs();
    let seconds = magnitude / MICROS_PER_SECOND;
    let micros = magnitude % MICROS_PER_SECOND;
    let mut text = format!("{sign}{:02}:{:02}", seconds / 3600, seconds / 60 % 60);
    if seconds % 60 != 0 || micros != 0 {
        text.push_str(&format!(":{:02}", seconds % 60));
        if micros != 0 {
            text.push_str(&format!(".{micros:06}"));
        }
    }
    text
}

#[cfg(feature = "fetch")]
pub(crate) const MAX_OFFSET: i64 = MAX_OFFSET_MICROS;

impl PartialEq for Instant {
    fn eq(&self, other: &Self) -> bool {
        self.utc() == other.utc()
    }
}

impl Eq for Instant {}

impl PartialOrd for Instant {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Instant {
    fn cmp(&self, other: &Self) -> Ordering {
        self.utc().cmp(&other.utc())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParsedInstant {
    Aware(InstantText),
    Naive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstantText(Instant);

impl InstantText {
    pub fn instant(self) -> Instant {
        self.0
    }
}

struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn at(&self, index: usize) -> u8 {
        self.0.get(index).copied().unwrap_or(0)
    }

    fn digits(&self, start: usize, count: usize) -> Option<(i64, usize)> {
        let mut value = 0;
        for index in start..start + count {
            let byte = self.at(index);
            if !byte.is_ascii_digit() {
                return None;
            }
            value = value * 10 + i64::from(byte - b'0');
        }
        Some((value, start + count))
    }
}

fn iso_week_to_date(year: i64, week: i64, day: i64) -> Option<(i64, i64, i64)> {
    if !(1..=9999).contains(&year) {
        return None;
    }
    let first_day = days_from_civil(year, 1, 1);
    let first_weekday = (first_day + 2).rem_euclid(7);
    if week <= 0 || week >= 53 {
        let long_year = week == 53 && (first_weekday == 3 || (first_weekday == 2 && is_leap(year)));
        if !long_year {
            return None;
        }
    }
    if !(1..=7).contains(&day) {
        return None;
    }
    let mut week_one_monday = first_day - first_weekday;
    if first_weekday > 3 {
        week_one_monday += 7;
    }
    Some(civil_from_days(week_one_monday + (week - 1) * 7 + day - 1))
}

fn parse_date(text: &Bytes<'_>, length: usize) -> Option<(i64, i64, i64)> {
    let (year, mut position) = text.digits(0, 4)?;
    let separated = text.at(position) == b'-';
    if separated {
        position += 1;
    }
    if text.at(position) == b'W' {
        let (week, after_week) = text.digits(position + 1, 2)?;
        position = after_week;
        let day = if position < length {
            if separated {
                if text.at(position) != b'-' {
                    return None;
                }
                position += 1;
            }
            text.digits(position, 1)?.0
        } else {
            1
        };
        return iso_week_to_date(year, week, day);
    }
    let (month, after_month) = text.digits(position, 2)?;
    position = after_month;
    if separated {
        if text.at(position) != b'-' {
            return None;
        }
        position += 1;
    }
    let (day, _) = text.digits(position, 2)?;
    Some((year, month, day))
}

fn separator_location(text: &Bytes<'_>, length: usize) -> Option<usize> {
    if length == 7 {
        return Some(7);
    }
    if text.at(4) == b'-' {
        if text.at(5) == b'W' {
            if length < 8 {
                return None;
            }
            if length > 8 && text.at(8) == b'-' {
                if length == 9 {
                    return None;
                }
                if length > 10 && text.at(10).is_ascii_digit() {
                    return Some(8);
                }
                return Some(10);
            }
            return Some(8);
        }
        return Some(10);
    }
    if text.at(4) == b'W' {
        let mut index = 7;
        while index < length && text.at(index).is_ascii_digit() {
            index += 1;
        }
        if index < 9 {
            return Some(index);
        }
        return Some(if index % 2 == 0 { 7 } else { 8 });
    }
    Some(8)
}

#[derive(Default)]
struct Clock {
    hour: i64,
    minute: i64,
    second: i64,
    micro: i64,
}

enum ClockEnd {
    AtEnd,
    More,
}

fn parse_clock(text: &Bytes<'_>, start: usize, end: usize) -> Option<(Clock, ClockEnd)> {
    let mut values = [0_i64; 3];
    let mut position = start;
    let mut separated = true;
    for (index, slot) in values.iter_mut().enumerate() {
        let (value, after) = text.digits(position, 2)?;
        *slot = value;
        let next = text.at(after);
        position = after + 1;
        if index == 0 {
            separated = next == b':';
        }
        if position >= end {
            let [hour, minute, second] = values;
            let clock = Clock {
                hour,
                minute,
                second,
                micro: 0,
            };
            return Some((
                clock,
                if next == 0 {
                    ClockEnd::AtEnd
                } else {
                    ClockEnd::More
                },
            ));
        }
        if separated && next == b':' {
            continue;
        }
        if next == b'.' || next == b',' {
            break;
        }
        if separated {
            return None;
        }
        position -= 1;
    }
    let remaining = end - position;
    let count = remaining.min(6);
    let (mut micro, mut after) = text.digits(position, count)?;
    for _ in count..6 {
        micro *= 10;
    }
    while text.at(after).is_ascii_digit() {
        after += 1;
    }
    let [hour, minute, second] = values;
    let clock = Clock {
        hour,
        minute,
        second,
        micro,
    };
    Some((
        clock,
        if text.at(after) == 0 {
            ClockEnd::AtEnd
        } else {
            ClockEnd::More
        },
    ))
}

enum Zone {
    Naive,
    Offset(i64, i64),
}

fn parse_time(text: &Bytes<'_>, start: usize, end: usize) -> Option<(Clock, Zone)> {
    if start >= end {
        return None;
    }
    let zone_at = (start..end)
        .find(|&index| matches!(text.at(index), b'Z' | b'+' | b'-'))
        .unwrap_or(end);
    let (clock, ending) = parse_clock(text, start, zone_at)?;
    if zone_at == end {
        return match ending {
            ClockEnd::More => None,
            ClockEnd::AtEnd => Some((clock, Zone::Naive)),
        };
    }
    if text.at(zone_at) == b'Z' {
        return (text.at(zone_at + 1) == 0).then_some((clock, Zone::Offset(0, 0)));
    }
    let sign = if text.at(zone_at) == b'-' { -1 } else { 1 };
    let (offset, ending) = parse_clock(text, zone_at + 1, end)?;
    match ending {
        ClockEnd::More => None,
        ClockEnd::AtEnd => Some((
            clock,
            Zone::Offset(
                sign * (offset.hour * 3600 + offset.minute * 60 + offset.second),
                sign * offset.micro,
            ),
        )),
    }
}

const NOT_ASCII: u8 = 0x80;

fn character_bytes(text: &PyStr) -> Vec<u8> {
    char::decode_utf16(text.units().iter().copied())
        .map(|decoded| match decoded {
            Ok(character) if character.is_ascii() => u8::try_from(character).unwrap_or(NOT_ASCII),
            Ok(_) | Err(_) => NOT_ASCII,
        })
        .collect()
}

impl Instant {
    pub fn from_isoformat(text: &PyStr) -> Option<ParsedInstant> {
        let source = character_bytes(text);
        if source.len() < 7 {
            return None;
        }
        let bytes = Bytes(&source);
        let length = source.len();
        let separator = separator_location(&bytes, length);
        let (year, month, day) = parse_date(&bytes, separator.unwrap_or(usize::MAX))?;
        let (clock, zone) = match separator {
            Some(at) if length > at => parse_time(&bytes, at + 1, length)?,
            Some(_) | None => (Clock::default(), Zone::Naive),
        };
        let date = Date::new(year, month, day)?;
        if !(0..24).contains(&clock.hour)
            || !(0..60).contains(&clock.minute)
            || !(0..60).contains(&clock.second)
        {
            return None;
        }
        let local = date.days() * MICROS_PER_DAY
            + ((clock.hour * 60 + clock.minute) * 60 + clock.second) * MICROS_PER_SECOND
            + clock.micro;
        match zone {
            Zone::Naive => Some(ParsedInstant::Naive),
            Zone::Offset(seconds, micros) => {
                let offset = if seconds == 0 {
                    0
                } else {
                    seconds * MICROS_PER_SECOND + micros
                };
                if offset.abs() >= MAX_OFFSET_MICROS {
                    return None;
                }
                Some(ParsedInstant::Aware(InstantText(Self { local, offset })))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Date, Instant, ParsedInstant, Span};
    use crate::pyjson::PyStr;

    fn instant(text: &str) -> Instant {
        match Instant::from_isoformat(&PyStr::from(text)) {
            Some(ParsedInstant::Aware(parsed)) => parsed.instant(),
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn dates_count_days_and_weekdays_like_python() {
        let monday = Date::new(2026, 6, 15).unwrap();
        let sunday = Date::new(2026, 6, 21).unwrap();
        assert_eq!(0, monday.weekday());
        assert_eq!(6, sunday.weekday());
        assert_eq!(6, sunday.days_since(monday));
        assert_eq!(-6, monday.days_since(sunday));
    }

    #[test]
    fn instants_keep_their_offset_when_written() {
        assert_eq!(
            "2026-10-27T05:30:00.500000+05:30",
            instant("2026-10-27T05:30:00.5+05:30").isoformat()
        );
        assert_eq!(
            "2026-10-27T00:00:00+00:00",
            instant("2026-10-27T00:00:00Z").isoformat()
        );
        assert_eq!(
            instant("2026-10-27T05:30:00+05:30"),
            instant("2026-10-27T00:00:00+00:00")
        );
    }

    #[test]
    fn dates_follow_the_c_parser() {
        let parse = |text: &str| Date::from_isoformat(&PyStr::from(text)).map(Date::isoformat);
        assert_eq!(Some("2026-10-27".to_owned()), parse("20261027"));
        assert_eq!(Some("2026-10-27".to_owned()), parse("2026-W44-2"));
        assert_eq!(None, parse("2026-02-30"));
        assert_eq!(None, parse("2026-10-2"));
    }

    #[test]
    fn spans_convert_to_seconds_exactly() {
        assert!((Span::days(1).total_seconds() - 86_400.0).abs() < f64::EPSILON);
        assert!((Span(-1_500_000).total_seconds() + 1.5).abs() < f64::EPSILON);
    }
}
