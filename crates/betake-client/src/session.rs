use std::ffi::OsString;

pub const SESSION_VARIABLES: [&str; 3] = ["BETAKE_SESSION", "T3CODE_THREAD_ID", "T3_THREAD_ID"];
pub const VAULT_SESSION_VARIABLES: [&str; 3] =
    ["LATCH_SESSION_ID", "T3CODE_THREAD_ID", "T3_THREAD_ID"];
pub const DEFAULT_VAULT_SESSION: &str = "cli-session";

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

pub fn vault_session() -> OsString {
    vault_session_in(std::env::var_os)
}

pub fn explicit_vault_session() -> Option<OsString> {
    explicit_vault_session_in(std::env::var_os)
}

fn set(
    lookup: impl Fn(&'static str) -> Option<OsString>,
    variable: &'static str,
) -> Option<OsString> {
    lookup(variable).filter(|value| !value.is_empty())
}

fn vault_session_in(lookup: impl Fn(&'static str) -> Option<OsString>) -> OsString {
    VAULT_SESSION_VARIABLES
        .into_iter()
        .find_map(|variable| set(&lookup, variable))
        .unwrap_or_else(|| OsString::from(DEFAULT_VAULT_SESSION))
}

fn explicit_vault_session_in(
    lookup: impl Fn(&'static str) -> Option<OsString>,
) -> Option<OsString> {
    VAULT_SESSION_VARIABLES
        .first()
        .and_then(|variable| set(lookup, variable))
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

    fn lookup<'a>(pairs: &'a [(&str, &str)]) -> impl Fn(&'static str) -> Option<OsString> + 'a {
        |variable| {
            pairs
                .iter()
                .find(|(name, _)| *name == variable)
                .map(|(_, value)| OsString::from(value))
        }
    }

    fn vault(pairs: &[(&str, &str)]) -> String {
        vault_session_in(lookup(pairs)).into_string().unwrap()
    }

    fn explicit(pairs: &[(&str, &str)]) -> Option<String> {
        explicit_vault_session_in(lookup(pairs)).map(|value| value.into_string().unwrap())
    }

    #[test]
    fn the_latch_session_wins_over_the_threads_and_the_betake_session() {
        let pairs = [
            ("BETAKE_SESSION", "agent-7"),
            ("LATCH_SESSION_ID", "latch-thread-9"),
            ("T3CODE_THREAD_ID", THREAD),
            ("T3_THREAD_ID", "thread:delegated-task:1"),
        ];
        assert_eq!("latch-thread-9", vault(&pairs));
        assert_eq!(Some("latch-thread-9".to_owned()), explicit(&pairs));
    }

    #[test]
    fn the_betake_session_never_names_the_vault_session() {
        let pairs = [("BETAKE_SESSION", "agent-7")];
        assert_eq!(DEFAULT_VAULT_SESSION, vault(&pairs));
        assert_eq!(None, explicit(&pairs));
    }

    #[test]
    fn the_t3_code_thread_names_the_vault_session_when_latch_is_unset_or_empty() {
        let threads = [
            ("T3CODE_THREAD_ID", THREAD),
            ("T3_THREAD_ID", "thread:delegated-task:1"),
        ];
        assert_eq!(THREAD, vault(&threads));
        assert_eq!(None, explicit(&threads));
        let empty_latch = [
            ("LATCH_SESSION_ID", ""),
            ("T3CODE_THREAD_ID", THREAD),
            ("T3_THREAD_ID", "thread:delegated-task:1"),
        ];
        assert_eq!(THREAD, vault(&empty_latch));
        assert_eq!(None, explicit(&empty_latch));
        assert_eq!(
            "thread:delegated-task:1",
            vault(&[
                ("LATCH_SESSION_ID", ""),
                ("T3CODE_THREAD_ID", ""),
                ("T3_THREAD_ID", "thread:delegated-task:1"),
            ])
        );
    }

    #[test]
    fn the_vault_session_is_the_cli_session_when_every_variable_is_unset_or_empty() {
        assert_eq!("cli-session", vault(&[]));
        assert_eq!(
            "cli-session",
            vault(&[
                ("LATCH_SESSION_ID", ""),
                ("T3CODE_THREAD_ID", ""),
                ("T3_THREAD_ID", ""),
            ])
        );
        assert_eq!(None, explicit(&[("LATCH_SESSION_ID", "")]));
    }
}
