use std::fmt;

use betake_protocol::{Object, Value};
use thiserror::Error;

use crate::date_step::StepMs;
use crate::error_code::ErrorCode;
use crate::python_text;

const NOON: u32 = 12;
const MS_PER_MINUTE: u64 = 60_000;
const MS_PER_SECOND: u64 = 1_000;
const FRACTION_DIGITS: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SegmentedKind {
    Date,
    Time,
    DatetimeLocal,
}

impl SegmentedKind {
    pub const ALL: [Self; 3] = [Self::Date, Self::Time, Self::DatetimeLocal];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Time => "time",
            Self::DatetimeLocal => "datetime-local",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    const fn example(self) -> &'static str {
        match self {
            Self::Date => "2026-11-02",
            Self::Time => "14:30",
            Self::DatetimeLocal => "2026-11-02T14:30",
        }
    }

    const fn required(self) -> &'static [Segment] {
        match self {
            Self::Date => &[Segment::Year, Segment::Month, Segment::Day],
            Self::Time => &[Segment::Hour, Segment::Minute],
            Self::DatetimeLocal => &[
                Segment::Year,
                Segment::Month,
                Segment::Day,
                Segment::Hour,
                Segment::Minute,
            ],
        }
    }
}

impl fmt::Display for SegmentedKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Segment {
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    Millisecond,
    DayPeriod,
}

impl Segment {
    pub const ALL: [Self; 8] = [
        Self::Year,
        Self::Month,
        Self::Day,
        Self::Hour,
        Self::Minute,
        Self::Second,
        Self::Millisecond,
        Self::DayPeriod,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Year => "year",
            Self::Month => "month",
            Self::Day => "day",
            Self::Hour => "hour",
            Self::Minute => "minute",
            Self::Second => "second",
            Self::Millisecond => "millisecond",
            Self::DayPeriod => "dayPeriod",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|segment| segment.as_str() == text)
    }

    fn laid_out(name: &str) -> Option<Self> {
        Self::parse(name).filter(|&segment| segment != Self::Millisecond)
    }
}

impl fmt::Display for Segment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DateKeyError {
    #[error("a {kind} input takes its value as {}", kind.example())]
    Malformed { kind: SegmentedKind },
    #[error("the {segment} {value} is outside {low} to {high}")]
    OutOfRange {
        segment: Segment,
        value: u32,
        low: u32,
        high: u32,
    },
    #[error("the {kind} input has no {segment} field; leave {segment}s out")]
    NoField {
        kind: SegmentedKind,
        segment: Segment,
    },
    #[error("the browser did not lay out the input's date and time fields")]
    NotLaidOut,
}

impl DateKeyError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Malformed { .. }
            | Self::OutOfRange { .. }
            | Self::NoField { .. }
            | Self::NotLaidOut => ErrorCode::InvalidTarget,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentFacts {
    kind: SegmentedKind,
    value: String,
    minimum: Option<String>,
    default: Option<String>,
    step: Option<String>,
    minutes: Vec<Segment>,
    seconds: Vec<Segment>,
}

