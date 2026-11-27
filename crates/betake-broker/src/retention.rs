use std::time::Duration;

use betake_core::Span;

use crate::broker::Broker;
use crate::race::{First, first};

const LONGEST_RETENTION_WAIT: Duration = Duration::from_secs(60);

impl Broker {
    pub fn artifact_stores_open(&self) -> bool {
        self.stores.borrow().any_open()
    }

    pub fn expire_artifacts(&self) {
        if self.stores.borrow_mut().expire_all(self.clock.wall()) {
            self.capture_storage_failed();
        }
    }

    fn next_artifact_expiry(&self) -> Option<Duration> {
        let (delay, capture_failed) = self.stores.borrow_mut().next_expiry(self.clock.wall());
        if capture_failed {
            self.capture_storage_failed();
        }
        delay
    }

    pub fn artifacts_stored(&self) {
        self.retention_changed.notify_one();
    }

    pub async fn retain_artifacts(&self) {
        let mut closing = self.closing.subscribe();
        loop {
            let notified = self.retention_changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let delay = self.next_artifact_expiry();
            if !self.artifact_stores_open() || *closing.borrow_and_update() {
                return;
            }
            let woken = async {
                let Some(delay) = delay else {
                    notified.await;
                    return false;
                };
                let wait = Span::from_micros(
                    u64::try_from(delay.min(LONGEST_RETENTION_WAIT).as_micros())
                        .unwrap_or(u64::MAX),
                );
                let at = self.clock.monotonic().saturating_add(wait);
                matches!(
                    first(self.clock.sleep_until(at), notified).await,
                    First::Left(())
                )
            };
            let fired = match first(woken, closing.wait_for(|closing| *closing)).await {
                First::Left(fired) => fired,
                First::Right(_) => return,
            };
            if fired {
                if *closing.borrow_and_update() {
                    return;
                }
                self.expire_capture();
            }
        }
    }
}
