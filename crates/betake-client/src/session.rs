use std::ffi::OsString;

pub const SESSION_VARIABLES: [&str; 3] = ["BETAKE_SESSION", "T3CODE_THREAD_ID", "T3_THREAD_ID"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSession {
    pub variable: &'static str,
    pub value: OsString,
}

pub fn agent_session() -> Option<AgentSession> {
    agent_session_in(std::env::var_os)
}

fn agent_session_in(lookup: impl Fn(&'static str) -> Option<OsString>) -> Option<AgentSession> {
    SESSION_VARIABLES.into_iter().find_map(|variable| {
        lookup(variable)
            .filter(|value| !value.is_empty())
            .map(|value| AgentSession { variable, value })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREAD: &str = "f3dd9ece-5186-45f3-b5ac-bbce00a983cf";

    fn found(pairs: &[(&str, &str)]) -> Option<(&'static str, String)> {
        agent_session_in(|variable| {
            pairs
                .iter()
                .find(|(name, _)| *name == variable)
                .map(|(_, value)| OsString::from(value))
        })
        .map(|session| (session.variable, session.value.into_string().unwrap()))
    }

    #[test]
    fn betake_session_wins_over_both_thread_variables() {
        assert_eq!(
            Some(("BETAKE_SESSION", "agent-7".to_owned())),
            found(&[
                ("BETAKE_SESSION", "agent-7"),
                ("T3CODE_THREAD_ID", THREAD),
                ("T3_THREAD_ID", "thread:delegated-task:1"),
            ])
        );
    }

    #[test]
    fn the_t3_code_thread_is_the_session_when_betake_session_is_unset_or_empty() {
        let expected = Some(("T3CODE_THREAD_ID", THREAD.to_owned()));
        assert_eq!(
            expected,
            found(&[
                ("T3CODE_THREAD_ID", THREAD),
                ("T3_THREAD_ID", "thread:delegated-task:1"),
            ])
        );
        assert_eq!(
            expected,
            found(&[
                ("BETAKE_SESSION", ""),
                ("T3CODE_THREAD_ID", THREAD),
                ("T3_THREAD_ID", "thread:delegated-task:1"),
            ])
        );
    }

    #[test]
    fn the_t3_thread_is_the_session_when_the_others_are_unset_or_empty() {
        let expected = Some(("T3_THREAD_ID", "thread:delegated-task:1".to_owned()));
        assert_eq!(
            expected,
            found(&[("T3_THREAD_ID", "thread:delegated-task:1")])
        );
        assert_eq!(
            expected,
            found(&[
                ("BETAKE_SESSION", ""),
                ("T3CODE_THREAD_ID", ""),
                ("T3_THREAD_ID", "thread:delegated-task:1"),
            ])
        );
    }

    #[test]
    fn no_session_is_sent_when_every_variable_is_unset_or_empty() {
        assert_eq!(None, found(&[]));
        assert_eq!(
            None,
            found(&[
                ("BETAKE_SESSION", ""),
                ("T3CODE_THREAD_ID", ""),
                ("T3_THREAD_ID", ""),
            ])
        );
    }
}
