use super::clock::Clock;
use super::draws::Draws;
use super::geometry::Point;
use super::steps::{Action, Plan};

pub const SCROLL_EVENTS_PER_BURST: f64 = 24.0;
pub const SCROLL_STEP_PX: f64 = 100.0;
pub const SCROLL_STEP_VIEW_SHARE: f64 = 0.8;
pub const SCROLL_STEP_JITTER: (f64, f64) = (0.75, 1.25);
pub const SCROLL_EVENT_GAP_SECONDS: (f64, f64) = (0.016, 0.045);
pub const SCROLL_FLICK_EVENTS: (i64, i64) = (5, 9);
pub const SCROLL_FLICK_PAUSE_SECONDS: (f64, f64) = (0.12, 0.26);
pub const WHEEL_LEAD_SECONDS: (f64, f64) = (0.12, 0.25);
pub const WHEEL_TRANSACTION_SECONDS: f64 = 1.5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelSpot {
    pub point: Point,
    pub still: bool,
    pub same: bool,
}

pub fn wheel_aim<D: Draws + ?Sized>(draws: &mut D) -> [f64; 3] {
    [
        draws.uniform(0.0, 1.0),
        draws.uniform(0.0, 1.0),
        draws.uniform(0.0, 1.0),
    ]
}

pub fn wheel_lead<C: Clock + ?Sized, D: Draws + ?Sized>(
    spot: &WheelSpot,
    wheeled: Option<f64>,
    clock: &C,
    draws: &mut D,
) -> f64 {
    let lead = draws.uniform(WHEEL_LEAD_SECONDS.0, WHEEL_LEAD_SECONDS.1);
    match wheeled {
        Some(wheeled) if spot.still && !spot.same => {
            let ends = wheeled + WHEEL_TRANSACTION_SECONDS;
            lead + (ends - clock.seconds()).max(0.0)
        }
        Some(_) | None => lead,
    }
}

pub fn wheel_burst<D: Draws + ?Sized>(
    point: Point,
    horizontal: bool,
    sign: i64,
    distance: i64,
    view_size: f64,
    lead: f64,
    draws: &mut D,
) -> Plan {
    let mut plan = Plan::new();
    plan.wait(lead);
    let cap = (view_size * SCROLL_STEP_VIEW_SHARE).max(1.0);
    let mean = (distance as f64 / SCROLL_EVENTS_PER_BURST)
        .max(SCROLL_STEP_PX)
        .min(cap);
    let mut flick = draws.integer(SCROLL_FLICK_EVENTS.0, SCROLL_FLICK_EVENTS.1);
    let mut sent = 0;
    while sent < distance {
        let jittered = mean * draws.uniform(SCROLL_STEP_JITTER.0, SCROLL_STEP_JITTER.1);
        let remaining = distance - sent;
        let step = (cap.min(remaining as f64).min(jittered).round_ties_even() as i64)
            .max(1)
            .min(remaining);
        let delta = (sign * step) as f64;
        plan.add(Action::Wheel {
            point,
            dx: if horizontal { delta } else { 0.0 },
            dy: if horizontal { 0.0 } else { delta },
        });
        sent += step;
        if sent >= distance {
            break;
        }
        flick -= 1;
        if flick == 0 {
            flick = draws.integer(SCROLL_FLICK_EVENTS.0, SCROLL_FLICK_EVENTS.1);
            plan.wait(draws.uniform(SCROLL_FLICK_PAUSE_SECONDS.0, SCROLL_FLICK_PAUSE_SECONDS.1));
        } else {
            plan.wait(draws.uniform(SCROLL_EVENT_GAP_SECONDS.0, SCROLL_EVENT_GAP_SECONDS.1));
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::{Draws, Point, wheel_burst};
    use crate::plan::steps::Action;

    struct Highest;

    impl Draws for Highest {
        fn uniform(&mut self, _low: f64, high: f64) -> f64 {
            high
        }

        fn log_normal(&mut self, median: f64, _spread: f64) -> f64 {
            median
        }

        fn integer(&mut self, low: i64, _high: i64) -> i64 {
            low
        }
    }

    #[test]
    fn a_burst_as_long_as_an_integer_allows_ends_without_overflow() {
        let plan = wheel_burst(
            Point::new(0.0, 0.0),
            false,
            1,
            i64::MAX,
            f64::MAX,
            0.0,
            &mut Highest,
        );
        assert!(!plan.is_empty());
        assert!(
            plan.steps()
                .iter()
                .all(|step| matches!(step.action, Action::Wheel { dy, .. } if dy >= 1.0))
        );
    }
}
