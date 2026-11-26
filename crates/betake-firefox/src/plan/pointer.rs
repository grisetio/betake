use super::aim::approach_from;
use super::clock::Clock;
use super::draws::Draws;
use super::geometry::{Point, View, same_point};
use super::glide::{GLIDE_AIM_WIDTH_PX, POINTER_SPACING_MS};
use super::steps::{Action, Plan};

pub const SETTLE_DELAY_SECONDS: (f64, f64) = (0.08, 0.2);
pub const PRESS_DELAY_SECONDS: (f64, f64) = (0.04, 0.12);
pub const DRAG_HOLD_SECONDS: (f64, f64) = (0.55, 0.75);
pub const DRAG_DROP_PAUSE_SECONDS: (f64, f64) = (0.2, 0.35);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settling {
    until: f64,
}

impl Settling {
    pub fn begin<C: Clock + ?Sized, D: Draws + ?Sized>(clock: &C, draws: &mut D) -> Self {
        Self {
            until: clock.seconds() + draws.uniform(SETTLE_DELAY_SECONDS.0, SETTLE_DELAY_SECONDS.1),
        }
    }

    pub const fn until(&self) -> f64 {
        self.until
    }

    pub fn press<C: Clock + ?Sized, D: Draws + ?Sized>(
        &self,
        point: Point,
        clock: &C,
        draws: &mut D,
    ) -> Plan {
        let mut plan = Plan::new();
        plan.wait((self.until - clock.seconds()).max(0.0));
        plan.press(point, PRESS_DELAY_SECONDS, draws);
        plan
    }
}

impl Plan {
    pub fn glide_to<D: Draws + ?Sized>(
        &mut self,
        known: Option<Point>,
        end: Point,
        view: &View,
        aim_width: f64,
        draws: &mut D,
    ) {
        let start = match self.pointer().or(known) {
            Some(start) => start,
            None => {
                let start = approach_from(end, &view.rect(), draws);
                self.move_to(start);
                start
            }
        };
        self.glide(start, end, aim_width, draws);
    }

    pub fn click<D: Draws + ?Sized>(
        &mut self,
        known: Option<Point>,
        point: Point,
        view: &View,
        aim_width: f64,
        draws: &mut D,
    ) {
        self.glide_to(known, point, view, aim_width, draws);
        self.wait(draws.uniform(SETTLE_DELAY_SECONDS.0, SETTLE_DELAY_SECONDS.1));
        self.press(point, PRESS_DELAY_SECONDS, draws);
    }

    pub fn drag<D: Draws + ?Sized>(
        &mut self,
        known: Option<Point>,
        start: Point,
        end: Point,
        view: &View,
        hold: bool,
        draws: &mut D,
    ) {
        self.glide_to(known, start, view, GLIDE_AIM_WIDTH_PX, draws);
        self.wait(draws.uniform(SETTLE_DELAY_SECONDS.0, SETTLE_DELAY_SECONDS.1));
        self.add(Action::Down {
            point: start,
            button: None,
        });
        self.wait(draws.uniform(DRAG_HOLD_SECONDS.0, DRAG_HOLD_SECONDS.1));
        self.drag_along(start, end, hold, draws);
    }

    pub fn drag_along<D: Draws + ?Sized>(
        &mut self,
        start: Point,
        end: Point,
        hold: bool,
        draws: &mut D,
    ) {
        self.glide(start, end, GLIDE_AIM_WIDTH_PX, draws);
        self.wait(POINTER_SPACING_MS / 1000.0);
        self.move_to(Point::new(end.x + 1.0, end.y));
        self.wait(POINTER_SPACING_MS / 1000.0);
        self.move_to(end);
        if hold {
            return;
        }
        self.wait(draws.uniform(DRAG_DROP_PAUSE_SECONDS.0, DRAG_DROP_PAUSE_SECONDS.1));
        self.add(Action::Up {
            point: end,
            button: None,
        });
    }

    pub fn reach<D: Draws + ?Sized>(
        &mut self,
        known: Option<Point>,
        point: Point,
        settle: (f64, f64),
        draws: &mut D,
    ) {
        if let Some(start) = known
            && !same_point(start, point)
        {
            self.glide(start, point, GLIDE_AIM_WIDTH_PX, draws);
            self.wait(draws.uniform(settle.0, settle.1));
        }
    }
}
