use std::collections::VecDeque;
use std::fmt;

use super::adapter::{ForwardedInput, HistoryDirection, PanPhase, PathPoint, Point, PointerButton};
use super::message::{Delta, PasteMiss, Path, Position, ViewerInput};
use super::python_float::{fsum, larger, round_to_thousandths, smaller, sum};

pub const MAX_PATH_SPAN_MS: f64 = 1000.0 / 30.0;
pub const FAST_POINTER_GAP_MS: f64 = 1.0;

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Forward(ForwardedInput),
    Traverse(HistoryDirection),
    ReportMiss(PasteMiss),
}

impl From<ViewerInput> for Step {
    fn from(input: ViewerInput) -> Self {
        match input {
            ViewerInput::History(direction) => Self::Traverse(direction),
            ViewerInput::PasteMissed(miss) => Self::ReportMiss(miss),
            ViewerInput::Moves(path) => Self::Forward(ForwardedInput::PointerPath {
                points: path
                    .samples()
                    .iter()
                    .map(|sample| PathPoint {
                        point: sample.position.point(),
                        at_ms: sample.at_ms,
                    })
                    .collect(),
            }),
            ViewerInput::Move(position) => Self::Forward(ForwardedInput::PointerMove {
                point: position.point(),
            }),
            ViewerInput::Aim(position) => Self::Forward(ForwardedInput::PointerAim {
                point: position.point(),
            }),
            ViewerInput::Press {
                position,
                button,
                pressed,
                clicks,
            } => Self::Forward(ForwardedInput::PointerPress {
                point: position.point(),
                button,
                pressed,
                clicks: clicks.get(),
            }),
            ViewerInput::Tap {
                position,
                button,
                clicks,
            } => Self::Forward(ForwardedInput::PointerTap {
                point: position.point(),
                button,
                clicks: clicks.get(),
            }),
            ViewerInput::Wheel { position, delta } => Self::Forward(ForwardedInput::WheelTurn {
                point: position.point(),
                delta: delta.point(),
            }),
            ViewerInput::Pan {
                position,
                phase,
                delta,
            } => Self::Forward(ForwardedInput::PanGesture {
                point: position.point(),
                phase,
                delta: delta.point(),
            }),
            ViewerInput::Key { key, pressed } => Self::Forward(ForwardedInput::KeyPress {
                key: key.as_str().to_owned(),
                pressed,
            }),
            ViewerInput::Strokes { key, count } => Self::Forward(ForwardedInput::KeyStroke {
                key: key.as_str().to_owned(),
                count: count.get(),
            }),
            ViewerInput::Text(text) => Self::Forward(ForwardedInput::TextEntry {
                text: text.as_str().to_owned(),
            }),
            ViewerInput::Paste { text, chord } => Self::Forward(ForwardedInput::PastedText {
                text: text.as_str().to_owned(),
                chord,
            }),
            ViewerInput::Fill(fill) => Self::Forward(ForwardedInput::FilledLogin {
                username: fill.username().map(|value| value.as_str().to_owned()),
                password: fill.password().map(|value| value.as_str().to_owned()),
                code: fill.code().map(|value| value.as_str().to_owned()),
            }),
        }
    }
}

enum Motion {
    Move(Position),
    Path(Path),
}

enum Run {
    Motion(Vec<Motion>),
    Wheel {
        position: Position,
        deltas: Vec<Delta>,
        total: Delta,
    },
    Pan {
        position: Position,
        deltas: Vec<Delta>,
        total: Delta,
    },
    Single(ViewerInput),
}

fn total(deltas: &[Delta], next: Delta) -> Option<Delta> {
    let all = || deltas.iter().chain([&next]).map(|delta| delta.point());
    Delta::new(
        fsum(all().map(|point| point.x)),
        fsum(all().map(|point| point.y)),
    )
}

impl Run {
    fn start(input: ViewerInput) -> Self {
        match input {
            ViewerInput::Move(position) => Self::Motion(vec![Motion::Move(position)]),
            ViewerInput::Moves(path) => Self::Motion(vec![Motion::Path(path)]),
            ViewerInput::Wheel { position, delta } => Self::Wheel {
                position,
                deltas: vec![delta],
                total: delta,
            },
            ViewerInput::Pan {
                position,
                phase: PanPhase::Update,
                delta,
            } => Self::Pan {
                position,
                deltas: vec![delta],
                total: delta,
            },
            other @ (ViewerInput::Aim(_)
            | ViewerInput::Press { .. }
            | ViewerInput::Tap { .. }
            | ViewerInput::Pan { .. }
            | ViewerInput::Key { .. }
            | ViewerInput::Strokes { .. }
            | ViewerInput::Text(_)
            | ViewerInput::Paste { .. }
            | ViewerInput::PasteMissed(_)
            | ViewerInput::Fill(_)
            | ViewerInput::History(_)) => Self::Single(other),
        }
    }