impl SegmentFacts {
    pub fn of(reply: &Value) -> Result<Option<Self>, DateKeyError> {
        let reply = match reply {
            Value::Null => return Ok(None),
            Value::Object(reply) => reply,
            Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_) => return Err(DateKeyError::NotLaidOut),
        };
        let kind = text(reply, "type")
            .as_deref()
            .and_then(SegmentedKind::parse)
            .ok_or(DateKeyError::NotLaidOut)?;
        Ok(Some(Self {
            kind,
            value: text(reply, "value").ok_or(DateKeyError::NotLaidOut)?,
            minimum: optional_text(reply, "min")?,
            default: optional_text(reply, "defaultValue")?,
            step: optional_text(reply, "step")?,
            minutes: order(reply, "minutes")?,
            seconds: order(reply, "seconds")?,
        }))
    }

    pub const fn kind(&self) -> SegmentedKind {
        self.kind
    }

    pub fn segments(&self) -> Result<Vec<Segment>, DateKeyError> {
        let order = match self.kind {
            SegmentedKind::Date => self.minutes.clone(),
            SegmentedKind::Time | SegmentedKind::DatetimeLocal
                if self.shows(Segment::Second, MS_PER_MINUTE) =>
            {
                let mut order = self.seconds.clone();
                if self.shows(Segment::Millisecond, MS_PER_SECOND) {
                    let second = order
                        .iter()
                        .position(|&segment| segment == Segment::Second)
                        .ok_or(DateKeyError::NotLaidOut)?;
                    order.insert(second + 1, Segment::Millisecond);
                }
                order
            }
            SegmentedKind::Time | SegmentedKind::DatetimeLocal => self.minutes.clone(),
        };
        if self
            .kind
            .required()
            .iter()
            .all(|segment| order.contains(segment))
        {
            Ok(order)
        } else {
            Err(DateKeyError::NotLaidOut)
        }
    }

    fn shows(&self, segment: Segment, unit: u64) -> bool {
        if self
            .time_parts(Some(&self.value))
            .is_some_and(|parts| parts.get(segment).is_some())
        {
            return true;
        }
        let base = [self.minimum.as_deref(), self.default.as_deref()]
            .into_iter()
            .find_map(|text| self.time_parts(text));
        if base.is_some_and(|parts| parts.milliseconds() % unit != 0) {
            return true;
        }
        StepMs::of(self.step.as_deref()).is_off(unit)
    }

    fn time_parts(&self, text: Option<&str>) -> Option<Parts> {
        match self.kind {
            SegmentedKind::Date => None,
            SegmentedKind::Time | SegmentedKind::DatetimeLocal => Parts::parse(self.kind, text?),
        }
    }
}

fn text(reply: &Object, key: &str) -> Option<String> {
    match reply.get(key) {
        Some(Value::String(text)) => Some(text.to_string()),
        Some(_) | None => None,
    }
}

fn optional_text(reply: &Object, key: &str) -> Result<Option<String>, DateKeyError> {
    match reply.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.to_string())),
        Some(_) => Err(DateKeyError::NotLaidOut),
    }
}

