use crate::named::named;

named! {
    pub enum ArgumentName {
        At = "at",
        BeforeSequence = "before_sequence",
        Box = "box",
        Boxes = "boxes",
        By = "by",
        ByLaunch = "by_launch",
        Debug = "debug",
        Direction = "direction",
        Download = "download",
        DurationMs = "duration_ms",
        Engine = "engine",
        Failed = "failed",
        File = "file",
        Find = "find",
        FromByte = "from_byte",
        FromPoint = "from_point",
        Full = "full",
        Hold = "hold",
        Idle = "idle",
        Interactive = "interactive",
        Item = "item",
        Json = "json",
        Key = "key",
        Label = "label",
        Limit = "limit",
        Loose = "loose",
        Measure = "measure",
        Name = "name",
        NextFailure = "next_failure",
        Operation = "operation",
        Path = "path",
        Pixels = "pixels",
        Private = "private",
        Purpose = "purpose",
        Query = "query",
        QueueTimeoutMs = "queue_timeout_ms",
        Reason = "reason",
        Ref = "ref",
        Region = "region",
        Release = "release",
        RequestId = "request_id",
        Role = "role",
        Secret = "secret",
        SinceMs = "since_ms",
        Source = "source",
        State = "state",
        TabId = "tab_id",
        Text = "text",
        TimeoutMs = "timeout_ms",
        ToPoint = "to_point",
        ToRef = "to_ref",
        Url = "url",
        UrlGlob = "url_glob",
        Urls = "urls",
        Value = "value",
        Via = "via",
        WithUrl = "with_url",
        Within = "within",
    }
}

pub const POINTER_COORDINATE_LIMIT: u32 = 100_000;
pub const WIRE_INTEGER_LIMIT: u64 = (1 << 53) - 1;
pub const BROWSER_TIMER_LIMIT_MS: u64 = (1 << 31) - 1;

