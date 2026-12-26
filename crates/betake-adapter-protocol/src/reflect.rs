use alloc::vec::Vec;

use betake_protocol::Value;
use bytes::Bytes;

use crate::error::Violation;
use crate::ids::ElementTarget;
use crate::message::{decode_value, encode_value};
use crate::types::*;
use crate::wire::{Definition, Named};

pub type RoundTrip = fn(&Value, Vec<Bytes>) -> Result<(Value, Vec<Bytes>), Violation>;

#[derive(Debug, Clone, Copy)]
pub struct TypeEntry {
    pub name: &'static str,
    pub definition: fn() -> Definition,
    pub round_trip: RoundTrip,
}

fn round_trip<T: Named>(
    value: &Value,
    attachments: Vec<Bytes>,
) -> Result<(Value, Vec<Bytes>), Violation> {
    decode_value::<T>(value, attachments).map(|decoded| encode_value(&decoded))
}

macro_rules! catalog {
    ($($name:ident),* $(,)?) => {
        pub fn types() -> Vec<TypeEntry> {
            alloc::vec![$(TypeEntry {
                name: <$name as Named>::NAME,
                definition: <$name as Named>::definition,
                round_trip: round_trip::<$name>,
            }),*]
        }
    };
}

catalog![
    ProtocolOffer,
    ProtocolChoice,
    EngineInfo,
    RefusalError,
    Capability,
    ElementTarget,
    BrowserMode,
    LaunchConfiguration,
    Tab,
    PageOpened,
    PageLoad,
    DialogKind,
    Dialog,
    DownloadWait,
    DownloadFailure,
    DownloadedFile,
    UploadFile,
    Point,
    Bounds,
    Crop,
    Rectangle,
    WindowSize,
    WindowRoom,
    LoadState,
    HistoryDirection,
    LookupKind,
    ElementWaitState,
    ElementInspectionKind,
    ScrollDirection,
    ScrollStop,
    Scroll,
    PageSnapshot,
    SnapshotDocument,
    SnapshotEntry,
    SnapshotNode,
    SnapshotFrame,
    ElementMatch,
    RenderedText,
    RenderedPart,
    TextChunk,
    ControlMark,
    ChildFrame,
    ElementInspection,
    TextInspection,
    ValueInspection,
    AttributeInspection,
    AttributeMissing,
    ModalCover,
    Inertness,
    Placement,
    Geometry,
    Clickable,
    View,
    EmbeddedDataKind,
    JsonResponse,
    EmbeddedScript,
    MetaTag,
    PageData,
    MediaKind,
    MediaBody,
    Media,
    ShownDocumentState,
    ShownDocument,
    ShownFile,
    AbckState,
    PageSignals,
    PointerButton,
    PanPhase,
    PathPoint,
    PointerMove,
    PointerPath,
    PointerPress,
    PointerAim,
    PointerTap,
    WheelTurn,
    PanGesture,
    KeyPress,
    KeyStroke,
    TextEntry,
    PastedText,
    FilledLogin,
    ForwardedInput,
    LoginRole,
    FocusedField,
    Frame,
    EncodedCodec,
    EncodedProfile,
    EncodedMessage,
    EncodedHeader,
    EncodedUnit,
    EncodedStill,
    CropChange,
    Nothing,
    CropSet,
    StreamApplied,
    StreamEndReason,
    FormMethod,
    FieldContext,
    FieldOrigins,
    SecretFillKind,
    SecretFillStatus,
    SecretFillResult,
    CaptureOrigins,
    CaptureVia,
    CaptureSource,
    CaptureSecretStatus,
    CaptureSecretResult,
    CaptureCandidateKind,
    CaptureCandidate,
    CaptureCandidatesResult,
    Cookie,
    ErrorCode,
    DiagnosticStage,
    SanitizedCause,
    NavigationFailureReason,
    LaunchFailureCause,
    ObservationFailure,
    AdapterError,
    PlainFailure,
    DriverFailure,
    NavigationFailed,
    LaunchFailed,
    AddonRefused,
    MachineSetupFailed,
    MachineReport,
    ObservationFailed,
    Unexpected,
];
