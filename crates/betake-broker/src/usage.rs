use std::collections::{HashMap, VecDeque};
use std::ops::Range;

use betake_core::{Monotonic, SessionId};
use betake_journal::{
    Answer, CountBucket, EventOutcome, GapBucket, Hint, Invalid, NonNegative,
    Operation as JournalOperation, RecoveryTag, Reference, RequestUsage, ResultFlag, ResultFlags,
    SkillHash, TabPseudonym, UNKNOWN_VALUE, UsageCount, UsageTable,
};
use betake_protocol::{Object, Value};
use betake_registry::{
    CommandKind, Operation, RecoveryTag as Tag, error_recovery_tags, warning_recovery_tags,
};

use crate::clock::elapsed_millis;

const GAP_BUCKET_LIMITS_MS: [(i64, GapBucket); 5] = [
    (1_000, GapBucket::Under1s),
    (5_000, GapBucket::Under5s),
    (30_000, GapBucket::Under30s),
    (120_000, GapBucket::Under2m),
    (600_000, GapBucket::Under10m),
];

const COUNT_BUCKET_LIMITS: [(usize, CountBucket); 6] = [
    (0, CountBucket::None),
    (1, CountBucket::One),
    (2, CountBucket::Two),
    (5, CountBucket::Few),
    (10, CountBucket::Several),
    (30, CountBucket::Many),
];

const LOOP_LENGTH: usize = 3;
const MINTED_RANGES_KEPT: usize = 512;
const PUBLIC_REF_PREFIX: &str = "@e";

