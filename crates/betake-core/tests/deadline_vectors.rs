mod vectors;

use std::cell::Cell;

use betake_core::Monotonic;
use betake_core::deadline::{Deadline, MonotonicSource};
use serde_json::Value;

struct Clock(Cell<Monotonic>);

impl MonotonicSource for Clock {
    fn now(&self) -> Monotonic {
        self.0.get()
    }
}

fn observe(deadline: &Deadline, now: Monotonic, step: &Value, scenario: &str) {
    let at = now.as_micros();
    assert_eq!(
        step["expired"].as_bool(),
        Some(deadline.check(now).is_err()),
        "{scenario} expired at {at}"
    );
    assert_eq!(
        step["remaining_ms"].as_u64(),
        Some(deadline.remaining_ms(now)),
        "{scenario} remaining at {at}"
    );
    assert_eq!(
        step["wake_at_us"].as_u64(),
        deadline.wake_at().map(Monotonic::as_micros),
        "{scenario} wake at {at}"
    );
}

#[test]
fn deadlines_expire_pause_and_wake_as_python_computes_them() {
    let recorded = vectors::load("deadlines.json").unwrap();
    let scenarios = vectors::entries(&recorded, "scenarios");
    assert!(!scenarios.is_empty());
    for scenario in scenarios {
        let name = scenario["name"].as_str().unwrap();
        let clock = Clock(Cell::new(Monotonic::from_micros(
            scenario["start_us"].as_u64().unwrap(),
        )));
        let mut deadline = Deadline::new(clock.now(), scenario["timeout_ms"].as_u64().unwrap());
        let mut steps = vectors::entries(scenario, "steps").iter();
        while let Some(step) = steps.next() {
            clock
                .0
                .set(Monotonic::from_micros(step["at_us"].as_u64().unwrap()));
            match step["op"].as_str().unwrap() {
                "observe" => observe(&deadline, clock.now(), step, name),
                "pause" => {
                    let paused = deadline.pause(&clock);
                    assert!(paused.is_paused());
                    for step in steps.by_ref() {
                        clock
                            .0
                            .set(Monotonic::from_micros(step["at_us"].as_u64().unwrap()));
                        match step["op"].as_str().unwrap() {
                            "observe" => observe(&paused, clock.now(), step, name),
                            "resume" => break,
                            other => panic!("{name}: {other} while paused"),
                        }
                    }
                }
                other => panic!("{name}: {other} while running"),
            }
            assert!(!deadline.is_paused(), "{name}");
        }
    }
}
