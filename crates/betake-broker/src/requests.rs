use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use betake_core::{Monotonic, SessionId, SessionValue, Span};
use betake_protocol::{DebugTrace, RequestId, Status, TerminalResult};
use tokio::sync::watch;

pub const SESSION_FORGET: Span = Span::from_secs(24 * 60 * 60);
pub const SESSION_TABS_RECLAIM: Span = Span::from_secs(30 * 60);

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Reaping {
    pub forget: Vec<(SessionId, bool)>,
    pub reclaim: Vec<SessionId>,
    pub next: Option<Monotonic>,
}

#[derive(Debug)]
pub struct Recorded {
    pub terminal: TerminalResult,
    pub frame: Vec<u8>,
    pub debug: Option<DebugTrace>,
    pub eligible_for_security_warning: bool,
}

#[derive(Debug, Clone)]
pub enum Progress {
    Queued,
    Running,
    Terminal(Rc<Recorded>),
}

impl Progress {
    pub fn is_queued(&self) -> bool {
        match self {
            Self::Queued => true,
            Self::Running | Self::Terminal(_) => false,
        }
    }

    pub fn terminal(&self) -> Option<&Rc<Recorded>> {
        match self {
            Self::Queued | Self::Running => None,
            Self::Terminal(recorded) => Some(recorded),
        }
    }
}

pub type RequestKey = (SessionId, RequestId);

#[derive(Debug)]
struct SessionRequests {
    value: Option<SessionValue>,
    entries: HashMap<RequestId, watch::Receiver<Progress>>,
    in_flight: usize,
    last: Monotonic,
}

impl SessionRequests {
    fn new(now: Monotonic) -> Self {
        Self {
            value: None,
            entries: HashMap::new(),
            in_flight: 0,
            last: now,
        }
    }

    fn busy(&self) -> bool {
        self.in_flight > 0
            || self
                .entries
                .values()
                .any(|progress| progress.borrow().terminal().is_none())
    }
}

#[derive(Debug, Default)]
pub struct RequestRegistry {
    sessions: HashMap<SessionId, SessionRequests>,
}

impl RequestRegistry {
    pub fn enter(
        &mut self,
        session: SessionId,
        value: Option<&SessionValue>,
        now: Monotonic,
    ) -> bool {
        let known = self.sessions.contains_key(&session);
        let requests = self
            .sessions
            .entry(session)
            .or_insert_with(|| SessionRequests::new(now));
        requests.last = now;
        if let Some(value) = value {
            requests.value = Some(value.clone());
        }
        !known
    }

    pub fn begin(&mut self, session: SessionId, now: Monotonic) -> bool {
        let new = self.enter(session, None, now);
        if let Some(requests) = self.sessions.get_mut(&session) {
            requests.in_flight += 1;
        }
        new
    }

    pub fn leave(&mut self, session: SessionId, now: Monotonic) {
        if let Some(requests) = self.sessions.get_mut(&session) {
            requests.in_flight = requests.in_flight.saturating_sub(1);
            requests.last = now;
        }
    }

    pub fn touch(&mut self, session: SessionId, now: Monotonic) {
        if let Some(requests) = self.sessions.get_mut(&session) {
            requests.last = now;
        }
    }

    pub fn value(&self, session: SessionId) -> Option<&SessionValue> {
        self.sessions.get(&session)?.value.as_ref()
    }

    pub fn attach(&self, key: &RequestKey) -> Option<watch::Receiver<Progress>> {
        self.sessions.get(&key.0)?.entries.get(&key.1).cloned()
    }

    pub fn open(
        &mut self,
        key: RequestKey,
        now: Monotonic,
    ) -> (watch::Sender<Progress>, watch::Receiver<Progress>) {
        let (sender, receiver) = watch::channel(Progress::Queued);
        let (session, request_id) = key;
        let requests = self
            .sessions
            .entry(session)
            .or_insert_with(|| SessionRequests::new(now));
        requests.last = now;
        requests.entries.insert(request_id, receiver.clone());
        (sender, receiver)
    }

    pub fn status(&self, key: &RequestKey) -> Option<Status> {
        let progress = self.attach(key)?.borrow().clone();
        progress
            .terminal()
            .map(|recorded| recorded.terminal.outcome.status())
    }