const fn on_the_wire(value: u64) -> bool {
    value > 0 && value <= WIRE_INTEGER_LIMIT
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Count(u64);

impl Count {
    pub const WIRE_LIMIT: Self = Self::of(WIRE_INTEGER_LIMIT);

    pub const fn new(value: u64) -> Option<Self> {
        if on_the_wire(value) {
            Some(Self(value))
        } else {
            None
        }
    }

    pub(crate) const fn of(value: u64) -> Self {
        assert!(on_the_wire(value), "a count is positive and fits the wire");
        Self(value)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Milliseconds(u64);

impl Milliseconds {
    pub const WIRE_LIMIT: Self = Self::of(WIRE_INTEGER_LIMIT);
    pub const BROWSER_TIMER_LIMIT: Self = Self::of(BROWSER_TIMER_LIMIT_MS);

    pub const fn new(value: u64) -> Option<Self> {
        if on_the_wire(value) {
            Some(Self(value))
        } else {
            None
        }
    }

    pub(crate) const fn of(value: u64) -> Self {
        assert!(
            on_the_wire(value),
            "a duration is at least one millisecond and fits the wire"
        );
        Self(value)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueType {
    Text,
    Ref,
    Url,
    Identifier,
    PositiveInteger {
        maximum: Count,
        default: Option<Count>,
    },
    NonNegativeInteger {
        maximum: Count,
    },
    Duration {
        maximum: Milliseconds,
        default: Option<Milliseconds>,
    },
    Choice {
        choices: &'static [&'static str],
        default: Option<&'static str>,
    },
    Point,
    Offset,
    Box,
    File,
    Engine,
}

impl ValueType {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Ref => "ref",
            Self::Url => "url",
            Self::Identifier => "identifier",
            Self::PositiveInteger { .. } => "positive_integer",
            Self::NonNegativeInteger { .. } => "non_negative_integer",
            Self::Duration { .. } => "duration",
            Self::Choice { .. } => "choice",
            Self::Point => "point",
            Self::Offset => "offset",
            Self::Box => "box",
            Self::File => "file",
            Self::Engine => "engine",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Required,
    Optional,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Positional {
        metavar: &'static str,
        value: ValueType,
        need: Need,
    },
    Repeated {
        metavar: &'static str,
        value: ValueType,
        max_items: Count,
    },
    Named {
        flag: &'static str,
        metavar: &'static str,
        value: ValueType,
        need: Need,
    },
    Switch {
        flag: &'static str,
        need: Need,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Argument {
    pub name: ArgumentName,
    pub shape: Shape,
}

impl Argument {
    pub const fn need(&self) -> Need {
        match self.shape {
            Shape::Positional { need, .. }
            | Shape::Named { need, .. }
            | Shape::Switch { need, .. } => need,
            Shape::Repeated { .. } => Need::Required,
        }
    }

    pub const fn flag(&self) -> Option<&'static str> {
        match self.shape {
            Shape::Named { flag, .. } | Shape::Switch { flag, .. } => Some(flag),
            Shape::Positional { .. } | Shape::Repeated { .. } => None,
        }
    }

    pub const fn value(&self) -> Option<ValueType> {
        match self.shape {
            Shape::Positional { value, .. }
            | Shape::Repeated { value, .. }
            | Shape::Named { value, .. } => Some(value),
            Shape::Switch { .. } => None,
        }
    }

    pub fn usage(&self) -> String {
        self.usage_naming(None)
    }

    pub fn usage_naming(&self, values: Option<&str>) -> String {
        let usage = match self.shape {
            Shape::Repeated { metavar, .. } => {
                let metavar = values.unwrap_or(metavar);
                return format!("{metavar} [{metavar}...]");
            }
            Shape::Positional { metavar, .. } => values.unwrap_or(metavar).to_owned(),
            Shape::Named { flag, metavar, .. } => format!("{flag} {}", values.unwrap_or(metavar)),
            Shape::Switch { flag, .. } => flag.to_owned(),
        };
        match self.need() {
            Need::Required => usage,
            Need::Optional => format!("[{usage}]"),
        }
    }
}

named! {
    pub enum CommonOption {
        Full = "full",
        Tab = "tab",
        Timeout = "timeout",
        QueueTimeout = "queue_timeout",
        Json = "json",
        Debug = "debug",
    }
}

impl CommonOption {
    pub const fn argument(self) -> &'static Argument {
        match self {
            Self::Full => &Argument {
                name: ArgumentName::Full,
                shape: Shape::Switch {
                    flag: "--full",
                    need: Need::Optional,
                },
            },
            Self::Tab => &Argument {
                name: ArgumentName::TabId,
                shape: Shape::Named {
                    flag: "--tab",
                    metavar: "TAB_ID",
                    value: ValueType::Identifier,
                    need: Need::Optional,
                },
            },
            Self::Timeout => &Argument {
                name: ArgumentName::TimeoutMs,
                shape: Shape::Named {
                    flag: "--timeout",
                    metavar: "DURATION",
                    value: ValueType::Duration {
                        maximum: Milliseconds::BROWSER_TIMER_LIMIT,
                        default: None,
                    },
                    need: Need::Optional,
                },
            },
            Self::QueueTimeout => {
                const {
                    &Argument {
                        name: ArgumentName::QueueTimeoutMs,
                        shape: Shape::Named {
                            flag: "--queue-timeout",
                            metavar: "DURATION",
                            value: ValueType::Duration {
                                maximum: Milliseconds::WIRE_LIMIT,
                                default: Some(Milliseconds::of(120_000)),
                            },
                            need: Need::Optional,
                        },
                    }
                }
            }
            Self::Json => &Argument {
                name: ArgumentName::Json,
                shape: Shape::Switch {
                    flag: "--json",
                    need: Need::Optional,
                },
            },
            Self::Debug => &Argument {
                name: ArgumentName::Debug,
                shape: Shape::Switch {
                    flag: "--debug",
                    need: Need::Optional,
                },
            },
        }
    }

    pub const fn summary(self) -> Option<&'static str> {
        match self {
            Self::Full | Self::Tab => None,
            Self::Timeout => Some("Limit how long the command runs once started."),
            Self::QueueTimeout => Some("Limit how long the command waits to start."),
            Self::Json => Some("Print the result as JSON."),
            Self::Debug => Some("Print a request trace to stderr."),
        }
    }
}
