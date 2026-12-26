use betake_protocol::{Integer, JsonString, Object, Value, is_printable};

use crate::argument::{ArgumentName, WIRE_INTEGER_LIMIT};
use crate::command::Command;
use crate::operation::Operation;
use crate::python_text::{code_points, is_space};
use crate::secret::SecretKind;

pub const HANDOFF_REASON_CHARS: usize = 200;
pub const HANDOFF_MAX_TIMEOUT_MS: u64 = 60 * 60_000;
pub const CAPTURE_LABEL_CHARS: usize = 128;

const DRAG_ENDS: &[ArgumentName] = &[
    ArgumentName::By,
    ArgumentName::FromPoint,
    ArgumentName::Ref,
    ArgumentName::ToPoint,
    ArgumentName::ToRef,
];

const ROLE_NEEDS_NAME: Check = Check::Needs {
    argument: ArgumentName::Role,
    needs: ArgumentName::Name,
    refusal: "--role needs --name NAME, the whole name or part of it",
};
const NAME_NEEDS_ROLE: Check = Check::Needs {
    argument: ArgumentName::Name,
    needs: ArgumentName::Role,
    refusal: "--name needs --role ROLE",
};
const NAME_NOT_BLANK: Check = Check::NotBlank {
    argument: ArgumentName::Name,
    refusal: "--name is blank; give the whole name or part of it",
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Needs {
        argument: ArgumentName,
        needs: ArgumentName,
        refusal: &'static str,
    },
    OnlyWith {
        switch: ArgumentName,
        argument: ArgumentName,
        texts: &'static [&'static str],
        refusal: &'static str,
    },
    AnyOf {
        arguments: &'static [ArgumentName],
        refusal: &'static str,
    },
    AtMost {
        argument: ArgumentName,
        maximum: u64,
        refusal: &'static str,
    },
    DataPath {
        argument: ArgumentName,
    },
    NotBlank {
        argument: ArgumentName,
        refusal: &'static str,
    },
    FollowsRef {
        argument: ArgumentName,
        refusal: &'static str,
    },
    HandoffReason,
    KeyIsNotRef,
    DragEnds,
    SecretKind,
    CaptureLabel,
}

pub trait DataPathSyntax {
    fn check(&self, path: &JsonString) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("{0} must be valid UTF-8")]
    NotUtf8(String),
    #[error("arguments are mutually exclusive: {}", names(.0))]
    Exclusive(Vec<ArgumentName>),
    #[error("{0}")]
    Rule(&'static str),
    #[error("{0}")]
    DataPath(String),
}

fn names(names: &[ArgumentName]) -> String {
    names
        .iter()
        .map(|name| name.name())
        .collect::<Vec<_>>()
        .join(", ")
}

