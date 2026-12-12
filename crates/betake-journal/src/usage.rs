use crate::cell::{Cell, Value};
use crate::error::Invalid;
use crate::lists::ERROR_CODES;
use crate::text::{
    NonNegative, Operation, RecoveryTag, SkillHash, TabPseudonym, is_short_digest, python_digit,
};
use crate::time::Day;
use crate::vocabulary::{
    Answer, CommandKind, CountBucket, EventOutcome, GapBucket, ResultFlag, UsageTable, ValueKind,
    listed,
};

pub const MAX_DAILY_COUNT: i64 = 100_000_000;
pub const UNKNOWN_VALUE: &str = "unknown";
pub const LOOPBACK_SITE: &str = "<loopback>";
pub const PRIVATE_SITE: &str = "<private>";
const MAX_USAGE_SITE_LENGTH: usize = 253;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reference {
    pub origin: Operation,
    pub age: NonNegative,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResultFlags(Vec<ResultFlag>);

impl ResultFlags {
    pub fn new(flags: &[ResultFlag]) -> Result<ResultFlags, Invalid> {
        if flags.contains(&ResultFlag::LateDownload) {
            return Err(Invalid::ResultFlags);
        }
        let mut flags = flags.to_vec();
        flags.sort_by_key(|flag| flag.as_str());
        flags.dedup();
        Ok(ResultFlags(flags))
    }

    #[must_use]
    pub fn as_slice(&self) -> &[ResultFlag] {
        &self.0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hint(Vec<RecoveryTag>);

impl Hint {
    pub fn new(tags: Vec<RecoveryTag>) -> Result<Hint, Invalid> {
        let unique = tags
            .iter()
            .enumerate()
            .all(|(index, tag)| !tags.iter().take(index).any(|earlier| earlier == tag));
        if unique {
            Ok(Hint(tags))
        } else {
            Err(Invalid::Hint)
        }
    }

    #[must_use]
    pub fn as_slice(&self) -> &[RecoveryTag] {
        &self.0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RequestUsage {
    pub tab: Option<TabPseudonym>,
    pub reference: Option<Reference>,
    pub flags: ResultFlags,
    pub late_download_after: Vec<Option<Operation>>,
    pub hint: Hint,
    pub followed_hint: Option<bool>,
    pub gap_ms: Option<NonNegative>,
    pub stderr_discarded: Option<bool>,
    pub skill_hash: Option<SkillHash>,
}

pub(crate) const USAGE_COLUMNS: [&str; 10] = [
    "usage_tab",
    "ref_origin",
    "ref_age",
    "result_flags",
    "late_download_after",
    "hint_tags",
    "hint_followed",
    "gap_ms",
    "stderr_discarded",
    "skill_hash",
];

fn joined<T>(items: &[T], text: impl Fn(&T) -> &str) -> String {
    items.iter().map(text).collect::<Vec<_>>().join(",")
}

fn non_empty(text: String) -> Option<Value> {
    (!text.is_empty()).then_some(Value::Text(text))
}

impl RequestUsage {
    pub(crate) fn columns(&self) -> [Option<Value>; 10] {
        let flag = |value: Option<bool>| value.map(|value| Value::Integer(i64::from(value)));
        [
            self.tab
                .as_ref()
                .map(|tab| Value::Text(tab.as_str().to_owned())),
            self.reference
                .map(|reference| Value::Text(reference.origin.as_str().to_owned())),
            self.reference
                .map(|reference| Value::Integer(reference.age.get())),
            non_empty(joined(self.flags.as_slice(), |flag| flag.as_str())),
            (!self.late_download_after.is_empty()).then(|| {
                Value::Text(joined(&self.late_download_after, |action| {
                    action.map_or("", Operation::as_str)
                }))
            }),
            non_empty(joined(self.hint.as_slice(), |tag| tag.as_str())),
            flag(self.followed_hint),
            self.gap_ms.map(|gap| Value::Integer(gap.get())),
            flag(self.stderr_discarded),
            self.skill_hash
                .as_ref()
                .map(|hash| Value::Text(hash.as_str().to_owned())),
        ]
    }

    pub(crate) fn from_cells(cells: [&Cell; 10]) -> Result<Option<RequestUsage>, Invalid> {
        if cells.iter().all(|cell| cell.is_null()) {
            return Ok(None);
        }
        let [
            tab,
            origin,
            age,
            flags,
            late,
            hint,
            followed,
            gap,
            stderr,
            skill,
        ] = cells;
        let text = |cell: &Cell| cell.text().map(str::to_owned).ok_or(Invalid::Tab);
        let flag = |cell: &Cell| match cell {
            Cell::Null => Ok(None),
            Cell::Integer(0) => Ok(Some(false)),
            Cell::Integer(1) => Ok(Some(true)),
            Cell::Integer(_) | Cell::Real(_) | Cell::Text(_) | Cell::Blob(_) => {
                Err(Invalid::Undeclared("usage flag"))
            }
        };
        let pieces = |cell: &Cell| -> Result<Vec<String>, Invalid> {
            match cell {
                Cell::Null => Ok(Vec::new()),
                Cell::Text(text) if text.is_empty() => Ok(Vec::new()),
                Cell::Text(text) => Ok(text.split(',').map(str::to_owned).collect()),
                Cell::Integer(_) | Cell::Real(_) | Cell::Blob(_) => Err(Invalid::ResultFlags),
            }
        };
        let reference = match (origin.is_null(), age.is_null()) {
            (true, true) => None,
            (false, false) => Some(Reference {
                origin: Operation::stored(&text(origin)?)?,
                age: NonNegative::new(age.integer().ok_or(Invalid::RefPair)?, "ref age")?,
            }),
            (true, false) | (false, true) => return Err(Invalid::RefPair),
        };
        let result_flags = pieces(flags)?
            .iter()
            .filter(|flag| !flag.is_empty())
            .map(|flag| ResultFlag::parse(flag).ok_or(Invalid::ResultFlags))
            .collect::<Result<Vec<_>, _>>()?;
        let late_download_after = match late {
            Cell::Null => Vec::new(),
            Cell::Text(text) => text
                .split(',')
                .map(|action| {
                    if action.is_empty() {
                        Ok(None)
                    } else {
                        Operation::stored(action)
                            .map(Some)
                            .map_err(|_| Invalid::LateDownload)
                    }
                })
                .collect::<Result<Vec<_>, _>>()?,
            Cell::Integer(_) | Cell::Real(_) | Cell::Blob(_) => return Err(Invalid::LateDownload),
        };
        let hint_tags = pieces(hint)?
            .iter()
            .filter(|tag| !tag.is_empty())
            .map(|tag| RecoveryTag::new(tag))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(RequestUsage {
            tab: if tab.is_null() {
                None
            } else {
                Some(TabPseudonym::new(&text(tab)?)?)
            },
            reference,
            flags: ResultFlags::new(&result_flags)?,
            late_download_after,
            hint: Hint::new(hint_tags)?,
            followed_hint: flag(followed)?,
            gap_ms: optional_non_negative(gap, "command gap")?,
            stderr_discarded: flag(stderr)?,
            skill_hash: if skill.is_null() {
                None
            } else {
                Some(SkillHash::new(
                    &text(skill).map_err(|_| Invalid::SkillHash)?,
                )?)
            },
        }))
    }
}

pub(crate) fn optional_non_negative(
    cell: &Cell,
    name: &'static str,
) -> Result<Option<NonNegative>, Invalid> {
    if cell.is_null() {
        return Ok(None);
    }
    NonNegative::new(cell.integer().ok_or(Invalid::Negative(name))?, name).map(Some)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rollup {
    pub(crate) table: UsageTable,
    pub(crate) exportable: bool,
    pub(crate) keys: &'static [(&'static str, ValueKind)],
    pub(crate) count: &'static str,
}

pub(crate) const ROLLUP_PREFIX: [(&str, ValueKind); 3] = [
    ("day", ValueKind::Day),
    ("betake_version", ValueKind::Version),
    ("skill_hash", ValueKind::Skill),
];

const OPERATION: (&str, ValueKind) = ("operation", ValueKind::Operation);
const OUTCOME: (&str, ValueKind) = ("outcome", ValueKind::Outcome);
const ERROR_CODE: (&str, ValueKind) = ("error_code", ValueKind::ErrorCode);
const KIND: (&str, ValueKind) = ("kind", ValueKind::CommandKind);

pub(crate) const ROLLUPS: [Rollup; 8] = [
    Rollup {
        table: UsageTable::Commands,
        exportable: true,
        keys: &[
            OPERATION,
            OUTCOME,
            ERROR_CODE,
            ("gap", ValueKind::GapBucket),
            ("stderr_discarded", ValueKind::Answer),
        ],
        count: "commands",
    },
    Rollup {
        table: UsageTable::Flags,
        exportable: true,
        keys: &[OPERATION, ("flag", ValueKind::ResultFlag)],
        count: "commands",
    },
    Rollup {
        table: UsageTable::Refs,
        exportable: true,
        keys: &[
            OPERATION,
            ("ref_origin", ValueKind::Operation),
            ("ref_age", ValueKind::CountBucket),
            OUTCOME,
            ERROR_CODE,
        ],
        count: "uses",
    },
    Rollup {
        table: UsageTable::AfterError,
        exportable: true,
        keys: &[
            OPERATION,
            ERROR_CODE,
            ("next_operation", ValueKind::Operation),
            ("next_outcome", ValueKind::Outcome),
            ("next_error_code", ValueKind::ErrorCode),
            ("hint_followed", ValueKind::Answer),
        ],
        count: "commands",
    },
    Rollup {
        table: UsageTable::Recovery,
        exportable: true,
        keys: &[
            KIND,
            ERROR_CODE,
            ("tries", ValueKind::CountBucket),
            ("recovered_by", ValueKind::Operation),
            ("preceded_by", ValueKind::Operation),
        ],
        count: "recoveries",
    },
    Rollup {
        table: UsageTable::Loops,
        exportable: true,
        keys: &[KIND, ERROR_CODE],
        count: "loops",
    },
    Rollup {
        table: UsageTable::Handoff,
        exportable: true,
        keys: &[
            ("first_action", ValueKind::Operation),
            ("gap", ValueKind::GapBucket),
            ("refused", ValueKind::CountBucket),
        ],
        count: "handoffs",
    },
    Rollup {
        table: UsageTable::Sites,
        exportable: false,
        keys: &[("site", ValueKind::Site), OPERATION, OUTCOME, ERROR_CODE],
        count: "commands",
    },
];

impl Rollup {
    pub(crate) fn of(table: UsageTable) -> Rollup {
        let index = match table {
            UsageTable::Commands => 0,
            UsageTable::Flags => 1,
            UsageTable::Refs => 2,
            UsageTable::AfterError => 3,
            UsageTable::Recovery => 4,
            UsageTable::Loops => 5,
            UsageTable::Handoff => 6,
            UsageTable::Sites => 7,
        };
        ROLLUPS[index]
    }

    pub(crate) fn key_names(&self) -> Vec<&'static str> {
        ROLLUP_PREFIX
            .iter()
            .chain(self.keys)
            .map(|(name, _)| *name)
            .collect()
    }

    pub(crate) fn columns(&self) -> Vec<(&'static str, ValueKind)> {
        ROLLUP_PREFIX
            .iter()
            .chain(self.keys)
            .copied()
            .chain([(self.count, ValueKind::Count)])
            .collect()
    }

    pub(crate) fn statement(&self) -> String {
        let names = self.key_names();
        let definitions = names
            .iter()
            .map(|name| format!("{name} TEXT NOT NULL"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "CREATE TABLE {table} ({definitions}, {count} INTEGER NOT NULL CHECK ({count} > 0), \
             PRIMARY KEY ({keys})) WITHOUT ROWID",
            table = self.table,
            count = self.count,
            keys = names.join(", "),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageCount {
    table: UsageTable,
    keys: Vec<String>,
    betake_version: String,
    skill_hash: String,
}

impl UsageCount {
    pub fn new(
        table: UsageTable,
        keys: &[&str],
        betake_version: &str,
        skill_hash: &str,
    ) -> Result<UsageCount, Invalid> {
        let rollup = Rollup::of(table);
        if keys.len() != rollup.keys.len() {
            return Err(Invalid::RollupKeys);
        }
        let checked = [ROLLUP_PREFIX[1], ROLLUP_PREFIX[2]]
            .into_iter()
            .zip([betake_version, skill_hash])
            .chain(rollup.keys.iter().copied().zip(keys.iter().copied()));
        for ((column, kind), value) in checked {
            if !holds(kind, &Cell::Text(value.to_owned()), false) {
                return Err(Invalid::RollupValue { column, kind });
            }
        }
        Ok(UsageCount {
            table,
            keys: keys.iter().map(|key| (*key).to_owned()).collect(),
            betake_version: betake_version.to_owned(),
            skill_hash: skill_hash.to_owned(),
        })
    }

    pub(crate) fn table(&self) -> UsageTable {
        self.table
    }

    pub(crate) fn values(&self, day: &str) -> Vec<String> {
        [day, &self.betake_version, &self.skill_hash]
            .into_iter()
            .map(str::to_owned)
            .chain(self.keys.iter().cloned())
            .collect()
    }
}

pub(crate) fn holds(kind: ValueKind, cell: &Cell, allow_retired: bool) -> bool {
    let text = cell.text();
    let parsed = |parse: fn(&str) -> bool| text.is_some_and(parse);
    match kind {
        ValueKind::Day => parsed(|text| Day::parse(text).is_ok()),
        ValueKind::Version => parsed(|text| text == UNKNOWN_VALUE || is_version(text)),
        ValueKind::Skill => parsed(|text| text == UNKNOWN_VALUE || is_short_digest(text)),
        ValueKind::Operation => text.is_some_and(|text| {
            text.is_empty()
                || if allow_retired {
                    Operation::stored(text).is_ok()
                } else {
                    Operation::new(text).is_ok()
                }
        }),
        ValueKind::ErrorCode => {
            parsed(|text| text.is_empty() || listed(ERROR_CODES, text).is_some())
        }
        ValueKind::Outcome => parsed(|text| EventOutcome::parse(text).is_some()),
        ValueKind::CommandKind => parsed(|text| CommandKind::parse(text).is_some()),
        ValueKind::ResultFlag => parsed(|text| ResultFlag::parse(text).is_some()),
        ValueKind::GapBucket => parsed(|text| GapBucket::parse(text).is_some()),
        ValueKind::CountBucket => parsed(|text| CountBucket::parse(text).is_some()),
        ValueKind::Answer => parsed(|text| Answer::parse(text).is_some()),
        ValueKind::Count => cell
            .integer()
            .is_some_and(|count| 0 < count && count < MAX_DAILY_COUNT),
        ValueKind::Site => parsed(is_usage_site),
    }
}

fn after_digits(text: &str) -> Option<&str> {
    let rest = text.trim_start_matches(|character| python_digit(character).is_some());
    (rest.len() < text.len()).then_some(rest)
}

fn is_version(text: &str) -> bool {
    let release = after_digits(text)
        .and_then(|rest| rest.strip_prefix('.'))
        .and_then(after_digits)
        .and_then(|rest| rest.strip_prefix('.'))
        .and_then(after_digits);
    let Some(mut rest) = release else {
        return false;
    };
    for marker in ["a", "b", "rc", ".dev", ".post"] {
        if let Some(after) = rest.strip_prefix(marker) {
            match after_digits(after) {
                Some(after) => rest = after,
                None => return false,
            }
            break;
        }
    }
    match rest.strip_prefix('+') {
        None => rest.is_empty(),
        Some(local) => {
            (1..=16).contains(&local.len())
                && local
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase())
        }
    }
}

pub(crate) fn is_usage_site(text: &str) -> bool {
    let label = |label: &str| {
        let bytes = label.as_bytes();
        let inner = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
        (1..=63).contains(&bytes.len())
            && bytes.first().is_some_and(inner)
            && bytes.last().is_some_and(inner)
            && bytes.iter().all(|byte| inner(byte) || *byte == b'-')
    };
    let named = text.len() <= MAX_USAGE_SITE_LENGTH
        && text.split('.').count() >= 2
        && text.split('.').all(label);
    let parts = text.split(':').count();
    let ipv6 = (3..=8).contains(&parts)
        && text.split(':').all(|part| {
            part.len() <= 4
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        });
    text == LOOPBACK_SITE || text == PRIVATE_SITE || named || ipv6
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_operations_remain_valid_on_read_but_not_on_write() {
        assert!(holds(
            ValueKind::Operation,
            &Cell::Text("page.login".to_owned()),
            true,
        ));
        assert!(!holds(
            ValueKind::Operation,
            &Cell::Text("page.login".to_owned()),
            false,
        ));
        assert!(!holds(
            ValueKind::Operation,
            &Cell::Text("page.not_a_real_operation".to_owned()),
            true,
        ));
        let usage = RequestUsage::from_cells([
            &Cell::Null,
            &Cell::Text("page.login".to_owned()),
            &Cell::Integer(1),
            &Cell::Null,
            &Cell::Text("page.login".to_owned()),
            &Cell::Null,
            &Cell::Null,
            &Cell::Null,
            &Cell::Null,
            &Cell::Null,
        ])
        .unwrap()
        .unwrap();
        assert_eq!("page.login", usage.reference.unwrap().origin.as_str());
        assert_eq!(
            vec![Some(Operation::stored("page.login").unwrap())],
            usage.late_download_after
        );
    }
}