fn order(reply: &Object, key: &str) -> Result<Vec<Segment>, DateKeyError> {
    let Some(Value::Array(parts)) = reply.get(key) else {
        return Err(DateKeyError::NotLaidOut);
    };
    let names = parts
        .iter()
        .map(|part| match part {
            Value::String(name) => Ok(name.to_string()),
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Array(_)
            | Value::Object(_) => Err(DateKeyError::NotLaidOut),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(names
        .iter()
        .filter_map(|name| Segment::laid_out(name))
        .collect())
}

pub fn segment_keys(
    kind: SegmentedKind,
    text: &str,
    segments: &[Segment],
) -> Result<String, DateKeyError> {
    let parts = Parts::parse(kind, text).ok_or(DateKeyError::Malformed { kind })?;
    for segment in Segment::ALL {
        let Some(value) = parts.get(segment) else {
            continue;
        };
        if let Some((low, high)) = limits(segment)
            && !(low..=high).contains(&value)
        {
            return Err(DateKeyError::OutOfRange {
                segment,
                value,
                low,
                high,
            });
        }
    }
    for segment in [Segment::Second, Segment::Millisecond] {
        if parts.get(segment).is_some_and(|value| value != 0) && !segments.contains(&segment) {
            return Err(DateKeyError::NoField { kind, segment });
        }
    }
    Ok(segments
        .iter()
        .map(|&segment| key(segment, &parts, segments))
        .collect())
}

const fn limits(segment: Segment) -> Option<(u32, u32)> {
    match segment {
        Segment::Year => Some((1, 9999)),
        Segment::Month => Some((1, 12)),
        Segment::Day => Some((1, 31)),
        Segment::Hour => Some((0, 23)),
        Segment::Minute | Segment::Second => Some((0, 59)),
        Segment::Millisecond => Some((0, 999)),
        Segment::DayPeriod => None,
    }
}

fn key(segment: Segment, parts: &Parts, segments: &[Segment]) -> String {
    let hour = parts.hour.unwrap_or(0);
    let width = match segment {
        Segment::DayPeriod => return String::from(if hour < NOON { "a" } else { "p" }),
        Segment::Hour if segments.contains(&Segment::DayPeriod) => {
            return twelve_hour(hour, segments);
        }
        Segment::Year => 4,
        Segment::Millisecond => 3,
        Segment::Month | Segment::Day | Segment::Hour | Segment::Minute | Segment::Second => 2,
    };
    format!("{:0width$}", parts.get(segment).unwrap_or(0))
}

fn twelve_hour(hour: u32, segments: &[Segment]) -> String {
    if hour == 0 {
        let position = |wanted| segments.iter().position(|&segment| segment == wanted);
        let period_first = position(Segment::DayPeriod) < position(Segment::Hour);
        return String::from(if period_first { "00" } else { "12" });
    }
    format!("{:02}", if hour <= NOON { hour } else { hour - NOON })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Parts {
    year: Option<u32>,
    month: Option<u32>,
    day: Option<u32>,
    hour: Option<u32>,
    minute: Option<u32>,
    second: Option<u32>,
    millisecond: Option<u32>,
}

impl Parts {
    fn parse(kind: SegmentedKind, text: &str) -> Option<Self> {
        let mut cursor = Cursor(python_text::strip(text).chars().peekable());
        let mut parts = Self::default();
        match kind {
            SegmentedKind::Date => cursor.date(&mut parts)?,
            SegmentedKind::Time => cursor.time(&mut parts)?,
            SegmentedKind::DatetimeLocal => {
                cursor.date(&mut parts)?;
                cursor.one_of(&['T', ' '])?;
                cursor.time(&mut parts)?;
            }
        }
        cursor.0.next().is_none().then_some(parts)
    }

    const fn get(&self, segment: Segment) -> Option<u32> {
        match segment {
            Segment::Year => self.year,
            Segment::Month => self.month,
            Segment::Day => self.day,
            Segment::Hour => self.hour,
            Segment::Minute => self.minute,
            Segment::Second => self.second,
            Segment::Millisecond => self.millisecond,
            Segment::DayPeriod => None,
        }
    }

    fn milliseconds(&self) -> u64 {
        u64::from(self.second.unwrap_or(0)) * MS_PER_SECOND
            + u64::from(self.millisecond.unwrap_or(0))
    }
}

struct Cursor<'a>(std::iter::Peekable<std::str::Chars<'a>>);

impl Cursor<'_> {
    fn date(&mut self, parts: &mut Parts) -> Option<()> {
        parts.year = Some(self.digits(4)?);
        self.one_of(&['-'])?;
        parts.month = Some(self.digits(2)?);
        self.one_of(&['-'])?;
        parts.day = Some(self.digits(2)?);
        Some(())
    }

    fn time(&mut self, parts: &mut Parts) -> Option<()> {
        parts.hour = Some(self.digits(2)?);
        self.one_of(&[':'])?;
        parts.minute = Some(self.digits(2)?);
        if self.0.next_if_eq(&':').is_some() {
            parts.second = Some(self.digits(2)?);
            if self.0.next_if_eq(&'.').is_some() {
                parts.millisecond = Some(self.fraction()?);
            }
        }
        Some(())
    }

    fn one_of(&mut self, allowed: &[char]) -> Option<()> {
        self.0
            .next_if(|character| allowed.contains(character))
            .map(drop)
    }

    fn digit(&mut self) -> Option<u32> {
        let digit = self
            .0
            .peek()
            .copied()
            .and_then(python_text::decimal_digit)?;
        self.0.next();
        Some(u32::from(digit))
    }

    fn digits(&mut self, count: usize) -> Option<u32> {
        (0..count).try_fold(0, |value, _| Some(value * 10 + self.digit()?))
    }

    fn fraction(&mut self) -> Option<u32> {
        let mut value = self.digit()?;
        let mut taken = 1;
        while taken < FRACTION_DIGITS
            && let Some(digit) = self.digit()
        {
            value = value * 10 + digit;
            taken += 1;
        }
        Some(value * 10_u32.pow(FRACTION_DIGITS - taken))
    }
}
