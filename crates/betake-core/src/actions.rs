use betake_observation::Ref;
use betake_protocol::{Integer, JsonString, Value};
use betake_registry::{ArgumentName, Operation};
use betake_values::WireUpload;

use crate::wire::CheckedArguments;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImagePoint {
    pub x: i64,
    pub y: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageOffset {
    pub x: i64,
    pub y: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageBox {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl ImageBox {
    pub fn to_value(self) -> Value {
        Value::Array(
            [self.x, self.y, self.width, self.height]
                .into_iter()
                .map(|side| Value::Integer(Integer::from(side)))
                .collect(),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollWay {
    Up,
    Down,
    Left,
    Right,
}

impl ScrollWay {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    fn parse(text: Option<&str>) -> Self {
        match text {
            Some("up") => Self::Up,
            Some("left") => Self::Left,
            Some("right") => Self::Right,
            Some(_) | None => Self::Down,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drag {
    pub reference: Option<JsonString>,
    pub to_ref: Option<JsonString>,
    pub from_point: Option<ImagePoint>,
    pub to_point: Option<ImagePoint>,
    pub by: Option<ImageOffset>,
    pub hold: bool,
    pub release: bool,
    pub measure: Option<ImageBox>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Click {
        reference: Option<JsonString>,
        at: Option<ImagePoint>,
    },
    Hover {
        reference: JsonString,
    },
    Check {
        reference: JsonString,
    },
    Uncheck {
        reference: JsonString,
    },
    Fill {
        reference: JsonString,
        text: String,
    },
    Type {
        reference: JsonString,
        text: String,
    },
    Press {
        reference: Option<JsonString>,
        key: String,
    },
    Drag(Drag),
    Select {
        reference: JsonString,
        value: String,
    },
    Scroll {
        reference: Option<JsonString>,
        direction: ScrollWay,
        pixels: u64,
    },
    Upload {
        reference: JsonString,
        file: WireUpload,
    },
}

impl Input {
    pub const fn operation(&self) -> Operation {
        match self {
            Self::Click { .. } => Operation::PageClick,
            Self::Hover { .. } => Operation::PageHover,
            Self::Check { .. } => Operation::PageCheck,
            Self::Uncheck { .. } => Operation::PageUncheck,
            Self::Fill { .. } => Operation::PageFill,
            Self::Type { .. } => Operation::PageType,
            Self::Press { .. } => Operation::PagePress,
            Self::Drag(_) => Operation::PageDrag,
            Self::Select { .. } => Operation::PageSelect,
            Self::Scroll { .. } => Operation::PageScroll,
            Self::Upload { .. } => Operation::PageUpload,
        }
    }

    pub const fn reference(&self) -> Option<&JsonString> {
        match self {
            Self::Click { reference, .. }
            | Self::Press { reference, .. }
            | Self::Scroll { reference, .. } => reference.as_ref(),
            Self::Drag(drag) => drag.reference.as_ref(),
            Self::Hover { reference }
            | Self::Check { reference }
            | Self::Uncheck { reference }
            | Self::Fill { reference, .. }
            | Self::Type { reference, .. }
            | Self::Select { reference, .. }
            | Self::Upload { reference, .. } => Some(reference),
        }
    }

    pub const fn is_gesture(&self) -> bool {
        matches!(self, Self::Drag(_) | Self::Scroll { .. })
    }

    pub const fn reports_value(&self) -> bool {
        matches!(self, Self::Fill { .. } | Self::Type { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedElement {
    pub role: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamedAct {
    Click,
    Fill { text: String },
    Select { value: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedInput {
    pub element: NamedElement,
    pub act: NamedAct,
}

impl NamedInput {
    pub const fn operation(&self) -> Operation {
        match self.act {
            NamedAct::Click => Operation::PageClick,
            NamedAct::Fill { .. } => Operation::PageFill,
            NamedAct::Select { .. } => Operation::PageSelect,
        }
    }

    pub fn on(&self, reference: Ref) -> Input {
        let reference = JsonString::from(reference.to_string());
        match &self.act {
            NamedAct::Click => Input::Click {
                reference: Some(reference),
                at: None,
            },
            NamedAct::Fill { text } => Input::Fill {
                reference,
                text: text.clone(),
            },
            NamedAct::Select { value } => Input::Select {
                reference,
                value: value.clone(),
            },
        }
    }

    pub(crate) fn parse(operation: Operation, arguments: &CheckedArguments) -> Option<Self> {
        arguments.text(ArgumentName::Role)?;
        let act = if operation == Operation::PageClick {
            NamedAct::Click
        } else if operation == Operation::PageFill {
            NamedAct::Fill {
                text: text(arguments, ArgumentName::Text),
            }
        } else if operation == Operation::PageSelect {
            NamedAct::Select {
                value: text(arguments, ArgumentName::Value),
            }
        } else {
            return None;
        };
        Some(Self {
            element: NamedElement {
                role: text(arguments, ArgumentName::Role),
                name: text(arguments, ArgumentName::Name),
            },
            act,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogAnswer {
    Accept { text: Option<String> },
    Dismiss,
}

impl DialogAnswer {
    pub const fn operation(&self) -> Operation {
        match self {
            Self::Accept { .. } => Operation::DialogAccept,
            Self::Dismiss => Operation::DialogDismiss,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Imaging {
    Look {
        reference: Option<JsonString>,
        region: Option<ImageBox>,
    },
    Match {
        boxes: Vec<ImageBox>,
        within: Option<ImageBox>,
        loose: bool,
    },
    Measure {
        area: ImageBox,
    },
    Orient {
        area: ImageBox,
    },
}

impl Imaging {
    pub const fn operation(&self) -> Operation {
        match self {
            Self::Look { .. } => Operation::PageLook,
            Self::Match { .. } => Operation::PageMatch,
            Self::Measure { .. } => Operation::PageMeasure,
            Self::Orient { .. } => Operation::PageOrient,
        }
    }
}

fn sides(value: Option<&Value>) -> Option<Vec<i64>> {
    let Some(Value::Array(items)) = value else {
        return None;
    };
    items
        .iter()
        .map(|item| match item {
            Value::Integer(side) => side.as_i64(),
            Value::Null
            | Value::Bool(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_) => None,
        })
        .collect()
}

fn image_box(value: Option<&Value>) -> Option<ImageBox> {
    match sides(value)?.as_slice() {
        &[x, y, width, height] => Some(ImageBox {
            x,
            y,
            width,
            height,
        }),
        _ => None,
    }
}

fn pair(value: Option<&Value>) -> Option<(i64, i64)> {
    match sides(value)?.as_slice() {
        &[x, y] => Some((x, y)),
        _ => None,
    }
}

fn point(arguments: &CheckedArguments, name: ArgumentName) -> Option<ImagePoint> {
    pair(arguments.get(name)).map(|(x, y)| ImagePoint { x, y })
}

fn text(arguments: &CheckedArguments, name: ArgumentName) -> String {
    arguments
        .text(name)
        .and_then(JsonString::to_utf8)
        .unwrap_or_default()
}

fn reference(arguments: &CheckedArguments) -> Option<JsonString> {
    arguments.text(ArgumentName::Ref).cloned()
}

fn required_reference(arguments: &CheckedArguments) -> JsonString {
    reference(arguments).unwrap_or_else(|| JsonString::from(""))
}

impl Input {
    pub(crate) fn parse(operation: Operation, arguments: &CheckedArguments) -> Option<Self> {
        Some(match operation {
            Operation::PageClick => Self::Click {
                reference: reference(arguments),
                at: point(arguments, ArgumentName::At),
            },
            Operation::PageHover => Self::Hover {
                reference: required_reference(arguments),
            },
            Operation::PageCheck => Self::Check {
                reference: required_reference(arguments),
            },
            Operation::PageUncheck => Self::Uncheck {
                reference: required_reference(arguments),
            },
            Operation::PageFill => Self::Fill {
                reference: required_reference(arguments),
                text: text(arguments, ArgumentName::Text),
            },
            Operation::PageType => Self::Type {
                reference: required_reference(arguments),
                text: text(arguments, ArgumentName::Text),
            },
            Operation::PagePress => Self::Press {
                reference: reference(arguments),
                key: text(arguments, ArgumentName::Key),
            },
            Operation::PageDrag => Self::Drag(Drag {
                reference: reference(arguments),
                to_ref: arguments.text(ArgumentName::ToRef).cloned(),
                from_point: point(arguments, ArgumentName::FromPoint),
                to_point: point(arguments, ArgumentName::ToPoint),
                by: pair(arguments.get(ArgumentName::By)).map(|(x, y)| ImageOffset { x, y }),
                hold: arguments.is_true(ArgumentName::Hold),
                release: arguments.is_true(ArgumentName::Release),
                measure: image_box(arguments.get(ArgumentName::Measure)),
            }),
            Operation::PageSelect => Self::Select {
                reference: required_reference(arguments),
                value: text(arguments, ArgumentName::Value),
            },
            Operation::PageScroll => Self::Scroll {
                reference: reference(arguments),
                direction: ScrollWay::parse(
                    arguments
                        .text(ArgumentName::Direction)
                        .and_then(JsonString::to_utf8)
                        .as_deref(),
                ),
                pixels: arguments
                    .integer(ArgumentName::Pixels)
                    .and_then(Integer::as_i64)
                    .and_then(|pixels| u64::try_from(pixels).ok())
                    .unwrap_or(1),
            },
            Operation::PageUpload => Self::Upload {
                reference: required_reference(arguments),
                file: WireUpload::from_value(arguments.get(ArgumentName::File)?)?,
            },
            Operation::PageFillSecret
            | Operation::PageCaptureSecret
            | Operation::PageCaptureReveal
            | Operation::PageCaptureEnd
            | Operation::RequestStatus
            | Operation::LogsList
            | Operation::LogsExport
            | Operation::UsageReport
            | Operation::DetectionReport
            | Operation::ViewStatus
            | Operation::DiagnosticsCaptureStart
            | Operation::DiagnosticsCaptureStatus
            | Operation::DiagnosticsCaptureStop
            | Operation::DiagnosticsCapturePurge
            | Operation::SecurityStatus
            | Operation::PageGetUrl
            | Operation::PageGetTitle
            | Operation::PageSnapshot
            | Operation::PageOpen
            | Operation::PageReload
            | Operation::PageBack
            | Operation::PageForward
            | Operation::PageFindRole
            | Operation::PageFindLabel
            | Operation::PageFindText
            | Operation::PageGetText
            | Operation::PageGetValue
            | Operation::PageGetAttribute
            | Operation::PageWaitUrl
            | Operation::PageWaitText
            | Operation::PageWaitIdle
            | Operation::PageWaitRef
            | Operation::PageWaitDownload
            | Operation::TabList
            | Operation::TabNew
            | Operation::TabSelect
            | Operation::TabClose
            | Operation::WebSearch
            | Operation::WebFetch
            | Operation::PageRead
            | Operation::PageLook
            | Operation::PageMatch
            | Operation::PageMeasure
            | Operation::PageOrient
            | Operation::PageSave
            | Operation::PageData
            | Operation::DialogAccept
            | Operation::DialogDismiss
            | Operation::TabHandoff
            | Operation::TabTakeBack
            | Operation::MachineSetup
            | Operation::ViewSetup
            | Operation::LabOpen => return None,
        })
    }
}

impl Imaging {
    pub(crate) fn parse(operation: Operation, arguments: &CheckedArguments) -> Option<Self> {
        let area = || image_box(arguments.get(ArgumentName::Box));
        Some(match operation {
            Operation::PageLook => Self::Look {
                reference: reference(arguments),
                region: image_box(arguments.get(ArgumentName::Region)),
            },
            Operation::PageMatch => {
                let Some(Value::Array(boxes)) = arguments.get(ArgumentName::Boxes) else {
                    return None;
                };
                Self::Match {
                    boxes: boxes
                        .iter()
                        .map(|item| image_box(Some(item)))
                        .collect::<Option<_>>()?,
                    within: image_box(arguments.get(ArgumentName::Within)),
                    loose: arguments.is_true(ArgumentName::Loose),
                }
            }
            Operation::PageMeasure => Self::Measure { area: area()? },
            Operation::PageOrient => Self::Orient { area: area()? },
            Operation::RequestStatus
            | Operation::LogsList
            | Operation::LogsExport
            | Operation::UsageReport
            | Operation::DetectionReport
            | Operation::ViewStatus
            | Operation::DiagnosticsCaptureStart
            | Operation::DiagnosticsCaptureStatus
            | Operation::DiagnosticsCaptureStop
            | Operation::DiagnosticsCapturePurge
            | Operation::SecurityStatus
            | Operation::PageGetUrl
            | Operation::PageGetTitle
            | Operation::PageSnapshot
            | Operation::PageOpen
            | Operation::PageReload
            | Operation::PageBack
            | Operation::PageForward
            | Operation::PageFindRole
            | Operation::PageFindLabel
            | Operation::PageFindText
            | Operation::PageGetText
            | Operation::PageGetValue
            | Operation::PageGetAttribute
            | Operation::PageWaitUrl
            | Operation::PageWaitText
            | Operation::PageWaitIdle
            | Operation::PageWaitRef
            | Operation::PageWaitDownload
            | Operation::TabList
            | Operation::TabNew
            | Operation::TabSelect
            | Operation::TabClose
            | Operation::WebSearch
            | Operation::WebFetch
            | Operation::PageRead
            | Operation::PageSave
            | Operation::PageData
            | Operation::PageClick
            | Operation::PageHover
            | Operation::PageCheck
            | Operation::PageUncheck
            | Operation::PageFill
            | Operation::PageFillSecret
            | Operation::PageCaptureSecret
            | Operation::PageCaptureReveal
            | Operation::PageCaptureEnd
            | Operation::PageType
            | Operation::PagePress
            | Operation::PageDrag
            | Operation::PageSelect
            | Operation::PageScroll
            | Operation::PageUpload
            | Operation::DialogAccept
            | Operation::DialogDismiss
            | Operation::TabHandoff
            | Operation::TabTakeBack
            | Operation::MachineSetup
            | Operation::ViewSetup
            | Operation::LabOpen => return None,
        })
    }
}
