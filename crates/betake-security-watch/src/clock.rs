use std::time::{SystemTime, UNIX_EPOCH};

use crate::pydate::Instant;

#[expect(
    clippy::disallowed_methods,
    reason = "the watch records the wall-clock time of each check, as the Python watch does"
)]
pub fn now() -> Instant {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Instant::from_unix_micros(i64::try_from(since_epoch.as_micros()).unwrap_or(i64::MAX))
}
