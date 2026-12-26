use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::marker::PhantomData;

use betake_protocol::{Object, Value};
use bytes::Bytes;

use crate::error::Violation;
use crate::ids::{DeadlineMs, ElementTarget, HoldId, RequestId, SessionKey, StreamId, TabId};
use crate::json::Json;
use crate::types::{self, AdapterError, Capability};
use crate::wire::{
    AttachmentsIn, AttachmentsOut, Fields, Shape, Wire, as_object, expect_keys, impl_fields,
    read_field, string_value, text, wire_enum,
};

pub type Outcome<T> = Result<T, AdapterError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEffect {
    None,
    OpensStream(TabId),
    ClosesStream(StreamId),
    OpensHold(TabId),
    ReleasesHold(HoldId),
}

pub trait Call: Fields + Clone {
    const OPERATION: Operation;
    type Output: Wire;

    fn effect(&self) -> SessionEffect;
    fn into_any(self) -> AnyCall;
    fn wrap(outcome: Outcome<Self::Output>) -> AnyOutcome;
    fn claim(outcome: Box<AnyOutcome>) -> Result<Outcome<Self::Output>, Box<AnyOutcome>>;
}

#[derive(Debug, PartialEq, Eq)]
pub struct Responder<C> {
    id: RequestId,
    deadline: Option<DeadlineMs>,
    pub(crate) session: SessionKey,
    call: PhantomData<fn() -> C>,
}

impl<C> Responder<C> {
    pub(crate) fn new(id: RequestId, deadline: Option<DeadlineMs>, session: SessionKey) -> Self {
        Self {
            id,
            deadline,
            session,
            call: PhantomData,
        }
    }

    pub fn id(&self) -> RequestId {
        self.id
    }

    pub fn deadline(&self) -> Option<DeadlineMs> {
        self.deadline
    }
}

#[derive(Debug)]
pub struct Incoming<C> {
    pub call: C,
    pub responder: Responder<C>,
}

macro_rules! ordered_flag {
    () => {
        false
    };
    (ordered) => {
        true
    };
}

macro_rules! effect_or_none {
    ($call:ident) => {{
        let _ = $call;
        SessionEffect::None
    }};
    ($call:ident, $effect:expr) => {
        ($effect)($call)
    };
}

