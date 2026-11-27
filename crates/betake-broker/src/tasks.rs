use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::task::JoinSet;

thread_local! {
    static POLLS: Cell<u64> = const { Cell::new(0) };
    static POLLING: Cell<u32> = const { Cell::new(0) };
}

pub fn polls() -> u64 {
    POLLS.with(Cell::get)
}

pub fn polling_counted() -> bool {
    POLLING.with(Cell::get) > 0
}

struct Polling;

impl Polling {
    fn enter() -> Self {
        POLLING.with(|depth| depth.set(depth.get().saturating_add(1)));
        Self
    }
}

impl Drop for Polling {
    fn drop(&mut self) {
        POLLING.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

struct Counted<F>(Pin<Box<F>>);

impl<F: Future> Future for Counted<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<F::Output> {
        POLLS.with(|polls| polls.set(polls.get().wrapping_add(1)));
        let _polling = Polling::enter();
        self.0.as_mut().poll(context)
    }
}

fn counted<F: Future>(future: F) -> Counted<F> {
    Counted(Box::pin(future))
}

#[derive(Debug, Default)]
pub struct Tasks {
    running: RefCell<JoinSet<()>>,
}

impl Tasks {
    #[expect(
        clippy::disallowed_methods,
        reason = "every task of the broker starts here, so that a stop can wait for it and the clock can count its polls"
    )]
    pub fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        let mut running = self.running.borrow_mut();
        while running.try_join_next().is_some() {}
        running.spawn_local(counted(task));
    }

    pub fn abort(&self) {
        self.running.borrow_mut().abort_all();
    }

    pub async fn drain(&self) {
        loop {
            let mut running = self.running.take();
            if running.is_empty() {
                return;
            }
            while running.join_next().await.is_some() {}
        }
    }

    pub async fn abort_and_drain(&self) {
        loop {
            let mut running = self.running.take();
            if running.is_empty() {
                return;
            }
            running.abort_all();
            while running.join_next().await.is_some() {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Tasks, polling_counted, polls};

    #[test]
    fn every_poll_of_a_spawned_task_is_counted() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        tokio::task::LocalSet::new().block_on(&runtime, async {
            let tasks = Tasks::default();
            let before = polls();
            tasks.spawn(async {
                tokio::task::yield_now().await;
                tokio::task::yield_now().await;
            });
            tasks.drain().await;
            assert_eq!(3, polls() - before);
            assert!(!polling_counted());
            tasks.spawn(async { assert!(polling_counted()) });
            tasks.drain().await;
        });
    }
}
