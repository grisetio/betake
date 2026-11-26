use std::cell::Cell;
use std::time::Duration;

use betake_adapter_protocol::{DeadlineMs, RequestId};
use tokio::sync::Notify;

use crate::clock::Deadline;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CancelState {
    Clear,
    Raised,
    Observed,
}

#[derive(Debug)]
pub struct Cancel {
    state: Cell<CancelState>,
    raised: Notify,
}

impl Default for Cancel {
    fn default() -> Self {
        Self {
            state: Cell::new(CancelState::Clear),
            raised: Notify::new(),
        }
    }
}

impl Cancel {
    pub fn raise(&self) {
        if self.state.get() == CancelState::Clear {
            self.state.set(CancelState::Raised);
            self.raised.notify_waiters();
        }
    }

    pub fn observe(&self) -> bool {
        let raised = self.state.get() == CancelState::Raised;
        if raised {
            self.state.set(CancelState::Observed);
        }
        raised
    }

    pub async fn observed(&self) {
        loop {
            let raised = self.raised.notified();
            if self.observe() {
                return;
            }
            raised.await;
        }
    }
}

#[derive(Debug)]
pub struct Request {
    pub id: RequestId,
    pub deadline: Deadline,
    pub cancel: Cancel,
}

impl Request {
    pub fn received(id: RequestId, deadline: DeadlineMs) -> Self {
        Self {
            id,
            deadline: Deadline::after(Duration::from_millis(deadline.get().unsigned_abs())),
            cancel: Cancel::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_cancel_is_observed_once_so_cleanup_can_run() {
        let cancel = Cancel::default();
        assert!(!cancel.observe());
        cancel.raise();
        cancel.raise();
        cancel.observed().await;
        assert!(!cancel.observe());
        let observed_again = tokio::select! {
            biased;
            () = cancel.observed() => true,
            () = tokio::task::yield_now() => false,
        };
        assert!(!observed_again);
    }
}
