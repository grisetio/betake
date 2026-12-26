use super::draws::Draws;
use super::geometry::{Point, same_point};
use super::glide::{POINTER_SPACING_MS, glide_path};
use super::key::{Key, Keyboard};
use super::pace::{CHORD_STAGGER, KEY_GAP, KEY_HOLD};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

impl Button {
    pub const fn native(self) -> i64 {
        match self {
            Self::Left => 0,
            Self::Middle => 1,
            Self::Right => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanPhase {
    Begin,
    Update,
    End,
}

impl PanPhase {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Begin => "begin",
            Self::Update => "update",
            Self::End => "end",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEdge {
    Down,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Move,
    Down,
    Up,
    KeyDown,
    KeyUp,
    Compose,
    ReplaceEditor,
    Copy,
    Clear,
    Wheel,
    Pan,
}

impl StepKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Move => "move",
            Self::Down => "down",
            Self::Up => "up",
            Self::KeyDown => "keydown",
            Self::KeyUp => "keyup",
            Self::Compose => "compose",
            Self::ReplaceEditor => "replaceEditor",
            Self::Copy => "copy",
            Self::Clear => "clear",
            Self::Wheel => "wheel",
            Self::Pan => "pan",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Move {
        point: Point,
    },
    Down {
        point: Point,
        button: Option<Button>,
    },
    Up {
        point: Point,
        button: Option<Button>,
    },
    KeyDown {
        key: Key,
    },
    KeyUp {
        key: Key,
    },
    Compose {
        text: char,
    },
    ReplaceEditor {
        text: String,
    },
    Copy {
        text: String,
        frame: Option<i64>,
    },
    Clear {
        frame: Option<i64>,
    },
    Wheel {
        point: Point,
        dx: f64,
        dy: f64,
    },
    Pan {
        phase: PanPhase,
        point: Point,
        dx: f64,
        dy: f64,
    },
}

impl Action {
    pub const fn kind(&self) -> StepKind {
        match self {
            Self::Move { .. } => StepKind::Move,
            Self::Down { .. } => StepKind::Down,
            Self::Up { .. } => StepKind::Up,
            Self::KeyDown { .. } => StepKind::KeyDown,
            Self::KeyUp { .. } => StepKind::KeyUp,
            Self::Compose { .. } => StepKind::Compose,
            Self::ReplaceEditor { .. } => StepKind::ReplaceEditor,
            Self::Copy { .. } => StepKind::Copy,
            Self::Clear { .. } => StepKind::Clear,
            Self::Wheel { .. } => StepKind::Wheel,
            Self::Pan { .. } => StepKind::Pan,
        }
    }

    pub const fn point(&self) -> Option<Point> {
        match self {
            Self::Move { point }
            | Self::Down { point, .. }
            | Self::Up { point, .. }
            | Self::Wheel { point, .. }
            | Self::Pan { point, .. } => Some(*point),
            Self::KeyDown { .. }
            | Self::KeyUp { .. }
            | Self::Compose { .. }
            | Self::ReplaceEditor { .. }
            | Self::Copy { .. }
            | Self::Clear { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    Number(f64),
    Whole(i64),
    Text(String),
    Null,
}

fn frame_field(frame: Option<i64>) -> Field {
    frame.map_or(Field::Null, Field::Whole)
}

fn point_fields(point: Point) -> [(&'static str, Field); 2] {
    [("x", Field::Number(point.x)), ("y", Field::Number(point.y))]
}

fn key_fields(key: &Key) -> [(&'static str, Field); 4] {
    [
        ("key", Field::Text(key.key.clone())),
        ("code", Field::Text(key.code.clone())),
        ("keyCode", Field::Whole(i64::from(key.key_code))),
        ("location", Field::Whole(i64::from(key.location))),
    ]
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub at: f64,
    pub action: Action,
}

impl Step {
    pub const fn kind(&self) -> StepKind {
        self.action.kind()
    }

    pub fn fields(&self) -> Vec<(&'static str, Field)> {
        let mut fields = vec![
            ("kind", Field::Text(self.kind().name().to_owned())),
            ("at", Field::Number(self.at)),
        ];
        match &self.action {
            Action::Move { point } => fields.extend(point_fields(*point)),
            Action::Down { point, button } | Action::Up { point, button } => {
                fields.extend(point_fields(*point));
                if let Some(button) = button {
                    fields.push(("button", Field::Whole(button.native())));
                }
            }
            Action::KeyDown { key } | Action::KeyUp { key } => fields.extend(key_fields(key)),
            Action::Compose { text } => fields.push(("text", Field::Text(text.to_string()))),
            Action::ReplaceEditor { text } => fields.push(("text", Field::Text(text.clone()))),
            Action::Copy { text, frame } => {
                fields.push(("text", Field::Text(text.clone())));
                fields.push(("frame", frame_field(*frame)));
            }
            Action::Clear { frame } => fields.push(("frame", frame_field(*frame))),
            Action::Wheel { point, dx, dy } => {
                fields.extend(point_fields(*point));
                fields.push(("dx", Field::Number(*dx)));
                fields.push(("dy", Field::Number(*dy)));
            }
            Action::Pan {
                phase,
                point,
                dx,
                dy,
            } => {
                fields.push(("phase", Field::Text(phase.name().to_owned())));
                fields.extend(point_fields(*point));
                fields.push(("dx", Field::Number(*dx)));
                fields.push(("dy", Field::Number(*dy)));
            }
        }
        fields
    }
}

fn to_thousandths(milliseconds: f64) -> f64 {
    format!("{milliseconds:.3}").parse().unwrap_or(milliseconds)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    steps: Vec<Step>,
    elapsed_ms: f64,
    pointer: Option<Point>,
}

impl Plan {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    pub const fn elapsed_ms(&self) -> f64 {
        self.elapsed_ms
    }

    pub const fn pointer(&self) -> Option<Point> {
        self.pointer
    }

    pub fn last(&self, kind: StepKind) -> Option<&Step> {
        self.steps.iter().rev().find(|step| step.kind() == kind)
    }

    pub fn wait(&mut self, seconds: f64) {
        self.elapsed_ms += seconds * 1000.0;
    }

    pub fn shift(&mut self, seconds: f64) {
        self.elapsed_ms += seconds * 1000.0;
        for step in &mut self.steps {
            step.at = to_thousandths(step.at + seconds * 1000.0);
        }
    }

    pub fn add(&mut self, action: Action) {
        if let Some(point) = action.point() {
            self.pointer = Some(point);
        }
        self.steps.push(Step {
            at: to_thousandths(self.elapsed_ms),
            action,
        });
    }

    pub fn move_to(&mut self, point: Point) {
        if self
            .pointer
            .is_some_and(|pointer| same_point(pointer, point))
        {
            if let Some(Step {
                action: Action::Move { point: moved },
                ..
            }) = self.steps.last_mut()
            {
                *moved = point;
                self.pointer = Some(point);
            }
            return;
        }
        self.add(Action::Move { point });
    }

    pub fn glide<D: Draws + ?Sized>(
        &mut self,
        start: Point,
        end: Point,
        aim_width: f64,
        draws: &mut D,
    ) {
        if self.pointer.is_none() {
            self.pointer = Some(start);
        }
        if same_point(start, end) {
            return;
        }
        for point in glide_path(start, end, aim_width, draws) {
            self.wait(POINTER_SPACING_MS / 1000.0);
            self.move_to(point);
        }
    }

    pub fn press<D: Draws + ?Sized>(&mut self, point: Point, hold: (f64, f64), draws: &mut D) {
        self.add(Action::Down {
            point,
            button: None,
        });
        self.wait(draws.uniform(hold.0, hold.1));
        self.add(Action::Up {
            point,
            button: None,
        });
    }

    pub fn key(&mut self, edge: KeyEdge, key: &Key) {
        let key = key.clone();
        self.add(match edge {
            KeyEdge::Down => Action::KeyDown { key },
            KeyEdge::Up => Action::KeyUp { key },
        });
    }

    pub fn chord<D: Draws + ?Sized>(&mut self, keys: &[Key], draws: &mut D) {
        for (index, key) in keys.iter().enumerate() {
            if index > 0 {
                self.wait(CHORD_STAGGER.sample(draws));
            }
            self.key(KeyEdge::Down, key);
        }
        self.wait(KEY_HOLD.sample(draws));
        for (index, key) in keys.iter().rev().enumerate() {
            if index > 0 {
                self.wait(CHORD_STAGGER.sample(draws));
            }
            self.key(KeyEdge::Up, key);
        }
    }

    pub fn character<K: Keyboard + ?Sized, D: Draws + ?Sized>(
        &mut self,
        character: char,
        keyboard: &K,
        draws: &mut D,
    ) {
        match keyboard.printable(character) {
            None => self.add(Action::Compose { text: character }),
            Some(key) if key.shift => self.chord(&[keyboard.shift(), key], draws),
            Some(key) => self.chord(&[key], draws),
        }
    }

    pub fn type_text<K: Keyboard + ?Sized, D: Draws + ?Sized>(
        &mut self,
        text: &str,
        keyboard: &K,
        draws: &mut D,
    ) {
        for (index, character) in text.chars().enumerate() {
            if index > 0 {
                self.wait(KEY_GAP.sample(draws));
            }
            self.character(character, keyboard, draws);
        }
    }

    pub fn copy(&mut self, text: &str, frame: Option<i64>) {
        self.add(Action::Copy {
            text: text.to_owned(),
            frame,
        });
    }

    pub fn paste<K: Keyboard + ?Sized, D: Draws + ?Sized>(
        &mut self,
        frame: Option<i64>,
        keys: &[Key],
        keyboard: &K,
        draws: &mut D,
    ) {
        if keys.is_empty() {
            self.chord(&keyboard.paste(), draws);
        } else {
            self.chord(keys, draws);
        }
        self.add(Action::Clear { frame });
    }
}
