use std::time::Duration;

use betake_core::Span;

use crate::broker::Broker;
use crate::race::{First, first};

const LONGEST_RETENTION_WAIT: Duration = Duration::from_secs(60);

impl Broker {
    pub fn artifact_stores_open(&self) -> bool {
        self.look_store.borrow().is_some() || self.download_store.borrow().is_some()
    }

    pub fn expire_artifacts(&self) {
        let now = self.store_wall();
        let mut looks = self.look_store.borrow_mut();
        if looks
            .as_mut()
            .is_some_and(|store| store.expire(now).is_err())
        {
            *looks = None;
        }
        let mut downloads = self.download_store.borrow_mut();
        if downloads
            .as_mut()
            .is_some_and(|store| store.expire(now).is_err())
        {
            *downloads = None;
        }
    }

    fn next_artifact_expiry(&self) -> Option<Duration> {
        let now = self.store_wall();
        let mut delays = Vec::new();
        let mut looks = self.look_store.borrow_mut();
        if let Some(store) = looks.as_mut() {
            match store.until_next_expiry(now) {
                Ok(delay) => delays.extend(delay),
                Err(_) => *looks = None,
            }
        }
        let mut downloads = self.download_store.borrow_mut();
        if let Some(store) = downloads.as_mut() {
            match store.until_next_expiry(now) {
                Ok(delay) => delays.extend(delay),
                Err(_) => *downloads = None,
            }
        }
        delays.into_iter().min()
    }

    pub fn artifacts_stored(&self) {
        self.retention_changed.notify_one();
    }

    pub async fn retain_artifacts(&self) {
        let mut closing = self.closing.subscribe();
        loop {
            let delay = self.next_artifact_expiry();
            if !self.artifact_stores_open() || *closing.borrow_and_update() {
                return;
            }
            let woken = async {
                let Some(delay) = delay else {
                    self.retention_changed.notified().await;
                    return false;
                };
                let wait = Span::from_micros(
                    u64::try_from(delay.min(LONGEST_RETENTION_WAIT).as_micros())
                        .unwrap_or(u64::MAX),
                );
                let at = self.clock.monotonic().saturating_add(wait);
                matches!(
                    first(
                        self.clock.sleep_until(at),
                        self.retention_changed.notified()
                    )
                    .await,
                    First::Left(())
                )
            };
            match first(woken, closing.wait_for(|closing| *closing)).await {
                First::Left(true) => self.expire_artifacts(),
                First::Left(false) => {}
                First::Right(_) => return,
            }
        }
    }
}
