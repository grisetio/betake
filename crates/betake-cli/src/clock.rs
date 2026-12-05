use std::time::{Duration, Instant};

#[expect(
    clippy::disallowed_methods,
    reason = "the clock module is where monotonic deadlines and sleeps live"
)]
pub fn monotonic_now() -> Instant {
    Instant::now()
}

#[expect(
    clippy::disallowed_methods,
    reason = "the clock module is where monotonic sleeps live"
)]
pub fn sleep(duration: Duration) {
    std::thread::sleep(duration);
}

pub fn wall_isoformat() -> String {
    betake_security_watch::clock::now().isoformat()
}