    fn gives_way_to(&self, queued: &ViewerInput) -> bool {
        matches!(self, Self::Single(ViewerInput::Aim(_)))
            && matches!(
                queued,
                ViewerInput::Press { pressed: true, .. }
                    | ViewerInput::Pan {
                        phase: PanPhase::Begin,
                        ..
                    }
                    | ViewerInput::Aim(_)
                    | ViewerInput::Tap { .. }
            )
    }

    fn join(&mut self, queued: &ViewerInput) -> bool {
        match (self, queued) {
            (Self::Motion(motion), ViewerInput::Move(position)) => {
                motion.push(Motion::Move(*position));
                true
            }
            (Self::Motion(motion), ViewerInput::Moves(path)) => {
                motion.push(Motion::Path(path.clone()));
                true
            }
            (
                Self::Wheel {
                    position,
                    deltas,
                    total: run_total,
                },
                ViewerInput::Wheel {
                    position: queued_position,
                    delta,
                },
            )
            | (
                Self::Pan {
                    position,
                    deltas,
                    total: run_total,
                },
                ViewerInput::Pan {
                    position: queued_position,
                    phase: PanPhase::Update,
                    delta,
                },
            ) if queued_position.point() == position.point() => {
                let Some(joined) = total(deltas, *delta) else {
                    return false;
                };
                deltas.push(*delta);
                *run_total = joined;
                true
            }
            (
                Self::Motion(_) | Self::Wheel { .. } | Self::Pan { .. } | Self::Single(_),
                ViewerInput::Move(_)
                | ViewerInput::Moves(_)
                | ViewerInput::Aim(_)
                | ViewerInput::Press { .. }
                | ViewerInput::Tap { .. }
                | ViewerInput::Wheel { .. }
                | ViewerInput::Pan { .. }
                | ViewerInput::Key { .. }
                | ViewerInput::Strokes { .. }
                | ViewerInput::Text(_)
                | ViewerInput::Paste { .. }
                | ViewerInput::PasteMissed(_)
                | ViewerInput::Fill(_)
                | ViewerInput::History(_),
            ) => false,
        }
    }

    fn merged(self) -> Step {
        match self {
            Self::Motion(motion) => motion_run(motion),
            Self::Wheel {
                position,
                deltas,
                total,
            } => Step::from(ViewerInput::Wheel {
                position,
                delta: if deltas.len() > 1 {
                    total
                } else {
                    deltas.first().copied().unwrap_or(total)
                },
            }),
            Self::Pan {
                position,
                deltas,
                total,
            } => Step::from(ViewerInput::Pan {
                position,
                phase: PanPhase::Update,
                delta: if deltas.len() > 1 {
                    total
                } else {
                    deltas.first().copied().unwrap_or(total)
                },
            }),
            Self::Single(input) => Step::from(input),
        }
    }
}

fn motion_run(motion: Vec<Motion>) -> Step {
    let timed: Vec<(Point, Option<f64>)> = match motion.as_slice() {
        [Motion::Move(position)] => {
            return Step::Forward(ForwardedInput::PointerMove {
                point: position.point(),
            });
        }
        _ => motion
            .iter()
            .flat_map(|item| match item {
                Motion::Move(position) => vec![(position.point(), None)],
                Motion::Path(path) => path
                    .samples()
                    .iter()
                    .map(|sample| (sample.position.point(), Some(sample.at_ms)))
                    .collect(),
            })
            .collect(),
    };
    let mut gaps = gaps(&timed);
    let span = sum(gaps.iter().copied());
    if span > MAX_PATH_SPAN_MS {
        for gap in &mut gaps {
            *gap = larger(
                *gap * MAX_PATH_SPAN_MS / span,
                smaller(*gap, FAST_POINTER_GAP_MS),
            );
        }
    }
    let mut offset = 0.0;
    let offsets = std::iter::once(0.0).chain(gaps.iter().map(|gap| {
        offset += gap;
        offset
    }));
    Step::Forward(ForwardedInput::PointerPath {
        points: timed
            .iter()
            .zip(offsets)
            .map(|((point, _), offset)| PathPoint {
                point: *point,
                at_ms: round_to_thousandths(offset),
            })
            .collect(),
    })
}