impl Operation {
    pub const fn checks(self) -> &'static [Check] {
        match self {
            Self::PageData => &[
                Check::Needs {
                    argument: ArgumentName::Path,
                    needs: ArgumentName::Source,
                    refusal: "--path needs a SOURCE",
                },
                Check::DataPath {
                    argument: ArgumentName::Path,
                },
            ],
            Self::PageFindRole => &[
                Check::OnlyWith {
                    switch: ArgumentName::WithUrl,
                    argument: ArgumentName::Role,
                    texts: &["link", "img"],
                    refusal: "--with-url requires ROLE to be link or img",
                },
                NAME_NOT_BLANK,
            ],
            Self::TabHandoff => &[
                Check::HandoffReason,
                Check::AtMost {
                    argument: ArgumentName::TimeoutMs,
                    maximum: HANDOFF_MAX_TIMEOUT_MS,
                    refusal: "--timeout must not exceed 60 minutes for a handoff",
                },
            ],
            Self::PageClick => &[
                Check::AnyOf {
                    arguments: &[ArgumentName::Ref, ArgumentName::At, ArgumentName::Role],
                    refusal: "click needs a @REF, --at X,Y, or --role ROLE with --name NAME",
                },
                ROLE_NEEDS_NAME,
                NAME_NEEDS_ROLE,
                NAME_NOT_BLANK,
            ],
            Self::PageFill => &[
                Check::FollowsRef {
                    argument: ArgumentName::Text,
                    refusal: "TEXT is missing after @REF",
                },
                Check::AnyOf {
                    arguments: &[ArgumentName::Ref, ArgumentName::Role],
                    refusal: "fill needs a @REF, or --role ROLE with --name NAME",
                },
                ROLE_NEEDS_NAME,
                NAME_NEEDS_ROLE,
                NAME_NOT_BLANK,
            ],
            Self::PageSelect => &[
                Check::FollowsRef {
                    argument: ArgumentName::Value,
                    refusal: "VALUE is missing after @REF",
                },
                Check::AnyOf {
                    arguments: &[ArgumentName::Ref, ArgumentName::Role],
                    refusal: "select needs a @REF, or --role ROLE with --name NAME",
                },
                ROLE_NEEDS_NAME,
                NAME_NEEDS_ROLE,
                NAME_NOT_BLANK,
            ],
            Self::PagePress => &[Check::KeyIsNotRef],
            Self::PageDrag => &[Check::DragEnds],
            Self::PageFillSecret => &[Check::SecretKind],
            Self::PageCaptureSecret => &[Check::CaptureLabel],
            Self::WebSearch
            | Self::WebFetch
            | Self::PageOpen
            | Self::PageBack
            | Self::PageForward
            | Self::PageReload
            | Self::PageRead
            | Self::PageSnapshot
            | Self::PageLook
            | Self::PageMatch
            | Self::PageMeasure
            | Self::PageOrient
            | Self::PageSave
            | Self::PageFindLabel
            | Self::PageFindText
            | Self::PageHover
            | Self::PageCheck
            | Self::PageUncheck
            | Self::PageType
            | Self::PageScroll
            | Self::PageUpload
            | Self::DialogAccept
            | Self::DialogDismiss
            | Self::PageWaitRef
            | Self::PageWaitUrl
            | Self::PageWaitText
            | Self::PageWaitIdle
            | Self::PageWaitDownload
            | Self::PageGetUrl
            | Self::PageGetTitle
            | Self::PageGetText
            | Self::PageGetValue
            | Self::PageGetAttribute
            | Self::TabList
            | Self::TabNew
            | Self::TabSelect
            | Self::TabClose
            | Self::TabTakeBack
            | Self::LabOpen
            | Self::LogsList
            | Self::LogsExport
            | Self::RequestStatus
            | Self::DetectionReport
            | Self::UsageReport
            | Self::MachineSetup
            | Self::ViewSetup
            | Self::ViewStatus
            | Self::SecurityStatus
            | Self::DiagnosticsCaptureStart
            | Self::DiagnosticsCaptureStatus
            | Self::DiagnosticsCaptureStop
            | Self::DiagnosticsCapturePurge
            | Self::PageCaptureReveal
            | Self::PageCaptureEnd => &[],
        }
    }
}

fn given(arguments: &Object, name: ArgumentName) -> bool {
    arguments.get(name.name()).is_some()
}

fn is_true(arguments: &Object, name: ArgumentName) -> bool {
    arguments.get(name.name()) == Some(&Value::Bool(true))
}

fn supplied(arguments: &Object, name: ArgumentName) -> bool {
    given(arguments, name) && arguments.get(name.name()) != Some(&Value::Bool(false))
}

fn text(arguments: &Object, name: ArgumentName) -> Option<&JsonString> {
    if let Some(Value::String(text)) = arguments.get(name.name()) {
        Some(text)
    } else {
        None
    }
}

fn exceeds(integer: &Integer, maximum: u64) -> bool {
    let digits = integer.as_str();
    digits
        .parse::<u64>()
        .map_or(!digits.starts_with('-'), |value| value > maximum)
}

fn refuse_unless(accepted: bool, refusal: &'static str) -> Result<(), Refusal> {
    if accepted {
        Ok(())
    } else {
        Err(Refusal::Rule(refusal))
    }
}

const REF_PREFIX: &str = "@e";

fn is_ref_shaped(text: &JsonString) -> bool {
    text.units()
        .iter()
        .copied()
        .take(REF_PREFIX.len())
        .eq(REF_PREFIX.encode_utf16())
}

pub fn is_ref(text: &JsonString) -> bool {
    let Some(number) = text
        .to_utf8()
        .and_then(|text| text.strip_prefix(REF_PREFIX).map(str::to_owned))
    else {
        return false;
    };
    number.bytes().all(|digit| digit.is_ascii_digit())
        && !number.starts_with('0')
        && number
            .parse::<u64>()
            .is_ok_and(|number| number <= WIRE_INTEGER_LIMIT)
}

fn is_utf8(value: &Value) -> bool {
    match value {
        Value::String(text) => text.to_utf8().is_some(),
        Value::Array(items) => items.iter().all(is_utf8),
        Value::Object(fields) => fields.iter().all(|(_, value)| is_utf8(value)),
        Value::Null | Value::Bool(_) | Value::Integer(_) | Value::Float(_) => true,
    }
}

fn handoff_reason(arguments: &Object) -> Result<(), Refusal> {
    let Some(reason) = text(arguments, ArgumentName::Reason) else {
        return Ok(());
    };
    refuse_unless(
        !code_points(reason).all(is_space) && code_points(reason).count() <= HANDOFF_REASON_CHARS,
        "REASON must be 1 to 200 characters",
    )
}