macro_rules! operations {
    ($(
        $(#[$flag:ident])*
        $name:ident = $text:literal [$($capability:ident),+]
        { $($field:ident : $ty:ty),* $(,)? } -> $output:ty $(, effect $effect:expr)?;
    )*) => {
        wire_enum! {
            Operation { $($name = $text),* }
        }

        impl Operation {
            pub const fn capabilities(self) -> &'static [Capability] {
                match self {
                    $(Self::$name => &[$(Capability::$capability),+],)*
                }
            }

            pub fn ordered(self) -> bool {
                match self {
                    $(Self::$name => ordered_flag!($($flag)*),)*
                }
            }

            pub fn argument_shapes(self) -> Vec<(&'static str, Shape)> {
                match self {
                    $(Self::$name => <$name as Fields>::field_shapes(),)*
                }
            }

            pub fn failed(self, error: AdapterError) -> AnyOutcome {
                match self {
                    $(Self::$name => AnyOutcome::$name(Err(error)),)*
                }
            }

            pub fn output_shape(self) -> Shape {
                match self {
                    $(Self::$name => <$output as Wire>::shape(),)*
                }
            }
        }

        $(
            #[derive(Debug, Clone, PartialEq)]
            pub struct $name {
                $(pub $field: $ty,)*
            }

            impl_fields!($name { $($field : $ty),* });

            impl Call for $name {
                const OPERATION: Operation = Operation::$name;
                type Output = $output;

                fn effect(&self) -> SessionEffect {
                    effect_or_none!(self $(, $effect)?)
                }

                fn into_any(self) -> AnyCall {
                    AnyCall::$name(self)
                }

                fn wrap(outcome: Outcome<Self::Output>) -> AnyOutcome {
                    AnyOutcome::$name(outcome)
                }

                fn claim(
                    outcome: Box<AnyOutcome>,
                ) -> Result<Outcome<Self::Output>, Box<AnyOutcome>> {
                    if let AnyOutcome::$name(outcome) = *outcome {
                        Ok(outcome)
                    } else {
                        Err(outcome)
                    }
                }
            }
        )*

        #[derive(Debug, Clone, PartialEq)]
        pub enum AnyCall {
            $($name($name),)*
        }

        impl AnyCall {
            pub fn operation(&self) -> Operation {
                match self {
                    $(Self::$name(_) => Operation::$name,)*
                }
            }

            pub fn effect(&self) -> SessionEffect {
                match self {
                    $(Self::$name(call) => call.effect(),)*
                }
            }

            pub(crate) fn write_arguments(&self, out: &mut AttachmentsOut) -> Value {
                let mut object = Object::new();
                match self {
                    $(Self::$name(call) => call.write_fields(&mut object, out),)*
                }
                Value::Object(object)
            }

            pub(crate) fn read(
                operation: Operation,
                value: &Value,
                input: &mut AttachmentsIn,
            ) -> Result<Self, Violation> {
                let object = as_object(value, "arguments")?;
                Ok(match operation {
                    $(Operation::$name => Self::$name(
                        <$name as Fields>::read_fields(object, input, &[])
                            .map_err(|violation| violation.within($text))?,
                    ),)*
                })
            }

            pub(crate) fn receive(
                self,
                id: RequestId,
                deadline: Option<DeadlineMs>,
                session: SessionKey,
            ) -> Received {
                match self {
                    $(Self::$name(call) => Received::$name(Incoming {
                        call,
                        responder: Responder::new(id, deadline, session),
                    }),)*
                }
            }
        }

        #[derive(Debug, Clone, PartialEq)]
        pub enum AnyOutcome {
            $($name(Outcome<$output>),)*
        }

        impl AnyOutcome {
            pub fn operation(&self) -> Operation {
                match self {
                    $(Self::$name(_) => Operation::$name,)*
                }
            }

            pub fn failure(&self) -> Option<&AdapterError> {
                match self {
                    $(Self::$name(outcome) => outcome.as_ref().err(),)*
                }
            }

            pub(crate) fn write(&self, object: &mut Object, out: &mut AttachmentsOut) {
                match self {
                    $(Self::$name(outcome) => write_outcome(outcome, object, out),)*
                }
            }

            pub(crate) fn read(
                operation: Operation,
                object: &Object,
                input: &mut AttachmentsIn,
                extra: &[&str],
            ) -> Result<Self, Violation> {
                Ok(match operation {
                    $(Operation::$name => Self::$name(read_outcome(object, input, extra)
                        .map_err(|violation| violation.within(concat!($text, " result")))?),)*
                })
            }
        }

        #[derive(Debug)]
        pub enum Received {
            $($name(Incoming<$name>),)*
        }

        impl Received {
            pub fn operation(&self) -> Operation {
                match self {
                    $(Self::$name(_) => Operation::$name,)*
                }
            }

            pub fn id(&self) -> RequestId {
                match self {
                    $(Self::$name(incoming) => incoming.responder.id,)*
                }
            }
        }
    };
}

pub(crate) const SUCCEEDED: &str = "succeeded";
pub(crate) const FAILED: &str = "failed";

fn write_outcome<T: Wire>(outcome: &Outcome<T>, object: &mut Object, out: &mut AttachmentsOut) {
    match outcome {
        Ok(value) => {
            object.insert("status", string_value(SUCCEEDED));
            object.insert("result", value.to_wire(out));
        }
        Err(error) => {
            object.insert("status", string_value(FAILED));
            object.insert("error", error.to_wire(out));
        }
    }
}

fn read_outcome<T: Wire>(
    object: &Object,
    input: &mut AttachmentsIn,
    extra: &[&str],
) -> Result<Outcome<T>, Violation> {
    let status = object
        .get("status")
        .map(text)
        .transpose()?
        .unwrap_or_default();
    match status.as_str() {
        SUCCEEDED => {
            expect_keys(object, &["status", "result"], extra)?;
            read_field(object, "result", input).map(Ok)
        }
        FAILED => {
            expect_keys(object, &["status", "error"], extra)?;
            read_field(object, "error", input).map(Err)
        }
        _ => Err(crate::error::invalid(
            "result status must be succeeded or failed",
        )),
    }
}

