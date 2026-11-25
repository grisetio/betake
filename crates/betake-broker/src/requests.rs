use std::collections::HashMap;
use std::rc::Rc;

use betake_core::{Monotonic, SessionId, Span};
use betake_protocol::{DebugTrace, RequestId, Status, TerminalResult};
use tokio::sync::watch;

pub const SESSION_FORGET: Span = Span::from_secs(24 * 60 * 60);

#[derive(Debug)]
pub struct Recorded {
    pub terminal: TerminalResult,
    pub frame: Vec<u8>,
    pub debug: Option<DebugTrace>,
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
    entries: HashMap<RequestId, watch::Receiver<Progress>>,
    connections: usize,
    last: Monotonic,
}

impl SessionRequests {
    fn new(now: Monotonic) -> Self {
        Self {
            entries: HashMap::new(),
            connections: 0,
            last: now,
        }
    }

    fn busy(&self) -> bool {
        self.connections > 0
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
    pub fn enter(&mut self, session: SessionId, now: Monotonic) -> bool {
        let known = self.sessions.contains_key(&session);
        let requests = self
            .sessions
            .entry(session)
            .or_insert_with(|| SessionRequests::new(now));
        requests.connections += 1;
        requests.last = now;
        !known
    }

    pub fn leave(&mut self, session: SessionId, now: Monotonic) {
        if let Some(requests) = self.sessions.get_mut(&session) {
            requests.connections = requests.connections.saturating_sub(1);
            requests.last = now;
        }
    }

    pub fn touch(&mut self, session: SessionId, now: Monotonic) {
        if let Some(requests) = self.sessions.get_mut(&session) {
            requests.last = now;
        }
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

    pub fn forget_idle(&mut self, now: Monotonic) -> (Vec<SessionId>, Option<Monotonic>) {
        let mut forgotten = Vec::new();
        let mut next: Option<Monotonic> = None;
        let mut due = |at: Monotonic| next = Some(next.map_or(at, |next| next.min(at)));
        self.sessions.retain(|session, requests| {
            let forget_at = requests.last.saturating_add(SESSION_FORGET);
            if now < forget_at {
                due(forget_at);
                true
            } else if requests.busy() {
                due(now.saturating_add(SESSION_FORGET));
                true
            } else {
                forgotten.push(*session);
                false
            }
        });
        (forgotten, next)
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
        }))
    }

    #[test]
    fn a_session_idle_past_the_forget_time_loses_its_requests_while_active_ones_keep_replay() {
        let start = Monotonic::from_micros(0);
        let later = start.saturating_add(SESSION_FORGET);
        let mut registry = RequestRegistry::default();
        let (idle, connected, running) =
            (session("idle"), session("connected"), session("running"));
        for each in [idle, connected, running] {
            let (progress, _) = registry.open((each, id("r1")), start);
            if each != running {
                progress.send_replace(finished(&id("r1")));
            }
        }
        registry.enter(connected, start);
        let (forgotten, next) = registry.forget_idle(later);
        assert_eq!(vec![idle], forgotten);
        assert_eq!(Some(later.saturating_add(SESSION_FORGET)), next);
        assert!(registry.attach(&(idle, id("r1"))).is_none());
        assert_eq!(
            Some(Status::Succeeded),
            registry.status(&(connected, id("r1")))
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
