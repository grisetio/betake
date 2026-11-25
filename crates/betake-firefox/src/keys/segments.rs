use std::fmt;
use std::str::Chars;

use thiserror::Error;

use super::step::leaves_remainder;
use super::text::{decimal_digit, strip};

const NOON: u32 = 12;
const FRACTION_DIGITS: u32 = 3;
const MS_PER_SECOND: u32 = 1_000;
const MS_PER_MINUTE: u32 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SegmentedKind {
    Date,
    Time,
    DatetimeLocal,
}

impl SegmentedKind {
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        [Self::Date, Self::Time, Self::DatetimeLocal]
            .into_iter()
            .find(|kind| kind.name() == name)
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Time => "time",
            Self::DatetimeLocal => "datetime-local",
        }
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
        formatter.write_str(self.name())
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
    #[must_use]
    pub fn laid_out(name: &str) -> Option<Self> {
        [
            Self::Year,
            Self::Month,
            Self::Day,
            Self::Hour,
            Self::Minute,
            Self::Second,
            Self::DayPeriod,
        ]
        .into_iter()
        .find(|segment| segment.name() == name)
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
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
}

impl fmt::Display for Segment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum SegmentFault {
    #[error("the layout has a day period and the value has no hour")]
    HourMissing,
    #[error("the layout shows milliseconds and has no second field")]
    SecondMissing,
    #[error("the step is too large to divide by a minute or a second")]
    StepQuotient,
    #[error("the step is too large to count in milliseconds")]
    StepOverflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum SegmentError {
    #[error("a {0} input takes its value as {example}", example = .0.example())]
    Malformed(SegmentedKind),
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
    Layout,
    #[error(transparent)]
    Fault(#[from] SegmentFault),
}

const LIMITS: [(Segment, u32, u32); 7] = [
    (Segment::Year, 1, 9999),
    (Segment::Month, 1, 12),
    (Segment::Day, 1, 31),
    (Segment::Hour, 0, 23),
    (Segment::Minute, 0, 59),
    (Segment::Second, 0, 59),
    (Segment::Millisecond, 0, 999),
];

#[derive(Default)]
struct Stamp {
    year: Option<u32>,
    month: Option<u32>,
    day: Option<u32>,
    hour: Option<u32>,
    minute: Option<u32>,
    second: Option<u32>,
    millisecond: Option<u32>,
}

impl Stamp {
    fn parsed(kind: SegmentedKind, text: &str) -> Option<Self> {
        let mut stamp = Self::default();
        let mut reader = Reader(strip(text).chars());
        match kind {
            SegmentedKind::Date => stamp.read_date(&mut reader)?,
            SegmentedKind::Time => stamp.read_time(&mut reader)?,
            SegmentedKind::DatetimeLocal => {
                stamp.read_date(&mut reader)?;
                reader.one_of(&['T', ' '])?;
                stamp.read_time(&mut reader)?;
            }
        }
        reader.0.next().is_none().then_some(stamp)
    }

    fn read_date(&mut self, reader: &mut Reader<'_>) -> Option<()> {
        self.year = Some(reader.number(4)?);
        reader.one_of(&['-'])?;
        self.month = Some(reader.number(2)?);
        reader.one_of(&['-'])?;
        self.day = Some(reader.number(2)?);
        Some(())
    }

    fn read_time(&mut self, reader: &mut Reader<'_>) -> Option<()> {
        self.hour = Some(reader.number(2)?);
        reader.one_of(&[':'])?;
        self.minute = Some(reader.number(2)?);
        if reader.one_of(&[':']).is_some() {
            self.second = Some(reader.number(2)?);
            if reader.one_of(&['.']).is_some() {
                self.millisecond = Some(reader.fraction()?);
            }
        }
        Some(())
    }

    const fn part(&self, segment: Segment) -> Option<u32> {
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

    fn milliseconds_past_the_minute(&self) -> u32 {
        self.second.unwrap_or(0) * MS_PER_SECOND + self.millisecond.unwrap_or(0)
    }
}

struct Reader<'a>(Chars<'a>);

impl Reader<'_> {
    fn digit(&mut self) -> Option<u32> {
        let mut ahead = self.0.clone();
        let digit = decimal_digit(ahead.next()?)?;
        self.0 = ahead;
        Some(digit)
    }

    fn number(&mut self, width: u32) -> Option<u32> {
        (0..width).try_fold(0, |number, _| Some(number * 10 + self.digit()?))
    }

    fn fraction(&mut self) -> Option<u32> {
        let mut number = self.digit()?;
        let mut width = 1;
        while width < FRACTION_DIGITS
            && let Some(digit) = self.digit()
        {
            number = number * 10 + digit;
            width += 1;
        }
        Some(number * 10_u32.pow(FRACTION_DIGITS - width))
    }

    fn one_of(&mut self, wanted: &[char]) -> Option<()> {
        let mut ahead = self.0.clone();
        let found = wanted.contains(&ahead.next()?);
        found.then(|| self.0 = ahead)
    }
}

pub fn segment_keys(
    kind: SegmentedKind,
    text: &str,
    segments: &[Segment],
) -> Result<String, SegmentError> {
    let stamp = Stamp::parsed(kind, text).ok_or(SegmentError::Malformed(kind))?;
    for (segment, low, high) in LIMITS {
        if let Some(value) = stamp.part(segment)
            && !(low..=high).contains(&value)
        {
            return Err(SegmentError::OutOfRange {
                segment,
                value,
                low,
                high,
            });
        }
    }
    for segment in [Segment::Second, Segment::Millisecond] {
        let given = stamp.part(segment).is_some_and(|value| value != 0);
        if given && !segments.contains(&segment) {
            return Err(SegmentError::NoField { kind, segment });
        }
    }
    let mut keys = String::new();
    for segment in segments {
        keys.push_str(&segment_key(*segment, &stamp, segments)?);
    }
    Ok(keys)
}

fn segment_key(
    segment: Segment,
    stamp: &Stamp,
    segments: &[Segment],
) -> Result<String, SegmentFault> {
    let position = |wanted: Segment| segments.iter().position(|other| *other == wanted);
    let period = position(Segment::DayPeriod);
    let hour = || stamp.hour.ok_or(SegmentFault::HourMissing);
    let padded = |width: usize| format!("{:0width$}", stamp.part(segment).unwrap_or(0));
    Ok(match (segment, period) {
        (Segment::DayPeriod, _) => if hour()? < NOON { "a" } else { "p" }.to_owned(),
        (Segment::Hour, Some(period)) => match hour()? {
            0 if Some(period) < position(Segment::Hour) => "00".to_owned(),
            0 => NOON.to_string(),
            hour if hour <= NOON => format!("{hour:02}"),
            hour => format!("{:02}", hour - NOON),
        },
        (Segment::Year, _) => padded(4),
        (Segment::Millisecond, _) => padded(3),
        (Segment::Month | Segment::Day | Segment::Minute | Segment::Second, _)
        | (Segment::Hour, None) => padded(2),
    })
}

#[derive(Clone, PartialEq, Eq)]
pub struct SegmentFacts {
    pub kind: SegmentedKind,
    pub value: String,
    pub minimum: Option<String>,
    pub default: Option<String>,
    pub step: Option<String>,
    pub minutes: Vec<Segment>,
    pub seconds: Vec<Segment>,
}

impl std::fmt::Debug for SegmentFacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SegmentFacts")
            .field("kind", &self.kind)
            .field("minutes", &self.minutes)
            .field("seconds", &self.seconds)
            .finish_non_exhaustive()
    }
}

