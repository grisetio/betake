use std::fmt;

use betake_protocol::JsonString;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowSize {
    pub width: i64,
    pub height: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRoom {
    pub normal: WindowSize,
    pub chrome: WindowSize,
    pub available_height: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PointerButton {
    Left,
    Middle,
    Right,
}

impl PointerButton {
    pub const ALL: [Self; 3] = [Self::Left, Self::Middle, Self::Right];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Middle => "middle",
            Self::Right => "right",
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
    pub const ALL: [Self; 3] = [Self::Begin, Self::Update, Self::End];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Begin => "begin",
            Self::Update => "update",
            Self::End => "end",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryDirection {
    Back,
    Forward,
}

impl HistoryDirection {
    pub const ALL: [Self; 2] = [Self::Back, Self::Forward];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Back => "back",
            Self::Forward => "forward",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginRole {
    None,
    Username,
    CurrentPassword,
    NewPassword,
    OneTimeCode,
}

impl LoginRole {
    pub const ALL: [Self; 5] = [
        Self::None,
        Self::Username,
        Self::CurrentPassword,
        Self::NewPassword,
        Self::OneTimeCode,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Username => "username",
            Self::CurrentPassword => "current-password",
            Self::NewPassword => "new-password",
            Self::OneTimeCode => "one-time-code",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocusedField {
    pub editable: bool,
    pub password: bool,
    pub rect: Option<Rect>,
    pub caret: Option<Rect>,
    pub login: LoginRole,
    pub paired: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathPoint {
    pub point: Point,
    pub at_ms: f64,
}

#[derive(Clone, PartialEq)]
pub enum ForwardedInput {
    PointerMove {
        point: Point,
    },
    PointerPath {
        points: Vec<PathPoint>,
    },
    PointerPress {
        point: Point,
        button: PointerButton,
        pressed: bool,
        clicks: i64,
    },
    PointerAim {
        point: Point,
    },
    PointerTap {
        point: Point,
        button: PointerButton,
        clicks: i64,
    },
    WheelTurn {
        point: Point,
        delta: Point,
    },
    PanGesture {
        point: Point,
        phase: PanPhase,
        delta: Point,
    },
    KeyPress {
        key: String,
        pressed: bool,
    },
    KeyStroke {
        key: String,
        count: i64,
    },
    TextEntry {
        text: JsonString,
    },
    PastedText {
        text: String,
        chord: bool,
    },
    FilledLogin {
        username: Option<JsonString>,
        password: Option<JsonString>,
        code: Option<JsonString>,
    },
}

impl ForwardedInput {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::PointerMove { .. } => "pointer_move",
            Self::PointerPath { .. } => "pointer_path",
            Self::PointerPress { .. } => "pointer_press",
            Self::PointerAim { .. } => "pointer_aim",
            Self::PointerTap { .. } => "pointer_tap",
            Self::WheelTurn { .. } => "wheel_turn",
            Self::PanGesture { .. } => "pan_gesture",
            Self::KeyPress { .. } => "key_press",
            Self::KeyStroke { .. } => "key_stroke",
            Self::TextEntry { .. } => "text_entry",
            Self::PastedText { .. } => "pasted_text",
            Self::FilledLogin { .. } => "filled_login",
        }
    }
}

impl fmt::Debug for ForwardedInput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PointerMove { point } | Self::PointerAim { point } => formatter
                .debug_struct(self.kind())
                .field("point", point)
                .finish(),
            Self::PointerPath { points } => formatter
                .debug_struct(self.kind())
                .field("points", points)
                .finish(),
            Self::PointerPress {
                point,
                button,
                pressed,
                clicks,
            } => formatter
                .debug_struct(self.kind())
                .field("point", point)
                .field("button", button)
                .field("pressed", pressed)
                .field("clicks", clicks)
                .finish(),
            Self::PointerTap {
                point,
                button,
                clicks,
            } => formatter
                .debug_struct(self.kind())
                .field("point", point)
                .field("button", button)
                .field("clicks", clicks)
                .finish(),
            Self::WheelTurn { point, delta } => formatter
                .debug_struct(self.kind())
                .field("point", point)
                .field("delta", delta)
                .finish(),
            Self::PanGesture {
                point,
                phase,
                delta,
            } => formatter
                .debug_struct(self.kind())
                .field("point", point)
                .field("phase", phase)
                .field("delta", delta)
                .finish(),
            Self::KeyPress { pressed, .. } => formatter
                .debug_struct(self.kind())
                .field("pressed", pressed)
                .finish_non_exhaustive(),
            Self::KeyStroke { count, .. } => formatter
                .debug_struct(self.kind())
                .field("count", count)
                .finish_non_exhaustive(),
            Self::PastedText { chord, .. } => formatter
                .debug_struct(self.kind())
                .field("chord", chord)
                .finish_non_exhaustive(),
            Self::TextEntry { .. } | Self::FilledLogin { .. } => {
                formatter.debug_struct(self.kind()).finish_non_exhaustive()
            }
        }
    }
}