    pub fn reap(
        &self,
        now: Monotonic,
        loaded: &BTreeSet<SessionId>,
        held: &BTreeSet<SessionId>,
    ) -> Reaping {
        let mut reaping = Reaping::default();
        let mut next: Option<Monotonic> = None;
        let mut due = |at: Monotonic| next = Some(next.map_or(at, |next| next.min(at)));
        for (session, requests) in &self.sessions {
            let forget_at = requests.last.saturating_add(SESSION_FORGET);
            let reclaim_at = requests.last.saturating_add(SESSION_TABS_RECLAIM);
            let has_loaded = loaded.contains(session);
            let busy = requests.busy() || held.contains(session);
            if now >= forget_at {
                if busy {
                    due(now.saturating_add(SESSION_FORGET));
                } else {
                    reaping.forget.push((*session, has_loaded));
                }
                continue;
            }
            due(forget_at);
            if !has_loaded {
                continue;
            }
            if now < reclaim_at {
                due(reclaim_at);
            } else if busy {
                due(now.saturating_add(SESSION_TABS_RECLAIM));
            } else {
                reaping.reclaim.push(*session);
            }
        }
        reaping.next = next;
        reaping
    }

    pub fn is_idle_for(&self, session: SessionId, span: Span, now: Monotonic) -> bool {
        self.sessions
            .get(&session)
            .is_some_and(|requests| now >= requests.last.saturating_add(span) && !requests.busy())
    }

    pub fn is_busy(&self, session: SessionId) -> bool {
        self.sessions
            .get(&session)
            .is_some_and(SessionRequests::busy)
    }

    pub fn drop_session(&mut self, session: SessionId) {
        self.sessions.remove(&session);
    }

    #[cfg(test)]
    pub fn forget_idle(&mut self, now: Monotonic) -> (Vec<SessionId>, Option<Monotonic>) {
        let reaping = self.reap(now, &BTreeSet::new(), &BTreeSet::new());
        let forgotten: Vec<SessionId> = reaping
            .forget
            .into_iter()
            .map(|(session, _)| session)
            .collect();
        for session in &forgotten {
            self.sessions.remove(session);
        }
        (forgotten, reaping.next)
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use betake_core::{Monotonic, SessionId, SessionValue};
    use betake_protocol::{JsonString, Object, Outcome, RequestId, Status, TerminalResult};

    use super::{Progress, Recorded, RequestRegistry, SESSION_FORGET};

    fn id(text: &str) -> RequestId {
        RequestId::new(&JsonString::from(text)).expect("request id")
    }

    fn session(name: &str) -> SessionId {
        SessionId::for_session(Some(&SessionValue::new(name).expect("session")))
    }

    fn finished(id: &RequestId) -> Progress {
        Progress::Terminal(Rc::new(Recorded {
            terminal: TerminalResult::new(id.clone(), Outcome::Succeeded(Object::new())),
            frame: Vec::new(),
            debug: None,
            eligible_for_security_warning: false,
        }))
    }

    #[test]
    fn a_session_idle_past_the_forget_time_loses_its_requests_even_with_a_greeting_only_peer() {
        let start = Monotonic::from_micros(0);
        let later = start.saturating_add(SESSION_FORGET);
        let mut registry = RequestRegistry::default();
        let (idle, greeted, asking, running) = (
            session("idle"),
            session("greeted"),
            session("asking"),
            session("running"),
        );
        for each in [idle, greeted, asking, running] {
            let (progress, _) = registry.open((each, id("r1")), start);
            if each != running {
                progress.send_replace(finished(&id("r1")));
            }
        }
        registry.enter(greeted, None, start);
        registry.begin(asking, start);
        let (mut forgotten, next) = registry.forget_idle(later);
        forgotten.sort();
        let mut expected = vec![idle, greeted];
        expected.sort();
        assert_eq!(expected, forgotten);
        assert_eq!(Some(later.saturating_add(SESSION_FORGET)), next);
        assert!(registry.attach(&(idle, id("r1"))).is_none());
        assert!(registry.attach(&(greeted, id("r1"))).is_none());
        assert_eq!(
            Some(Status::Succeeded),
            registry.status(&(asking, id("r1")))
        );
        assert!(registry.attach(&(running, id("r1"))).is_some());
    }

    #[test]
    fn a_session_is_kept_until_the_forget_time_after_its_last_activity() {
        let start = Monotonic::from_micros(0);
        let mut registry = RequestRegistry::default();
        let agent = session("agent");
        let (progress, _) = registry.open((agent, id("r1")), start);
        progress.send_replace(finished(&id("r1")));
        let touched = start.saturating_add(SESSION_FORGET);
        registry.touch(agent, touched);
        let (forgotten, next) = registry.forget_idle(touched);
        assert!(forgotten.is_empty());
        assert_eq!(Some(touched.saturating_add(SESSION_FORGET)), next);
        assert_eq!(
            (vec![agent], None),
            registry.forget_idle(touched.saturating_add(SESSION_FORGET))
        );
    }
}