impl SegmentFacts {
    pub fn segments(&self) -> Result<Vec<Segment>, SegmentError> {
        let order = match self.kind {
            SegmentedKind::Date => self.minutes.clone(),
            SegmentedKind::Time | SegmentedKind::DatetimeLocal => {
                if self.shows(Segment::Second, MS_PER_MINUTE)? {
                    let mut order = self.seconds.clone();
                    if self.shows(Segment::Millisecond, MS_PER_SECOND)? {
                        let second = order
                            .iter()
                            .position(|segment| *segment == Segment::Second)
                            .ok_or(SegmentFault::SecondMissing)?;
                        order.insert(second + 1, Segment::Millisecond);
                    }
                    order
                } else {
                    self.minutes.clone()
                }
            }
        };
        if self
            .kind
            .required()
            .iter()
            .all(|segment| order.contains(segment))
        {
            Ok(order)
        } else {
            Err(SegmentError::Layout)
        }
    }

    fn shows(&self, segment: Segment, unit: u32) -> Result<bool, SegmentFault> {
        let parsed = |text: &str| Stamp::parsed(self.kind, text);
        if parsed(&self.value).is_some_and(|stamp| stamp.part(segment).is_some()) {
            return Ok(true);
        }
        let base = [&self.minimum, &self.default]
            .into_iter()
            .flatten()
            .find_map(|text| parsed(text));
        if base.is_some_and(|stamp| stamp.milliseconds_past_the_minute() % unit != 0) {
            return Ok(true);
        }
        leaves_remainder(self.step.as_deref(), u128::from(unit))
    }
}
