use super::draws::Draws;
use super::geometry::{Point, View};
use super::glide::GLIDE_AIM_WIDTH_PX;
use super::pointer::PRESS_DELAY_SECONDS;
use super::steps::{Action, Button, PanPhase, Plan};

pub const VIEWER_SETTLE_SECONDS: (f64, f64) = (0.02, 0.06);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathSample {
    pub point: Point,
    pub at_ms: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanTurn {
    pub point: Point,
    pub phase: PanPhase,
    pub delta: Point,
}

impl Plan {
    pub fn viewer_move(&mut self, view: &View, point: Point) {
        self.add(Action::Move {
            point: view.clamped(point),
        });
    }

    pub fn viewer_path(&mut self, view: &View, samples: &[PathSample]) {
        let Some(first) = samples.first() else {
            return;
        };
        for sample in samples {
            let offset_ms = sample.at_ms - first.at_ms;
            self.wait((offset_ms - self.elapsed_ms()).max(0.0) / 1000.0);
            self.add(Action::Move {
                point: view.clamped(sample.point),
            });
        }
    }

    pub fn viewer_button<D: Draws + ?Sized>(
        &mut self,
        view: &View,
        known: Option<Point>,
        point: Point,
        button: Button,
        pressed: bool,
        draws: &mut D,
    ) {
        let point = view.clamped(point);
        let button = Some(button);
        if pressed {
            self.reach(known, point, super::pointer::SETTLE_DELAY_SECONDS, draws);
            self.add(Action::Down { point, button });
        } else {
            self.add(Action::Up { point, button });
        }
    }

    pub fn viewer_aim<D: Draws + ?Sized>(
        &mut self,
        view: &View,
        known: Option<Point>,
        point: Point,
        draws: &mut D,
    ) {
        self.glide_to(known, view.clamped(point), view, GLIDE_AIM_WIDTH_PX, draws);
    }

    pub fn viewer_tap<D: Draws + ?Sized>(
        &mut self,
        view: &View,
        known: Option<Point>,
        point: Point,
        button: Button,
        clicks: u32,
        draws: &mut D,
    ) {
        let point = view.clamped(point);
        if clicks == 1 {
            self.glide_to(known, point, view, GLIDE_AIM_WIDTH_PX, draws);
            self.wait(draws.uniform(VIEWER_SETTLE_SECONDS.0, VIEWER_SETTLE_SECONDS.1));
        } else {
            self.reach(known, point, VIEWER_SETTLE_SECONDS, draws);
        }
        let button = Some(button);
        self.add(Action::Down { point, button });
        self.wait(draws.uniform(PRESS_DELAY_SECONDS.0, PRESS_DELAY_SECONDS.1));
        self.add(Action::Up { point, button });
    }

    pub fn viewer_pan<D: Draws + ?Sized>(
        &mut self,
        view: &View,
        known: Option<Point>,
        anchor: Option<Point>,
        turn: PanTurn,
        draws: &mut D,
    ) {
        let finger = view.clamped(turn.point);
        if turn.phase == PanPhase::Begin && anchor.is_none() {
            self.reach(known, finger, VIEWER_SETTLE_SECONDS, draws);
        }
        self.add(Action::Pan {
            phase: turn.phase,
            point: anchor.unwrap_or(finger),
            dx: turn.delta.x,
            dy: turn.delta.y,
        });
    }

    pub fn viewer_wheel(&mut self, view: &View, point: Point, delta: Point) {
        self.add(Action::Wheel {
            point: view.clamped(point),
            dx: delta.x,
            dy: delta.y,
        });
    }
}
