use std::collections::HashMap;
use std::sync::Arc;

use betake_core::SessionId;
use tokio::sync::Semaphore;

#[derive(Debug, Default)]
pub struct SessionTurns {
    sessions: HashMap<SessionId, Arc<Semaphore>>,
}

impl SessionTurns {
    pub fn of(&mut self, session: SessionId) -> Arc<Semaphore> {
        Arc::clone(
            self.sessions
                .entry(session)
                .or_insert_with(|| Arc::new(Semaphore::new(1))),
        )
    }

    pub fn forget(&mut self, session: SessionId) {
        self.sessions.remove(&session);
    }
}
