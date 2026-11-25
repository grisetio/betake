use std::collections::HashMap;
use std::rc::Rc;

use betake_core::SessionId;
use betake_protocol::{DebugTrace, RequestId, Status, TerminalResult};
use tokio::sync::watch;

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

#[derive(Debug, Default)]
pub struct RequestRegistry {
    entries: HashMap<RequestKey, watch::Receiver<Progress>>,
}

impl RequestRegistry {
    pub fn attach(&self, key: &RequestKey) -> Option<watch::Receiver<Progress>> {
        self.entries.get(key).cloned()
    }

    pub fn open(
        &mut self,
        key: RequestKey,
    ) -> (watch::Sender<Progress>, watch::Receiver<Progress>) {
        let (sender, receiver) = watch::channel(Progress::Queued);
        self.entries.insert(key, receiver.clone());
        (sender, receiver)
    }

    pub fn status(&self, key: &RequestKey) -> Option<Status> {
        let progress = self.entries.get(key)?.borrow().clone();
        progress
            .terminal()
            .map(|recorded| recorded.terminal.outcome.status())
    }
}
