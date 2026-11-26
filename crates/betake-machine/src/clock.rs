use std::time::{Duration, Instant};

#[expect(
    clippy::disallowed_methods,
    reason = "the clock module is where the crate reads the time"
)]
pub(crate) fn now() -> Instant {
    Instant::now()
}

#[expect(
    clippy::disallowed_methods,
    reason = "the clock module is where the crate waits"
)]
pub(crate) fn pause(length: Duration) {
    std::thread::sleep(length);
}