fn gaps(timed: &[(Point, Option<f64>)]) -> Vec<f64> {
    let Some((&(_, mut latest), rest)) = timed.split_first() else {
        return Vec::new();
    };
    rest.iter()
        .map(|(_, stamp)| match (latest, *stamp) {
            (Some(previous), Some(stamp)) => {
                latest = Some(larger(previous, stamp));
                larger(0.0, stamp - previous)
            }
            (None, stamp) | (Some(_), stamp @ None) => {
                latest = stamp;
                FAST_POINTER_GAP_MS
            }
        })
        .collect()
}

pub fn next_step(queue: &mut VecDeque<ViewerInput>) -> Option<Step> {
    let first = queue.pop_front()?;
    if matches!(first, ViewerInput::History(_) | ViewerInput::PasteMissed(_)) {
        return Some(Step::from(first));
    }
    let mut run = Run::start(first);
    while let Some(queued) = queue.front() {
        if run.gives_way_to(queued) {
            if let Some(queued) = queue.pop_front() {
                run = Run::start(queued);
            }
            continue;
        }
        if !run.join(queued) {
            break;
        }
        queue.pop_front();
    }
    Some(run.merged())
}

pub fn moves_focus(input: &ForwardedInput) -> bool {
    match input {
        ForwardedInput::PointerPress { pressed, .. } => !pressed,
        ForwardedInput::PanGesture { phase, .. } => *phase == PanPhase::End,
        ForwardedInput::PointerTap { .. }
        | ForwardedInput::TextEntry { .. }
        | ForwardedInput::PastedText { .. }
        | ForwardedInput::FilledLogin { .. }
        | ForwardedInput::KeyStroke { .. }
        | ForwardedInput::KeyPress { .. } => true,
        ForwardedInput::PointerMove { .. }
        | ForwardedInput::PointerPath { .. }
        | ForwardedInput::PointerAim { .. }
        | ForwardedInput::WheelTurn { .. } => false,
    }
}

pub fn answers_press(input: &ForwardedInput) -> bool {
    match input {
        ForwardedInput::PointerTap { .. } => true,
        ForwardedInput::PointerPress { pressed, .. } => !pressed,
        ForwardedInput::PointerMove { .. }
        | ForwardedInput::PointerPath { .. }
        | ForwardedInput::PointerAim { .. }
        | ForwardedInput::WheelTurn { .. }
        | ForwardedInput::PanGesture { .. }
        | ForwardedInput::KeyPress { .. }
        | ForwardedInput::KeyStroke { .. }
        | ForwardedInput::TextEntry { .. }
        | ForwardedInput::PastedText { .. }
        | ForwardedInput::FilledLogin { .. } => false,
    }
}

#[derive(Default)]
pub struct Pressed {
    keys: Vec<String>,
    buttons: Vec<(PointerButton, Point)>,
}

impl fmt::Debug for Pressed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Pressed")
            .field("buttons", &self.buttons)
            .finish_non_exhaustive()
    }
}

impl Pressed {
    pub fn note(&mut self, input: &ForwardedInput) {
        match input {
            ForwardedInput::KeyPress { key, pressed } => {
                self.keys.retain(|held| held != key);
                if *pressed {
                    self.keys.push(key.clone());
                }
            }
            ForwardedInput::PointerPress {
                point,
                button,
                pressed,
                ..
            } => {
                self.buttons.retain(|(held, _)| held != button);
                if *pressed {
                    self.buttons.push((*button, *point));
                }
            }
            ForwardedInput::PointerMove { .. }
            | ForwardedInput::PointerPath { .. }
            | ForwardedInput::PointerAim { .. }
            | ForwardedInput::PointerTap { .. }
            | ForwardedInput::WheelTurn { .. }
            | ForwardedInput::PanGesture { .. }
            | ForwardedInput::KeyStroke { .. }
            | ForwardedInput::TextEntry { .. }
            | ForwardedInput::PastedText { .. }
            | ForwardedInput::FilledLogin { .. } => {}
        }
    }

    pub fn releases(&mut self) -> Vec<ForwardedInput> {
        let keys = self
            .keys
            .drain(..)
            .rev()
            .map(|key| ForwardedInput::KeyPress {
                key,
                pressed: false,
            });
        let buttons = self
            .buttons
            .drain(..)
            .map(|(button, point)| ForwardedInput::PointerPress {
                point,
                button,
                pressed: false,
                clicks: 1,
            });
        keys.chain(buttons).collect()
    }
}
