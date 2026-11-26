use std::collections::HashMap;

use betake_core::{Monotonic, SessionId};
use betake_journal::{
    Answer, EventOutcome, GapBucket, Hint, Invalid, NonNegative, RecoveryTag, RequestUsage,
    SkillHash, UNKNOWN_VALUE, UsageCount, UsageTable,
};
use betake_registry::{Operation, error_recovery_tags};

use crate::clock::elapsed_millis;

const GAP_BUCKET_LIMITS_MS: [(i64, GapBucket); 5] = [
    (1_000, GapBucket::Under1s),
    (5_000, GapBucket::Under5s),
    (30_000, GapBucket::Under30s),
    (120_000, GapBucket::Under2m),
    (600_000, GapBucket::Under10m),
];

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandStep<'a> {
    pub session: SessionId,
    pub operation: Operation,
    pub outcome: EventOutcome,
    pub error_code: Option<&'a str>,
    pub client: &'a ClientUsage,
}

#[derive(Debug, Default)]
struct SessionUsage {
    last_at: Option<Monotonic>,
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
        let gap_ms = session.last_at.map(|last_at| elapsed_millis(last_at, now));
        session.last_at = Some(now);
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
        let tags = step.error_code.map_or(&[][..], |code| {
            error_recovery_tags(code, Some(step.operation))
        });
        let mut hint = Vec::with_capacity(tags.len());
        for tag in tags {
            let tag = RecoveryTag::new(tag.name())?;
            if !hint.contains(&tag) {
                hint.push(tag);
            }
        }
        let usage = RequestUsage {
            hint: Hint::new(hint)?,
            gap_ms: gap_ms
                .map(|gap_ms| NonNegative::new(gap_ms, "gap"))
                .transpose()?,
            stderr_discarded: step.client.stderr_discarded,
            skill_hash: step.client.skill_hash.clone(),
            ..RequestUsage::default()
        };
        Ok((usage, vec![commands]))
    }
}

#[cfg(test)]
mod tests {
    use betake_core::{Monotonic, SessionId};
    use betake_journal::{EventOutcome, GapBucket};
    use betake_registry::Operation;

    use super::{ClientUsage, CommandStep, UsageTracker, gap_bucket};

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
}
