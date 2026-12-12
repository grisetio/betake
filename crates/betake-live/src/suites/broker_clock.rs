use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{Map, Value};

use crate::broker::{HANG_GUARD, tell_clock};
use crate::clock;
use crate::registry::{CaseContext, CaseOutcome};

pub const CHALLENGED_AT: i64 = 1_772_366_400;
pub const COOLDOWN_SECONDS: i64 = 600;
pub const REOPENS: &str = "2026-03-01T12:10:00Z";

const TICK: Duration = Duration::from_millis(25);
const LARGEST_STEP_US: u64 = 100_000;
const MICROS_PER_SECOND: i64 = 1_000_000;
const BELOW_THE_SECOND_US: i64 = 500_000;

pub const fn pinned_wall_us(second: i64) -> i64 {
    second * MICROS_PER_SECOND - BELOW_THE_SECOND_US
}

fn clock_call(socket: &Path, operation: &str, field: &str, value: Value) -> CaseOutcome<Value> {
    let mut arguments = Map::new();
    arguments.insert(field.into(), value);
    Ok(tell_clock(socket, operation, arguments, HANG_GUARD)?)
}

fn pin(socket: &Path, second: i64) -> CaseOutcome<Value> {
    clock_call(
        socket,
        "clock.set_wall",
        "wall_us",
        Value::from(pinned_wall_us(second)),
    )
}

pub struct Ticker {
    socket: PathBuf,
    second: Arc<Mutex<i64>>,
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Ticker {
    pub fn start(socket: PathBuf, second: i64) -> CaseOutcome<Self> {
        pin(&socket, second)?;
        let second = Arc::new(Mutex::new(second));
        let stopped = Arc::new(AtomicBool::new(false));
        let thread = {
            let socket = socket.clone();
            let second = Arc::clone(&second);
            let stopped = Arc::clone(&stopped);
            std::thread::spawn(move || tick(&socket, &second, &stopped))
        };
        Ok(Self {
            socket,
            second,
            stopped,
            thread: Some(thread),
        })
    }

    pub fn set_wall(&self, second: i64) -> CaseOutcome {
        let mut pinned = self.second.lock().unwrap_or_else(PoisonError::into_inner);
        *pinned = second;
        pin(&self.socket, second).map(drop)
    }

    fn stop_ticking(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}

fn tick(socket: &Path, second: &Mutex<i64>, stopped: &AtomicBool) {
    let mut last = clock::now();
    while !stopped.load(Ordering::SeqCst) {
        clock::pause(TICK);
        let now = clock::now();
        let mut behind = u64::try_from(now.duration_since(last).as_micros()).unwrap_or(u64::MAX);
        last = now;
        while behind > 0 && !stopped.load(Ordering::SeqCst) {
            let step = behind.min(LARGEST_STEP_US);
            behind -= step;
            let pinned = second.lock().unwrap_or_else(PoisonError::into_inner);
            if clock_call(socket, "clock.advance", "us", Value::from(step)).is_err() {
                break;
            }
            if pin(socket, *pinned).is_err() {
                break;
            }
        }
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.stop_ticking();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl CaseContext<'_> {
    pub fn with_clocked_broker<T>(
        &mut self,
        body: impl FnOnce(&mut Self, &Ticker) -> CaseOutcome<T>,
    ) -> CaseOutcome<T> {
        self.broker_with(false, true)?;
        self.start_broker()?;
        let ticker = match Ticker::start(self.socket_path(), CHALLENGED_AT) {
            Ok(ticker) => ticker,
            Err(error) => {
                let _ = self.stop_broker();
                return Err(error);
            }
        };
        let result = body(self, &ticker);
        ticker.stop_ticking();
        let stopped = self.stop_broker();
        drop(ticker);
        let value = result?;
        stopped.map(|()| value)
    }
}

#[cfg(test)]
mod tests {
    use super::{CHALLENGED_AT, LARGEST_STEP_US, pinned_wall_us};

    fn ceil_second(micros: i64) -> i64 {
        micros.div_euclid(1_000_000) + i64::from(micros.rem_euclid(1_000_000) != 0)
    }

    #[test]
    fn a_pinned_wall_reads_as_its_second_through_the_largest_step() {
        let pinned = pinned_wall_us(CHALLENGED_AT);
        let drifted = pinned + i64::try_from(LARGEST_STEP_US).unwrap();
        assert_eq!(CHALLENGED_AT, ceil_second(pinned));
        assert_eq!(CHALLENGED_AT, ceil_second(drifted));
    }
}