fn ref_number(public_ref: &str) -> Option<u64> {
    let digits = public_ref.strip_prefix(PUBLIC_REF_PREFIX)?;
    let leading = digits.chars().next()?;
    if !('1'..='9').contains(&leading) || !digits.chars().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn age_bucket(age: Option<usize>) -> CountBucket {
    age.map_or(CountBucket::Unknown, count_bucket)
}

fn count_bucket(count: usize) -> CountBucket {
    COUNT_BUCKET_LIMITS
        .into_iter()
        .find(|(limit, _)| count <= *limit)
        .map_or(CountBucket::Most, |(_, bucket)| bucket)
}

fn gap_bucket(gap_ms: Option<i64>) -> GapBucket {
    let Some(gap_ms) = gap_ms else {
        return GapBucket::First;
    };
    GAP_BUCKET_LIMITS_MS
        .into_iter()
        .find(|(limit, _)| gap_ms < *limit)
        .map_or(GapBucket::Longer, |(_, bucket)| bucket)
}

fn answer(value: Option<bool>) -> Answer {
    match value {
        None => Answer::Unknown,
        Some(true) => Answer::Yes,
        Some(false) => Answer::No,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientUsage {
    pub skill_hash: Option<SkillHash>,
    pub stderr_discarded: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandStep<'a> {
    pub session: SessionId,
    pub operation: Operation,
    pub outcome: EventOutcome,
    pub error_code: Option<&'a str>,
    pub client: &'a ClientUsage,
    pub tab: Option<&'a str>,
    pub site: Option<&'a str>,
    pub reference: Option<&'a str>,
    pub minted: Range<u64>,
    pub warning_codes: &'a [String],
    pub flags: &'a [ResultFlag],
    pub late_after: &'a [Option<Operation>],
}

const RESULT_FLAG_KEYS: [(&str, ResultFlag); 3] = [
    ("no_effect", ResultFlag::NoEffect),
    ("downloads", ResultFlag::Downloads),
    ("loading", ResultFlag::Loading),
];

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Integer(value) => value.as_i64() != Some(0),
        Value::Float(value) => value.get() != 0.0,
        Value::String(value) => !value.units().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

pub fn result_flags(result: &Object) -> Vec<ResultFlag> {
    RESULT_FLAG_KEYS
        .iter()
        .filter(|(key, _)| result.get(key).is_some_and(truthy))
        .map(|(_, flag)| *flag)
        .collect()
}

pub fn late_download_actions(result: &Object) -> Vec<Option<Operation>> {
    let Some(Value::Array(entries)) = result.get("late_downloads") else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| match entry {
            Value::Object(entry) => Some(match entry.get("after") {
                Some(Value::String(after)) => betake_registry::commands()
                    .find(|command| after.to_utf8().as_deref() == Some(&command.path.join(" ")))
                    .map(|command| command.operation),
                Some(_) | None => None,
            }),
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_) => None,
        })
        .collect()
}

#[derive(Debug, Clone)]
struct Previous {
    operation: Operation,
    outcome: EventOutcome,
    error_code: Option<String>,
    hint: Vec<Tag>,
}

#[derive(Debug)]
struct Streak {
    error_code: String,
    failures: usize,
}

#[derive(Debug)]
struct Run {
    error_code: String,
    length: usize,
}

#[derive(Debug)]
struct TabUsage {
    pseudonym: String,
    previous: Option<Previous>,
    streaks: HashMap<CommandKind, Streak>,
    runs: HashMap<CommandKind, Run>,
}

#[derive(Debug)]
struct Minted {
    refs: Range<u64>,
    operation: Operation,
    index: usize,
}

#[derive(Debug, Default)]
struct SessionUsage {
    commands: usize,
    last_at: Option<Monotonic>,
    tabs: Vec<(String, TabUsage)>,
    minted: VecDeque<Minted>,
}

fn shown_hint(step: &CommandStep<'_>) -> Vec<Tag> {
    let errors = step.error_code.map_or(&[][..], |code| {
        error_recovery_tags(code, Some(step.operation))
    });
    let warnings = step
        .warning_codes
        .iter()
        .flat_map(|code| warning_recovery_tags(code).iter());
    let mut hint: Vec<Tag> = Vec::new();
    for tag in errors.iter().chain(warnings) {
        if !hint.contains(tag) {
            hint.push(*tag);
        }
    }
    hint
}

fn follows_hint(hint: &[Tag], operation: Operation) -> bool {
    hint.iter()
        .any(|tag| tag.commands().any(|command| command.operation == operation))
}

impl SessionUsage {
    fn ref_origin(&self, public_ref: Option<&str>, index: usize) -> Option<(Operation, usize)> {
        let number = ref_number(public_ref?)?;
        self.minted
            .iter()
            .rev()
            .find(|minted| minted.refs.contains(&number) && minted.index < index)
            .map(|minted| (minted.operation, index - minted.index))
    }

    fn tab(&mut self, tab: &str) -> &mut TabUsage {
        let index = match self.tabs.iter().position(|(id, _)| id == tab) {
            Some(index) => index,
            None => {
                let pseudonym = format!("t{}", self.tabs.len() + 1);
                self.tabs.push((
                    tab.to_owned(),
                    TabUsage {
                        pseudonym,
                        previous: None,
                        streaks: HashMap::new(),
                        runs: HashMap::new(),
                    },
                ));
                self.tabs.len() - 1
            }
        };
        &mut self.tabs[index].1
    }
}

#[derive(Debug)]
pub struct UsageTracker {
    version: &'static str,
    sessions: HashMap<SessionId, SessionUsage>,
}

impl UsageTracker {
    pub fn new(version: &'static str) -> Self {
        Self {
            version,
            sessions: HashMap::new(),
        }
    }

    pub fn forget(&mut self, session: SessionId) {
        self.sessions.remove(&session);
    }

    pub fn finish(
        &mut self,
        step: CommandStep<'_>,
        now: Monotonic,
    ) -> Result<(RequestUsage, Vec<UsageCount>), Invalid> {
        let session = self.sessions.entry(step.session).or_default();
        session.commands += 1;
        let index = session.commands;
        let gap_ms = session.last_at.map(|last_at| elapsed_millis(last_at, now));
        session.last_at = Some(now);
        if !step.minted.is_empty() {
            if session.minted.len() == MINTED_RANGES_KEPT {
                session.minted.pop_front();
            }
            session.minted.push_back(Minted {
                refs: step.minted.clone(),
                operation: step.operation,
                index,
            });
        }
        let skill = step
            .client
            .skill_hash
            .as_ref()
            .map_or(UNKNOWN_VALUE, SkillHash::as_str);
        let code = step.error_code.unwrap_or("");
        let commands = UsageCount::new(
            UsageTable::Commands,
            &[
                step.operation.name(),
                step.outcome.as_str(),
                code,
                gap_bucket(gap_ms).as_str(),
                answer(step.client.stderr_discarded).as_str(),
            ],
            self.version,
            skill,
        )?;
        let shown = shown_hint(&step);
        let mut counts = vec![commands];
        let flags = ResultFlags::new(step.flags)?;
        for flag in flags.as_slice() {
            counts.push(UsageCount::new(
                UsageTable::Flags,
                &[step.operation.name(), flag.as_str()],
                self.version,
                skill,
            )?);
        }
        let mut late_after = Vec::with_capacity(step.late_after.len());
        for action in step.late_after {
            counts.push(UsageCount::new(
                UsageTable::Flags,
                &[
                    action.map_or("", |action| action.name()),
                    ResultFlag::LateDownload.as_str(),
                ],
                self.version,
                skill,
            )?);
            late_after.push(
                action
                    .map(|action| JournalOperation::new(action.name()))
                    .transpose()?,
            );
        }
        let origin = session.ref_origin(step.reference, index);
        if step.reference.is_some() {
            counts.push(UsageCount::new(
                UsageTable::Refs,
                &[
                    step.operation.name(),
                    origin.map_or("", |(operation, _)| operation.name()),
                    age_bucket(origin.map(|(_, age)| age)).as_str(),
                    step.outcome.as_str(),
                    code,
                ],
                self.version,
                skill,
            )?);
        }
        if let Some(site) = step.site {
            counts.push(UsageCount::new(
                UsageTable::Sites,
                &[site, step.operation.name(), step.outcome.as_str(), code],
                self.version,
                skill,
            )?);
        }
        let mut tab = None;
        let mut followed = None;
        if let Some(id) = step.tab {
            let usage = session.tab(id);
            let previous = usage.previous.take();
            followed = previous
                .as_ref()
                .filter(|previous| !previous.hint.is_empty())
                .map(|previous| follows_hint(&previous.hint, step.operation));
            if let Some(previous) = previous
                .as_ref()
                .filter(|previous| previous.outcome != EventOutcome::Succeeded)
            {
                counts.push(UsageCount::new(
                    UsageTable::AfterError,
                    &[
                        previous.operation.name(),
                        previous.error_code.as_deref().unwrap_or(""),
                        step.operation.name(),
                        step.outcome.as_str(),
                        code,
                        followed
                            .map_or(Answer::NotApplicable, |followed| answer(Some(followed)))
                            .as_str(),
                    ],
                    self.version,
                    skill,
                )?);
            }
            let kind = step.operation.command().kind;
            if step.outcome == EventOutcome::Succeeded {
                usage.runs.remove(&kind);
                if let Some(streak) = usage.streaks.remove(&kind) {
                    counts.push(UsageCount::new(
                        UsageTable::Recovery,
                        &[
                            kind.name(),
                            &streak.error_code,
                            count_bucket(streak.failures).as_str(),
                            step.operation.name(),
                            previous
                                .as_ref()
                                .map_or("", |previous| previous.operation.name()),
                        ],
                        self.version,
                        skill,
                    )?);
                }
            } else {
                usage
                    .streaks
                    .entry(kind)
                    .and_modify(|streak| streak.failures += 1)
                    .or_insert_with(|| Streak {
                        error_code: code.to_owned(),
                        failures: 1,
                    });
                let run = usage.runs.entry(kind).or_insert_with(|| Run {
                    error_code: code.to_owned(),
                    length: 0,
                });
                if run.error_code == code {
                    run.length += 1;
                } else {
                    *run = Run {
                        error_code: code.to_owned(),
                        length: 1,
                    };
                }
                if run.length == LOOP_LENGTH {
                    counts.push(UsageCount::new(
                        UsageTable::Loops,
                        &[kind.name(), code],
                        self.version,
                        skill,
                    )?);
                }
            }
            usage.previous = Some(Previous {
                operation: step.operation,
                outcome: step.outcome,
                error_code: step.error_code.map(str::to_owned),
                hint: shown.clone(),
            });
            tab = Some(TabPseudonym::new(&usage.pseudonym)?);
        }
        let mut hint = Vec::with_capacity(shown.len());
        for tag in shown {
            hint.push(RecoveryTag::new(tag.name())?);
        }
        let reference = match origin {
            Some((operation, age)) => Some(Reference {
                origin: JournalOperation::new(operation.name())?,
                age: NonNegative::new(i64::try_from(age).unwrap_or(i64::MAX), "ref age")?,
            }),
            None => None,
        };
        let usage = RequestUsage {
            tab,
            reference,
            flags,
            late_download_after: late_after,
            followed_hint: followed,
            hint: Hint::new(hint)?,
            gap_ms: gap_ms
                .map(|gap_ms| NonNegative::new(gap_ms, "gap"))
                .transpose()?,
            stderr_discarded: step.client.stderr_discarded,
            skill_hash: step.client.skill_hash.clone(),
        };
        Ok((usage, counts))
    }
}

#[cfg(test)]
mod tests {
    use betake_core::{Monotonic, SessionId};
    use betake_journal::{EventOutcome, GapBucket};
    use betake_registry::Operation;

    use betake_journal::{CountBucket, UNKNOWN_VALUE, UsageCount, UsageTable};

    use super::{ClientUsage, CommandStep, UsageTracker, count_bucket, gap_bucket};

    #[test]
    fn a_gap_falls_in_the_bucket_python_names() {
        let buckets = [
            None,
            Some(0),
            Some(999),
            Some(1_000),
            Some(119_999),
            Some(600_000),
        ]
        .map(gap_bucket);
        assert_eq!(
            [
                GapBucket::First,
                GapBucket::Under1s,
                GapBucket::Under1s,
                GapBucket::Under5s,
                GapBucket::Under2m,
                GapBucket::Longer
            ],
            buckets
        );
    }

    #[test]
    fn the_second_command_of_a_session_carries_the_gap_and_a_failure_its_hint() {
        let mut tracker = UsageTracker::new("0.1.0");
        let client = ClientUsage::default();
        let step = |outcome, error_code| CommandStep {
            session: SessionId::DEFAULT,
            operation: Operation::RequestStatus,
            outcome,
            error_code,
            client: &client,
            tab: None,
            site: None,
            reference: None,
            minted: 0..0,
            warning_codes: &[],
            flags: &[],
            late_after: &[],
        };
        let (first, counts) = tracker
            .finish(
                step(EventOutcome::Succeeded, None),
                Monotonic::from_micros(1_000_000),
            )
            .expect("valid usage");
        assert_eq!((None, 1), (first.gap_ms, counts.len()));
        let (second, _) = tracker
            .finish(
                step(EventOutcome::Failed, Some("unknown_outcome")),
                Monotonic::from_micros(3_500_000),
            )
            .expect("valid usage");
        assert_eq!(Some(2_500), second.gap_ms.map(|gap| gap.get()));
        let hint: Vec<&str> = second
            .hint
            .as_slice()
            .iter()
            .map(|tag| tag.as_str())
            .collect();
        assert_eq!(["request_status"], hint.as_slice());
    }

    #[test]
    fn a_tab_keeps_its_pseudonym_and_a_command_named_by_the_last_hint_follows_it() {
        let mut tracker = UsageTracker::new("0.1.0");
        let client = ClientUsage::default();
        let restarted = ["browser_restarted".to_owned()];
        let step = |tab, error_code: Option<&'static str>, warning_codes| CommandStep {
            session: SessionId::DEFAULT,
            operation: Operation::PageGetUrl,
            outcome: if error_code.is_some() {
                EventOutcome::Failed
            } else {
                EventOutcome::Succeeded
            },
            error_code,
            client: &client,
            tab: Some(tab),
            site: None,
            reference: None,
            minted: 0..0,
            warning_codes,
            flags: &[],
            late_after: &[],
        };
        let now = Monotonic::from_micros(0);
        let (first, _) = tracker
            .finish(step("tab-1", None, &restarted), now)
            .expect("valid usage");
        let (other, _) = tracker
            .finish(step("tab-2", None, &[]), now)
            .expect("valid usage");
        let (followed, counts) = tracker
            .finish(step("tab-1", Some("browser_crashed"), &[]), now)
            .expect("valid usage");
        let (after_error, after_counts) = tracker
            .finish(step("tab-1", None, &[]), now)
            .expect("valid usage");
        let tab = |usage: &betake_journal::RequestUsage| {
            usage.tab.as_ref().map(|tab| tab.as_str().to_owned())
        };
        assert_eq!(
            [Some("t1"), Some("t2"), Some("t1")].map(|tab| tab.map(str::to_owned)),
            [tab(&first), tab(&other), tab(&followed)]
        );
        let hint: Vec<&str> = first
            .hint
            .as_slice()
            .iter()
            .map(|tag| tag.as_str())
            .collect();
        assert_eq!(["confirm_url", "fresh_snapshot"], hint.as_slice());
        assert_eq!(
            (None, Some(true), None),
            (
                first.followed_hint,
                followed.followed_hint,
                after_error.followed_hint
            )
        );
        assert_eq!((1, 3), (counts.len(), after_counts.len()));
    }

    #[test]
    fn a_tab_that_fails_the_same_way_three_times_loops_and_its_next_success_recovers() {
        let mut tracker = UsageTracker::new("0.1.0");
        let client = ClientUsage::default();
        let step = |operation, error_code: Option<&'static str>| CommandStep {
            session: SessionId::DEFAULT,
            operation,
            outcome: if error_code.is_some() {
                EventOutcome::Failed
            } else {
                EventOutcome::Succeeded
            },
            error_code,
            client: &client,
            tab: Some("tab-1"),
            site: None,
            reference: None,
            minted: 0..0,
            warning_codes: &[],
            flags: &[],
            late_after: &[],
        };
        let now = Monotonic::from_micros(0);
        let row = |table, keys: &[&str]| {
            UsageCount::new(table, keys, "0.1.0", UNKNOWN_VALUE).expect("a row")
        };
        let mut rolled = Vec::new();
        for (operation, error_code) in [
            (Operation::PageGetUrl, Some("not_found")),
            (Operation::PageGetTitle, Some("not_found")),
            (Operation::PageGetUrl, Some("not_found")),
            (Operation::PageGetUrl, Some("not_found")),
            (Operation::PageGetTitle, None),
        ] {
            let (_, counts) = tracker
                .finish(step(operation, error_code), now)
                .expect("valid usage");
            rolled.extend(counts.into_iter().filter(|count| {
                [
                    row(UsageTable::Loops, &["observation", "not_found"]),
                    row(
                        UsageTable::Recovery,
                        &[
                            "observation",
                            "not_found",
                            "3-5",
                            "page.get_title",
                            "page.get_url",
                        ],
                    ),
                ]
                .contains(count)
            }));
        }
        assert_eq!(
            vec![
                row(UsageTable::Loops, &["observation", "not_found"]),
                row(
                    UsageTable::Recovery,
                    &[
                        "observation",
                        "not_found",
                        "3-5",
                        "page.get_title",
                        "page.get_url"
                    ]
                ),
            ],
            rolled
        );
        assert_eq!(
            [CountBucket::None, CountBucket::Few, CountBucket::Most],
            [count_bucket(0), count_bucket(5), count_bucket(31)]
        );
    }

    #[test]
    fn a_ref_counts_the_command_that_minted_it_and_a_public_site_counts_its_outcome() {
        let mut tracker = UsageTracker::new("0.1.0");
        let client = ClientUsage::default();
        let now = Monotonic::from_micros(0);
        let row = |table, keys: &[&str]| {
            UsageCount::new(table, keys, "0.1.0", UNKNOWN_VALUE).expect("a row")
        };
        let snapshot = CommandStep {
            session: SessionId::DEFAULT,
            operation: Operation::PageSnapshot,
            outcome: EventOutcome::Succeeded,
            error_code: None,
            client: &client,
            tab: Some("tab-1"),
            site: Some("example.com"),
            reference: None,
            minted: 1..4,
            warning_codes: &[],
            flags: &[],
            late_after: &[],
        };
        let (_, counts) = tracker.finish(snapshot, now).expect("valid usage");
        assert!(counts.contains(&row(
            UsageTable::Sites,
            &["example.com", "page.snapshot", "succeeded", ""]
        )));
        let inspect = CommandStep {
            session: SessionId::DEFAULT,
            operation: Operation::PageGetValue,
            outcome: EventOutcome::Succeeded,
            error_code: None,
            client: &client,
            tab: Some("tab-1"),
            site: None,
            reference: Some("@e2"),
            minted: 0..0,
            warning_codes: &[],
            flags: &[],
            late_after: &[],
        };
        let (usage, counts) = tracker.finish(inspect, now).expect("valid usage");
        let reference = usage.reference.expect("a ref origin");
        assert_eq!(
            ("page.snapshot", 1),
            (reference.origin.as_str(), reference.age.get())
        );
        assert!(counts.contains(&row(
            UsageTable::Refs,
            &["page.get_value", "page.snapshot", "1", "succeeded", ""]
        )));
        let unminted = CommandStep {
            session: SessionId::DEFAULT,
            operation: Operation::PageGetValue,
            outcome: EventOutcome::Failed,
            error_code: Some("not_found"),
            client: &client,
            tab: Some("tab-1"),
            site: None,
            reference: Some("@e9"),
            minted: 0..0,
            warning_codes: &[],
            flags: &[],
            late_after: &[],
        };
        let (usage, counts) = tracker.finish(unminted, now).expect("valid usage");
        assert_eq!(None, usage.reference);
        assert!(counts.contains(&row(
            UsageTable::Refs,
            &["page.get_value", "", "unknown", "failed", "not_found"]
        )));
    }
}