operations! {
    Start = "start" [Core] {} -> ();
    Stop = "stop" [Core] {} -> ();
    Recover = "recover" [Core] {} -> ();
    CheckHealth = "check_health" [Core] {} -> ();
    Sync = "sync" [Core] {} -> ();
    CreateTab = "create_tab" [Core] { url: Option<String>, tab_id: Option<TabId>, jar: Option<String> } -> types::Tab;
    Navigate = "navigate" [Core] { tab_id: TabId, url: String, wait_until: types::LoadState } -> types::Tab;
    TraverseHistory = "traverse_history" [Core] { tab_id: TabId, direction: types::HistoryDirection, wait_until: types::LoadState } -> types::Tab;
    Reload = "reload" [Core] { tab_id: TabId, wait_until: types::LoadState } -> types::Tab;
    GetUrl = "get_url" [Core] { tab_id: TabId } -> String;
    GetTitle = "get_title" [Core] { tab_id: TabId } -> String;
    CloseTab = "close_tab" [Core] { tab_id: TabId } -> ();
    Settle = "settle" [Core] { tab_id: TabId, include_frames: bool, quiet_ms: i64, timeout_ms: i64 } -> ();
    Capture = "capture" [Observe] { tab_id: TabId, target: Option<ElementTarget> } -> types::PageSnapshot;
    Find = "find" [Observe] { tab_id: TabId, kind: types::LookupKind, query: String, name: Option<String>, limit: Option<i64> } -> Vec<types::ElementMatch>;
    ResolveUrl = "resolve_url" [Observe] { tab_id: TabId, target: ElementTarget } -> Option<String>;
    WaitForElement = "wait_for_element" [Observe] { tab_id: TabId, target: ElementTarget, state: types::ElementWaitState, timeout_ms: i64 } -> ();
    WaitForUrl = "wait_for_url" [Observe] { tab_id: TabId, url_glob: String, timeout_ms: i64 } -> ();
    WaitForText = "wait_for_text" [Observe] { tab_id: TabId, text: String, timeout_ms: i64 } -> ();
    ReadRenderedText = "read_rendered_text" [Observe] { tab_id: TabId, target: Option<ElementTarget>, controls: Vec<ElementTarget>, media: Vec<ElementTarget> } -> types::RenderedText;
    InspectElement = "inspect_element" [Observe] { tab_id: TabId, target: ElementTarget, kind: types::ElementInspectionKind, attribute_name: Option<String> } -> types::ElementInspection;
    Inertness = "inertness" [Observe] { tab_id: TabId, dialogs: Vec<ElementTarget> } -> types::Inertness;
    ConsentHandlerBusy = "consent_handler_busy" [Observe] { tab_id: TabId } -> bool;
    BehindDialog = "behind_dialog" [Observe] { tab_id: TabId, dialog: ElementTarget, targets: Vec<ElementTarget> } -> Vec<bool>;
    SameElements = "same_elements" [Observe] { tab_id: TabId, known: Vec<ElementTarget>, found: Vec<ElementTarget> } -> Vec<Option<i64>>;
    RowTexts = "row_texts" [Observe] { tab_id: TabId, targets: Vec<ElementTarget> } -> Vec<Option<String>>;
    Geometry = "geometry" [Observe] { tab_id: TabId, targets: Vec<ElementTarget>, shown: bool } -> types::Geometry;
    FinishAnimations = "finish_animations" [Observe] { tab_id: TabId, around: ElementTarget, margin_px: i64, timeout_ms: i64 } -> bool;
    ShownDocument = "shown_document" [Observe] { tab_id: TabId } -> types::ShownDocument;
    ShownFile = "shown_file" [Observe] { tab_id: TabId } -> Option<types::ShownFile>;
    RunPageScript = "run_page_script" [PageScript] { tab_id: TabId, script: String, argument: Json } -> Json;
    PageData = "page_data" [PageData] { tab_id: TabId, quiet_ms: i64, hold_ms: i64, timeout_ms: i64 } -> types::PageData;
    FindMedia = "find_media" [PageData] { tab_id: TabId, target: ElementTarget } -> types::Media;
    ReceivedMedia = "received_media" [PageData] { tab_id: TabId, url: String } -> Option<types::MediaBody>;
    RequestMedia = "request_media" [PageData] { tab_id: TabId, url: String } -> types::MediaBody;
    ReadPageSignals = "read_page_signals" [PageSignals] { tab_id: TabId, load: types::PageLoad } -> types::PageSignals;
    ReadCurrentPageSignals = "read_current_page_signals" [PageSignals] { tab_id: TabId } -> types::PageSignals;
    ClickChallengeCheckbox = "click_challenge_checkbox" [PageSignals] { tab_id: TabId } -> bool;
    CaptureView = "capture_view" [View] { tab_id: TabId, target: Option<ElementTarget>, marks: Vec<ElementTarget>, media: Vec<ElementTarget>, region: Option<types::Bounds>, redact_targets: Vec<ElementTarget> } -> types::View;
    CapturePixels = "capture_pixels" [View] { tab_id: TabId, r#box: types::Bounds } -> Option<Bytes>;
    Click = "click" [Input] { tab_id: TabId, target: ElementTarget, point: Option<types::Point> } -> ();
    ClickAt = "click_at" [Input] { tab_id: TabId, point: types::Point, scroll: types::Point, watch: Option<types::Bounds> } -> Option<Bytes>;
    DragAt = "drag_at" [Input] { tab_id: TabId, start: types::Point, end: types::Point, scroll: types::Point, hold: bool } -> ();
    Drag = "drag" [Input] { tab_id: TabId, target: ElementTarget, source_point: Option<types::Point>, destination: Option<ElementTarget>, destination_point: Option<types::Point>, offset: Option<types::Point>, hold: bool } -> ();
    DragHeld = "drag_held" [Input] { tab_id: TabId, end: types::Point, scroll: Option<types::Point>, hold: bool } -> ();
    ReleaseDrag = "release_drag" [Input] { tab_id: TabId, watch: Option<types::Bounds> } -> Option<Bytes>;
    Hover = "hover" [Input] { tab_id: TabId, target: ElementTarget } -> ();
    Check = "check" [Input] { tab_id: TabId, target: ElementTarget } -> ();
    Uncheck = "uncheck" [Input] { tab_id: TabId, target: ElementTarget } -> ();
    Fill = "fill" [Input] { tab_id: TabId, text: String, target: ElementTarget } -> Option<ElementTarget>;
    TypeText = "type_text" [Input] { tab_id: TabId, text: String, target: ElementTarget } -> Option<ElementTarget>;
    Press = "press" [Input] { tab_id: TabId, key: String, target: Option<ElementTarget> } -> ();
    Select = "select" [Input] { tab_id: TabId, value: String, target: ElementTarget } -> ();
    Scroll = "scroll" [Input] { tab_id: TabId, direction: types::ScrollDirection, pixels: i64, target: Option<ElementTarget> } -> Option<types::Scroll>;
    Upload = "upload" [Uploads] { tab_id: TabId, file: types::UploadFile, target: ElementTarget } -> ();
    #[ordered]
    HoldDialogs = "hold_dialogs" [Dialogs] { tab_id: TabId } -> (),
        effect |call: &Self| SessionEffect::OpensHold(call.tab_id.clone());
    #[ordered]
    ReleaseDialogs = "release_dialogs" [Dialogs] { hold: HoldId } -> (),
        effect |call: &Self| SessionEffect::ReleasesHold(call.hold);
    AnswerDialog = "answer_dialog" [Dialogs] { tab_id: TabId, accept: bool, text: Option<String> } -> ();
    TakeDownloads = "take_downloads" [Downloads] { tab_id: TabId, timeout_ms: i64 } -> Vec<types::DownloadedFile>;
    AwaitDownload = "await_download" [Downloads] { tab_id: TabId, since_ms: i64, timeout_ms: i64 } -> types::DownloadWait;
    StreamFramesOpen = "stream_frames_open" [FrameStream] { tab_id: TabId } -> (),
        effect |call: &Self| SessionEffect::OpensStream(call.tab_id.clone());
    StreamEncodedOpen = "stream_encoded_open" [EncodedStream] { tab_id: TabId, codec: types::EncodedCodec, stills: bool, profile: types::EncodedProfile, bitrate: Option<i64>, max_fps: Option<i64>, width: Option<i64>, height: Option<i64> } -> (),
        effect |call: &Self| SessionEffect::OpensStream(call.tab_id.clone());
    StreamControl = "stream_control" [EncodedStream] { tab_id: TabId, bitrate: Option<i64>, max_fps: Option<i64>, width: Option<i64>, height: Option<i64>, crop: types::CropChange, keyframe: bool } -> types::StreamApplied;
    StreamClose = "stream_close" [FrameStream, EncodedStream] { stream: StreamId } -> (),
        effect |call: &Self| SessionEffect::ClosesStream(call.stream);
    ForwardInput = "forward_input" [HandoffInput] { tab_id: TabId, event: types::ForwardedInput } -> ();
    FocusedField = "focused_field" [HandoffInput] { tab_id: TabId } -> types::FocusedField;
    WindowRoom = "window_room" [Window] { tab_id: TabId } -> Option<types::WindowRoom>;
    SizeWindow = "size_window" [Window] { tab_id: TabId, size: Option<types::WindowSize> } -> ();
    FieldContext = "field_context" [Credentials] { tab_id: TabId, target: ElementTarget } -> types::FieldContext;
    FillSecret = "fill_secret" [Credentials] { tab_id: TabId, target: ElementTarget, text: String, origins: types::FieldOrigins, kind: types::SecretFillKind } -> types::SecretFillResult;
    CaptureSecret = "capture_secret" [Credentials] { tab_id: TabId, target: ElementTarget, origins: types::CaptureOrigins, via: types::CaptureVia } -> types::CaptureSecretResult;
    CaptureCandidates = "capture_candidates" [Credentials] { tab_id: TabId } -> types::CaptureCandidatesResult;
    ReadCookies = "read_cookies" [Cookies] { domain: String } -> Vec<types::Cookie>;
}
