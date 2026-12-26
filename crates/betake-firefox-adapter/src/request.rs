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

    pub fn pass_on(&self) {
        if self.state.get() == CancelState::Observed {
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
    deadline: Deadline,
    pub cancel: Cancel,
    input_visible: Cell<bool>,
}

impl Request {
    pub fn received(id: RequestId, deadline: impl Into<Option<DeadlineMs>>) -> Self {
        let deadline = match deadline.into() {
            Some(ms) => Deadline::after(Duration::from_millis(ms.get().unsigned_abs())),
            None => Deadline::unbounded(),
        };
        Self {
            id,
            deadline,
            cancel: Cancel::default(),
            input_visible: Cell::new(false),
        }
    }

    pub fn deadline(&self) -> &Deadline {
        &self.deadline
    }

    pub fn first_visible_input(&self) -> bool {
        !self.input_visible.replace(true)
    }

    pub fn is_visible(&self) -> bool {
        self.input_visible.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_deadline_paused_by_a_wait_keeps_its_remaining_time() {
        let request = Request::received(RequestId::new(1).unwrap(), DeadlineMs::new(100).unwrap());
        let paused = request.deadline().pause();
        tokio::time::advance(Duration::from_millis(60)).await;
        drop(paused);
        assert_eq!(request.deadline().remaining_ms(), 100);
        assert!(request.first_visible_input());
        assert!(!request.first_visible_input());
    }

    #[test]
    fn a_cancel_passed_on_is_seen_once_more_and_only_after_it_was_seen() {
        let cancel = Cancel::default();
        cancel.pass_on();
        assert!(!cancel.observe());
        cancel.raise();
        assert!(cancel.observe());
        cancel.pass_on();
        assert!(cancel.observe());
        assert!(!cancel.observe());
    }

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

    #[tokio::test(start_paused = true)]
    async fn an_undated_request_does_not_expire_past_ten_seconds() {
        let request = Request::received(RequestId::new(1).unwrap(), None);
        assert!(!request.deadline().expired());
        let fired = tokio::select! {
            biased;
            () = request.deadline().elapsed() => true,
            () = tokio::time::sleep(Duration::from_secs(60)) => false,
        };
        assert!(!fired);
        assert!(!request.deadline().expired());
    }
}