pub fn is_capture_label(label: &JsonString) -> bool {
    let points: Vec<u32> = code_points(label).collect();
    let first = points.iter().position(|point| !is_space(*point));
    let last = points.iter().rposition(|point| !is_space(*point));
    let Some(kept) = first
        .zip(last)
        .and_then(|(first, last)| points.get(first..=last))
    else {
        return false;
    };
    kept.len() <= CAPTURE_LABEL_CHARS && kept.iter().copied().all(is_printable)
}

fn drag_ends(arguments: &Object) -> Result<(), Refusal> {
    let has = |name| given(arguments, name);
    if is_true(arguments, ArgumentName::Release) {
        refuse_unless(
            !is_true(arguments, ArgumentName::Hold) && !DRAG_ENDS.iter().copied().any(has),
            "drag --release takes no ref, point, offset or --hold",
        )
    } else if !has(ArgumentName::Ref) {
        refuse_unless(
            !has(ArgumentName::ToRef) && has(ArgumentName::ToPoint) != has(ArgumentName::By),
            "drag without a @REF needs --to X,Y or --by DX,DY, from --from X,Y or from where \
             drag --hold holds the button",
        )
    } else {
        refuse_unless(
            has(ArgumentName::ToRef) != has(ArgumentName::By),
            "drag needs a destination @REF or --by, not both",
        )?;
        refuse_unless(
            !has(ArgumentName::ToPoint) || has(ArgumentName::ToRef),
            "--to needs a destination @REF",
        )
    }
}

impl Check {
    pub fn evaluate(self, arguments: &Object, paths: &impl DataPathSyntax) -> Result<(), Refusal> {
        match self {
            Self::Needs {
                argument,
                needs,
                refusal,
            } => refuse_unless(
                !given(arguments, argument) || given(arguments, needs),
                refusal,
            ),
            Self::OnlyWith {
                switch,
                argument,
                texts,
                refusal,
            } => refuse_unless(
                !is_true(arguments, switch)
                    || text(arguments, argument).is_some_and(|given| {
                        texts
                            .iter()
                            .any(|accepted| *given == JsonString::from(*accepted))
                    }),
                refusal,
            ),
            Self::AnyOf {
                arguments: names,
                refusal,
            } => refuse_unless(names.iter().any(|name| given(arguments, *name)), refusal),
            Self::AtMost {
                argument,
                maximum,
                refusal,
            } => match arguments.get(argument.name()) {
                Some(Value::Integer(integer)) => refuse_unless(!exceeds(integer, maximum), refusal),
                Some(
                    Value::Null
                    | Value::Bool(_)
                    | Value::Float(_)
                    | Value::String(_)
                    | Value::Array(_)
                    | Value::Object(_),
                )
                | None => Ok(()),
            },
            Self::DataPath { argument } => text(arguments, argument)
                .map_or(Ok(()), |path| paths.check(path).map_err(Refusal::DataPath)),
            Self::NotBlank { argument, refusal } => refuse_unless(
                text(arguments, argument).is_none_or(|text| !code_points(text).all(is_space)),
                refusal,
            ),
            Self::FollowsRef { argument, refusal } => refuse_unless(
                given(arguments, ArgumentName::Ref)
                    || !text(arguments, argument).is_some_and(is_ref),
                refusal,
            ),
            Self::HandoffReason => handoff_reason(arguments),
            Self::KeyIsNotRef => match text(arguments, ArgumentName::Key) {
                Some(key) if is_ref(key) => Err(Refusal::Rule("KEY is missing after @REF")),
                Some(key) if is_ref_shaped(key) => {
                    Err(Refusal::Rule("@REF must be a broker ref such as @e1"))
                }
                Some(_) | None => Ok(()),
            },
            Self::DragEnds => drag_ends(arguments),
            Self::CaptureLabel => text(arguments, ArgumentName::Label).map_or(Ok(()), |label| {
                refuse_unless(
                    is_capture_label(label),
                    "LABEL must be 1 to 128 printable characters",
                )
            }),
            Self::SecretKind => match text(arguments, ArgumentName::Secret)
                .and_then(JsonString::to_utf8)
                .map(|kind| SecretKind::parse(&kind))
            {
                Some(Err(error)) => Err(Refusal::Rule(error.refusal())),
                Some(Ok(_)) | None => Ok(()),
            },
        }
    }
}

impl Command {
    pub fn check(&self, arguments: &Object, paths: &impl DataPathSyntax) -> Result<(), Refusal> {
        if let Some((name, _)) = arguments.iter().find(|(_, value)| !is_utf8(value)) {
            return Err(Refusal::NotUtf8(name.to_string()));
        }
        for group in self.exclusive {
            let named: Vec<ArgumentName> = group
                .iter()
                .copied()
                .filter(|name| supplied(arguments, *name))
                .collect();
            if named.len() > 1 {
                return Err(Refusal::Exclusive(named));
            }
        }
        self.operation
            .checks()
            .iter()
            .try_for_each(|check| check.evaluate(arguments, paths))
    }
}
