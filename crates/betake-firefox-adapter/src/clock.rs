use std::time::Duration;

use tokio::time::Instant;

#[derive(Debug, Clone, Copy)]
pub struct Deadline(Instant);

impl Deadline {
    pub fn after(budget: Duration) -> Self {
        Self(Instant::now() + budget)
    }

    pub fn remaining(self) -> Duration {
        self.0.saturating_duration_since(Instant::now())
    }

    pub fn expired(self) -> bool {
        self.remaining().is_zero()
    }

    pub async fn elapsed(self) {
        tokio::time::sleep_until(self.0).await;
    }

    pub fn remaining_ms(self) -> u64 {
        let remaining = self.remaining();
        let partial = u128::from(!remaining.subsec_nanos().is_multiple_of(1_000_000));
        u64::try_from(remaining.as_millis() + partial)
            .unwrap_or(u64::MAX)
            .max(1)
    }
}
