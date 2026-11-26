use std::cell::RefCell;
use std::future::Future;

use tokio::task::JoinSet;

#[derive(Debug, Default)]
pub struct Tasks {
    running: RefCell<JoinSet<()>>,
}

impl Tasks {
    #[expect(
        clippy::disallowed_methods,
        reason = "every task of the broker starts here, so that a stop can wait for it"
    )]
    pub fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        let mut running = self.running.borrow_mut();
        while running.try_join_next().is_some() {}
        running.spawn_local(task);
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
}
