use std::time::Duration;

#[expect(
    clippy::disallowed_methods,
    reason = "the clock module is where the crate waits"
)]
pub(crate) fn pause(length: Duration) {
    std::thread::sleep(length);
}
