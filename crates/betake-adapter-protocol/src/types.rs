use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use betake_protocol::{FiniteF64, Value};
use bytes::Bytes;

use crate::error::{Violation, invalid};
use crate::ids::{ElementTarget, TabId};
use crate::json::Json;
use crate::secret::SecretText;

use crate::wire::{AttachmentsIn, AttachmentsOut, Shape, Wire, wire_enum, wire_struct, wire_union};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Capabilities(u32);

impl Capabilities {
    pub fn new(capabilities: impl IntoIterator<Item = Capability>) -> Option<Self> {
        let set = capabilities.into_iter().fold(Self(0), |set, capability| {
            Self(set.0 | Self::bit(capability))
        });
        set.contains(Capability::Core).then_some(set)
    }

    pub fn all() -> Self {
        Self(
            Capability::ALL
                .iter()
                .fold(0, |bits, capability| bits | Self::bit(*capability)),
        )
    }

    fn bit(capability: Capability) -> u32 {
        1 << capability as u32
    }

    pub fn contains(self, capability: Capability) -> bool {
        self.0 & Self::bit(capability) != 0
    }

    pub fn any_of(self, capabilities: &[Capability]) -> bool {
        capabilities
            .iter()
            .any(|capability| self.contains(*capability))
    }

    pub fn iter(self) -> impl Iterator<Item = Capability> {
        Capability::ALL
            .iter()
            .copied()
            .filter(move |capability| self.contains(*capability))
    }
}

impl Wire for Capabilities {
    fn shape() -> Shape {
        Vec::<Capability>::shape()
    }

    fn to_wire(&self, out: &mut AttachmentsOut) -> Value {
        self.iter().collect::<Vec<_>>().to_wire(out)
    }

    fn from_wire(value: &Value, input: &mut AttachmentsIn) -> Result<Self, Violation> {
        Self::new(Vec::<Capability>::from_wire(value, input)?)
            .ok_or_else(|| invalid("the adapter must declare core"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotShapeError {
    #[error("a snapshot entry skips a depth")]
    SkipsADepth,
    #[error("a frame that did not load has children")]
    UnloadedFrameHasChildren,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotEntries(Vec<SnapshotEntry>);

impl SnapshotEntries {
    pub fn new(entries: Vec<SnapshotEntry>) -> Result<Self, SnapshotShapeError> {
        let mut open: Vec<&SnapshotEntry> = Vec::new();
        for entry in &entries {
            let depth = usize::try_from(entry.depth())
                .ok()
                .filter(|depth| *depth <= open.len())
                .ok_or(SnapshotShapeError::SkipsADepth)?;
            open.truncate(depth);
            if let Some(SnapshotEntry::Frame(SnapshotFrame { loaded: false, .. })) = open.last() {
                return Err(SnapshotShapeError::UnloadedFrameHasChildren);
            }
            open.push(entry);
        }
        Ok(Self(entries))
    }

    pub fn entries(&self) -> &[SnapshotEntry] {
        &self.0
    }

    pub fn into_entries(self) -> Vec<SnapshotEntry> {
        self.0
    }
}

impl SnapshotEntry {
    pub fn depth(&self) -> i64 {
        match self {
            Self::Node(node) => node.depth,
            Self::Frame(frame) => frame.depth,
        }
    }
}

impl Wire for SnapshotEntries {
    fn shape() -> Shape {
        Vec::<SnapshotEntry>::shape()
    }

    fn to_wire(&self, out: &mut AttachmentsOut) -> Value {
        self.0.to_wire(out)
    }

    fn from_wire(value: &Value, input: &mut AttachmentsIn) -> Result<Self, Violation> {
        Self::new(Vec::from_wire(value, input)?)
            .map_err(|problem| invalid(alloc::format!("{problem}")))
    }
}

wire_struct! {
    ProtocolOffer {
        name: String,
        major: i64,
        minors: Vec<i64>,
    }
}

wire_struct! {
    ProtocolChoice {
        name: String,
        major: i64,
        minor: i64,
    }
}

wire_struct! {
    EngineInfo {
        name: String,
        version: String,
    }
}

wire_struct! {
    RefusalError {
        code: String,
        detail: String,
    }
}

wire_enum! {
    Capability {
        Core = "core",
        Observe = "observe",
        PageScript = "page_script",
        PageData = "page_data",
        PageSignals = "page_signals",
        PageActivity = "page_activity",
        View = "view",
        Input = "input",
        Uploads = "uploads",
        Dialogs = "dialogs",
        Downloads = "downloads",
        FrameStream = "frame_stream",
        EncodedStream = "encoded_stream",
        HandoffInput = "handoff_input",
        Window = "window",
        PrivateJars = "private_jars",
        SerialInput = "serial_input",
        Credentials = "credentials",
        Cookies = "cookies",
    }
}

wire_enum! {
    BrowserMode {
        Headed = "headed",
        Headless = "headless",
    }
}

wire_struct! {
    LaunchConfiguration {
        browser_mode: BrowserMode,
        browser_build: String,
        addons: Vec<String>,
        identity_digest: String,
    }
}

wire_struct! {
    Tab {
        tab_id: TabId,
        url: String,
        title: String,
    }
}

wire_struct! {
    PageOpened {
        tab: Tab,
        opener_tab_id: Option<TabId>,
        private: bool,
    }
}

wire_struct! {
    PageLoad {
        url: String,
        status: Option<i64>,
    }
}

wire_enum! {
    DialogKind {
        Alert = "alert",
        Confirm = "confirm",
        Prompt = "prompt",
    }
}

wire_struct! {
    Dialog {
        kind: DialogKind,
        message: String,
        default_value: String,
    }
}

wire_struct! {
    DownloadWait {
        started: bool,
        loading: Option<String>,
    }
}

wire_enum! {
    DownloadFailure {
        TooLarge = "too_large",
        Failed = "failed",
        Unfinished = "unfinished",
        Unstored = "unstored",
    }
}

wire_struct! {
    DownloadedFile {
        name: String,
        mime_type: String,
        content: Bytes,
        failure: Option<DownloadFailure>,
    }
}

wire_struct! {
    UploadFile {
        name: String,
        content: Bytes,
    }
}

wire_struct! {
    Point {
        x: FiniteF64,
        y: FiniteF64,
    }
}

wire_struct! {
    Bounds = "Box" {
        x: FiniteF64,
        y: FiniteF64,
        width: FiniteF64,
        height: FiniteF64,
    }
}

wire_struct! {
    Crop {
        x: i64,
        y: i64,
        width: i64,
        height: i64,
    }
}

wire_struct! {
    Rectangle {
        x: i64,
        y: i64,
        width: i64,
        height: i64,
    }
}

wire_struct! {
    WindowSize {
        width: i64,
        height: i64,
    }
}

wire_struct! {
    WindowRoom {
        normal: WindowSize,
        chrome: WindowSize,
        available_height: i64,
    }
}

wire_enum! {
    LoadState {
        Domcontentloaded = "domcontentloaded",
    }
}

wire_enum! {
    HistoryDirection {
        Back = "back",
        Forward = "forward",
    }
}

wire_enum! {
    LookupKind {
        Role = "role",
        Label = "label",
        Text = "text",
    }
}

wire_enum! {
    ElementWaitState {
        Visible = "visible",
        Hidden = "hidden",
    }
}

wire_enum! {
    ElementInspectionKind {
        Text = "text",
        Value = "value",
        Attribute = "attribute",
    }
}

wire_enum! {
    ScrollDirection {
        Up = "up",
        Down = "down",
        Left = "left",
        Right = "right",
    }
}

wire_enum! {
    ScrollStop {
        Edge = "edge",
        Stalled = "stalled",
        Unscrollable = "unscrollable",
    }
}

wire_struct! {
    Scroll {
        moved: i64,
        stop: Option<ScrollStop>,
    }
}

wire_struct! {
    PageSnapshot {
        url: String,
        document: SnapshotDocument,
    }
}

wire_struct! {
    SnapshotDocument {
        entries: SnapshotEntries,
    }
}

wire_union! {
    SnapshotEntry tag "kind" {
        Node = "node"(SnapshotNode),
        Frame = "frame"(SnapshotFrame),
    }
}

wire_struct! {
    SnapshotNode {
        depth: i64,
        role: String,
        name: Option<String>,
        states: Vec<String>,
        target: Option<ElementTarget>,
        interactive: bool,
    }
}

wire_struct! {
    SnapshotFrame {
        depth: i64,
        loaded: bool,
        target: Option<ElementTarget>,
        url: Option<String>,
    }
}

wire_struct! {
    ElementMatch {
        role: String,
        name: Option<String>,
        target: Option<ElementTarget>,
        text: Option<String>,
        name_mismatch: bool,
    }
}

wire_struct! {
    RenderedText {
        parts: Vec<RenderedPart>,
    }
}

wire_union! {
    RenderedPart tag "kind" {
        Text = "text"(TextChunk),
        Control = "control"(ControlMark),
        Frame = "frame"(ChildFrame),
    }
}

wire_struct! {
    TextChunk {
        text: String,
    }
}

wire_struct! {
    ControlMark {
        target: ElementTarget,
        value: Option<String>,
        placeholder: Option<String>,
        shown_text: Option<String>,
    }
}

wire_struct! {
    ChildFrame {
        document: Option<RenderedText>,
    }
}

wire_union! {
    ElementInspection tag "kind" {
        Text = "text"(TextInspection),
        Value = "value"(ValueInspection),
        Attribute = "attribute"(AttributeInspection),
        AttributeMissing = "attribute_missing"(AttributeMissing),
    }
}

wire_struct! {
    TextInspection {
        input_type: Option<String>,
        rendered_text: RenderedText,
    }
}

wire_struct! {
    ValueInspection {
        input_type: Option<String>,
        value: String,
    }
}

wire_struct! {
    AttributeInspection {
        input_type: Option<String>,
        value: String,
    }
}

wire_struct! {
    AttributeMissing {
        input_type: Option<String>,
    }
}

wire_struct! {
    ModalCover {
        inert_controls: i64,
        escapable: bool,
    }
}

wire_struct! {
    Inertness {
        dialogs: Vec<Option<ModalCover>>,
        inert_controls: i64,
    }
}

wire_struct! {
    Placement {
        r#box: Bounds,
        view: Point,
        scrolled_within: Point,
        shown: bool,
    }
}

wire_struct! {
    Geometry {
        scroll: Point,
        placements: Vec<Option<Placement>>,
        viewport: Option<Point>,
    }
}

wire_struct! {
    Clickable {
        target: ElementTarget,
        r#box: Bounds,
        name: Option<String>,
    }
}

wire_struct! {
    View {
        png: Bytes,
        width: i64,
        height: i64,
        marks: Vec<Option<Bounds>>,
        clickables: Vec<Clickable>,
        origin: Point,
        scroll: Point,
        media: Vec<Option<Bounds>>,
        redactions: Vec<Bounds>,
    }
}

wire_enum! {
    EmbeddedDataKind {
        JsonLd = "json-ld",
        Json = "json",
        State = "state",
    }
}

wire_struct! {
    JsonResponse {
        sequence: i64,
        url: String,
        size: i64,
        content: Bytes,
    }
}

wire_struct! {
    EmbeddedScript {
        kind: EmbeddedDataKind,
        name: String,
        text: String,
    }
}

wire_struct! {
    MetaTag {
        name: String,
        content: String,
    }
}

wire_struct! {
    PageData {
        responses: Vec<JsonResponse>,
        embedded: Vec<EmbeddedScript>,
        loading: i64,
        meta: Vec<MetaTag>,
        skipped: SkippedData,
    }
}

wire_struct! {
    #[derive(Default)]
    SkippedData {
        too_large: SkippedResponses,
        evicted: SkippedResponses,
        busy: SkippedResponses,
        scripts: SkippedScripts,
        sockets: SkippedSockets,
    }
}

wire_struct! {
    #[derive(Default)]
    SkippedResponses {
        count: i64,
        latest: Vec<SkippedResponse>,
    }
}

wire_struct! {
    SkippedResponse {
        url: String,
        size: Option<i64>,
    }
}

wire_struct! {
    #[derive(Default)]
    SkippedScripts {
        count: i64,
        latest: Vec<SkippedScript>,
    }
}

wire_struct! {
    SkippedScript {
        kind: EmbeddedDataKind,
        name: String,
        size: i64,
    }
}

wire_struct! {
    #[derive(Default)]
    SkippedSockets {
        count: i64,
        latest: Vec<SkippedSocket>,
    }
}

wire_struct! {
    SkippedSocket {
        url: String,
        messages: i64,
        size: i64,
    }
}

wire_enum! {
    MediaKind {
        Image = "image",
        Svg = "svg",
        Background = "background",
        Poster = "poster",
        Canvas = "canvas",
    }
}

wire_struct! {
    MediaBody {
        content: Bytes,
        declared_type: Option<String>,
    }
}

wire_struct! {
    Media {
        kind: MediaKind,
        url: Option<String>,
        body: Option<MediaBody>,
    }
}

wire_enum! {
    ShownDocumentState {
        Kept = "kept",
        WebPage = "web_page",
        Loading = "loading",
        TooLarge = "too_large",
        Unkept = "unkept",
    }
}

wire_struct! {
    ShownDocument {
        url: String,
        state: ShownDocumentState,
        body: Option<MediaBody>,
        file_name: String,
    }
}

wire_struct! {
    ShownFile {
        url: String,
        media_type: String,
        file_name: String,
        size: Option<i64>,
    }
}

wire_enum! {
    AbckState {
        Absent = "absent",
        Valid = "valid",
        Invalid = "invalid",
        Unknown = "unknown",
    }
}

wire_struct! {
    PageSignals {
        url: String,
        title: String,
        status: Option<i64>,
        frame_urls: Vec<String>,
        shown_frame_urls: Vec<String>,
        cookie_names: Vec<String>,
        abck_state: AbckState,
        body_prefix: String,
        body_length: i64,
        link_count: i64,
        control_count: i64,
        content_type: String,
    }
}

wire_enum! {
    PointerButton {
        Left = "left",
        Middle = "middle",
        Right = "right",
    }
}

wire_enum! {
    PanPhase {
        Begin = "begin",
        Update = "update",
        End = "end",
    }
}

wire_struct! {
    PathPoint {
        point: Point,
        at_ms: FiniteF64,
    }
}

wire_struct! {
    PointerMove {
        point: Point,
    }
}

wire_struct! {
    PointerPath {
        points: Vec<PathPoint>,
    }
}

wire_struct! {
    PointerPress {
        point: Point,
        button: PointerButton,
        pressed: bool,
        clicks: i64,
    }
}

wire_struct! {
    PointerAim {
        point: Point,
    }
}

wire_struct! {
    PointerTap {
        point: Point,
        button: PointerButton,
        clicks: i64,
    }
}

wire_struct! {
    WheelTurn {
        point: Point,
        delta: Point,
    }
}

wire_struct! {
    PanGesture {
        point: Point,
        phase: PanPhase,
        delta: Point,
    }
}

wire_struct! {
    KeyPress {
        key: String,
        pressed: bool,
    }
}

wire_struct! {
    KeyStroke {
        key: String,
        count: i64,
    }
}

wire_struct! {
    TextEntry {
        text: String,
    }
}

wire_struct! {
    PastedText {
        text: String,
        chord: bool,
    }
}

wire_struct! {
    FilledLogin {
        username: Option<String>,
        password: Option<String>,
        code: Option<String>,
    }
}

wire_union! {
    ForwardedInput tag "kind" {
        PointerMove = "pointer_move"(PointerMove),
        PointerPath = "pointer_path"(PointerPath),
        PointerPress = "pointer_press"(PointerPress),
        PointerAim = "pointer_aim"(PointerAim),
        PointerTap = "pointer_tap"(PointerTap),
        WheelTurn = "wheel_turn"(WheelTurn),
        PanGesture = "pan_gesture"(PanGesture),
        KeyPress = "key_press"(KeyPress),
        KeyStroke = "key_stroke"(KeyStroke),
        TextEntry = "text_entry"(TextEntry),
        PastedText = "pasted_text"(PastedText),
        FilledLogin = "filled_login"(FilledLogin),
    }
}

wire_enum! {
    LoginRole {
        None = "none",
        Username = "username",
        CurrentPassword = "current-password",
        NewPassword = "new-password",
        OneTimeCode = "one-time-code",
    }
}

wire_struct! {
    FocusedField {
        editable: bool,
        password: bool,
        r#box: Option<Bounds>,
        caret: Option<Bounds>,
        login: LoginRole,
        paired: bool,
    }
}

wire_struct! {
    Frame {
        jpeg: Bytes,
        width: i64,
        height: i64,
    }
}

wire_enum! {
    EncodedCodec {
        H264 = "h264",
        Png = "png",
    }
}

wire_enum! {
    EncodedProfile {
        ConstrainedBaseline = "constrained-baseline",
        ConstrainedHigh = "constrained-high",
    }
}

wire_struct! {
    EncodedMessage {
        header: EncodedHeader,
        payload: Bytes,
    }
}

wire_union! {
    EncodedHeader tag "type" {
        Frame = "frame"(EncodedUnit),
        Still = "still"(EncodedStill),
    }
}

wire_struct! {
    EncodedUnit {
        stream: i64,
        codec: EncodedCodec,
        composite: i64,
        timestamp_us: i64,
        key: bool,
        width: i64,
        height: i64,
        profile: String,
        source: Rectangle,
        device_pixel_ratio: FiniteF64,
    }
}

wire_struct! {
    EncodedStill {
        stream: i64,
        codec: EncodedCodec,
        composite: i64,
        x: i64,
        y: i64,
        width: i64,
        height: i64,
        device_pixel_ratio: FiniteF64,
    }
}

wire_union! {
    CropChange tag "kind" {
        Keep = "keep",
        Clear = "clear",
        Set = "set"(CropSet),
    }
}

wire_struct! {
    Nothing {
    }
}

wire_struct! {
    CropSet {
        crop: Crop,
    }
}

wire_struct! {
    StreamApplied {
        bitrate: Option<i64>,
        max_fps: Option<i64>,
        width: Option<i64>,
        height: Option<i64>,
        crop: Option<Crop>,
    }
}

wire_enum! {
    StreamEndReason {
        TabClosed = "tab_closed",
        EngineStopped = "engine_stopped",
        Failed = "failed",
    }
}

wire_enum! {
    ErrorCode {
        BrowserCrashed = "browser_crashed",
        BrowserPage = "browser_page",
        BrowserStateChanged = "browser_state_changed",
        IdentityIncompatible = "identity_incompatible",
        InvalidTarget = "invalid_target",
        NavigationFailed = "navigation_failed",
        NotFound = "not_found",
        ObservationFailed = "observation_failed",
        OutputTooLarge = "output_too_large",
        ProfileInUse = "profile_in_use",
        SecurityUpdatePending = "security_update_pending",
        StaleRef = "stale_ref",
        UnsupportedOperation = "unsupported_operation",
        WaitTimeout = "wait_timeout",
    }
}

wire_enum! {
    DiagnosticStage {
        SnapshotCapture = "snapshot_capture",
        Parsing = "parsing",
        FrameResolution = "frame_resolution",
        ElementRefResolution = "element_ref_resolution",
        Transport = "transport",
        RequestOutputBounding = "request_output_bounding",
        BrowserRecovery = "browser_recovery",
        Navigation = "navigation",
        TargetValidation = "target_validation",
        Deadline = "deadline",
    }
}

wire_enum! {
    SanitizedCause {
        InvalidLineShape = "invalid_line_shape",
        InvalidStringEscape = "invalid_string_escape",
        OrphanIndentation = "orphan_indentation",
        MissingFrameRef = "missing_frame_ref",
        UnresolvedFrame = "unresolved_frame",
        UnresolvedTarget = "unresolved_target",
        EngineTransportFailure = "engine_transport_failure",
        EnginePageFailure = "engine_page_failure",
        NavigationFailure = "navigation_failure",
        InvalidTarget = "invalid_target",
        DeadlineExpired = "deadline_expired",
        OutputLimitExceeded = "output_limit_exceeded",
        RecoveryFailure = "recovery_failure",
    }
}

wire_enum! {
    NavigationFailureReason {
        NameNotResolved = "name_not_resolved",
        ConnectionRefused = "connection_refused",
        ConnectionReset = "connection_reset",
        ConnectionTimedOut = "connection_timed_out",
        ConnectionFailed = "connection_failed",
        TlsFailed = "tls_failed",
        Aborted = "aborted",
        RedirectLoop = "redirect_loop",
        Blocked = "blocked",
        DownloadStarted = "download_started",
        Failed = "failed",
    }
}

wire_enum! {
    LaunchFailureCause {
        ReadOnlyFilesystem = "read_only_filesystem",
        PermissionDenied = "permission_denied",
        FileMissing = "file_missing",
        InvalidAddon = "invalid_addon",
        NoSpace = "no_space",
        ResourcesExhausted = "resources_exhausted",
        AddressInUse = "address_in_use",
        ProfileInUse = "profile_in_use",
        IdentityIncompatible = "identity_incompatible",
        SecurityUpdatePending = "security_update_pending",
        Timeout = "timeout",
        ExperimentUnavailable = "experiment_unavailable",
        ExperimentsDisabled = "experiments_disabled",
        UpdaterEnabled = "updater_enabled",
        RemoteProtocolActive = "remote_protocol_active",
        AutomationFlagged = "automation_flagged",
        NotHeadless = "not_headless",
        PatchManifestMismatch = "patch_manifest_mismatch",
        BrowserVersionMismatch = "browser_version_mismatch",
        ChannelRefused = "channel_refused",
        DriverProtocolIncompatible = "driver_protocol_incompatible",
        OsError = "os_error",
        Unclassified = "unclassified",
    }
}

wire_enum! {
    ObservationFailure {
        Transport = "transport",
        AccessibilityCapture = "accessibility_capture",
        MalformedCapture = "malformed_capture",
        TargetDetached = "target_detached",
        BrowserPage = "browser_page",
        FileViewer = "file_viewer",
    }
}

wire_union! {
    AdapterError tag "kind" {
        Failed = "failed"(PlainFailure),
        DriverFailure = "driver_failure"(DriverFailure),
        Covered = "covered"(Box<Cover>),
        NavigationFailed = "navigation_failed"(NavigationFailed),
        LaunchFailed = "launch_failed"(LaunchFailed),
        AddonRefused = "addon_refused"(AddonRefused),
        MachineSetupFailed = "machine_setup_failed"(MachineSetupFailed),
        ObservationFailed = "observation_failed"(ObservationFailed),
        UnsupportedCodec = "unsupported_codec",
        ViewerShown = "viewer_shown",
        DeadlineExpired = "deadline_expired",
        Cancelled = "cancelled",
        Unexpected = "unexpected"(Unexpected),
    }
}

wire_struct! {
    PlainFailure {
        code: ErrorCode,
        detail: String,
    }
}

wire_struct! {
    DriverFailure {
        stage: DiagnosticStage,
        cause: SanitizedCause,
        code: ErrorCode,
        detail: String,
    }
}

wire_struct! {
    #[derive(Eq)]
    Cover {
        role: String,
        name: Option<String>,
        target: ElementTarget,
        controls: Vec<CoverControl>,
        opener: Option<CoverControl>,
        escapable: bool,
        passing: bool,
        scroll: Option<CoverScroll>,
    }
}

wire_struct! {
    #[derive(Eq)]
    CoverControl {
        role: String,
        name: String,
        target: ElementTarget,
    }
}

wire_struct! {
    #[derive(Eq)]
    CoverScroll {
        direction: ScrollDirection,
        pixels: i64,
        nested: bool,
    }
}

wire_struct! {
    NavigationFailed {
        reason: NavigationFailureReason,
    }
}

wire_struct! {
    LaunchFailed {
        cause: LaunchFailureCause,
        detail: String,
    }
}

wire_struct! {
    AddonRefused {
        cause: LaunchFailureCause,
        detail: String,
    }
}

wire_struct! {
    MachineSetupFailed {
        detail: String,
    }
}

wire_struct! {
    MachineReport {
        previous: Option<Json>,
        identity: Json,
        built_in_display: bool,
    }
}

wire_struct! {
    ObservationFailed {
        failure: ObservationFailure,
    }
}

wire_struct! {
    Unexpected {
        detail: String,
    }
}

wire_enum! {
    FormMethod {
        Post = "post",
        DefaultGet = "default-get",
        Get = "get",
        Dialog = "dialog",
    }
}

wire_struct! {
    FieldContext {
        top_origin: Option<String>,
        frame_origin: Option<String>,
        sandboxed: bool,
        form_action_origin: Option<String>,
        form_method: Option<FormMethod>,
        input_type: String,
        autocomplete: String,
        visible: bool,
        unoccluded: bool,
    }
}

wire_struct! {
    FieldOrigins {
        top_origin: String,
        frame_origin: String,
        form_action_origin: String,
    }
}

wire_enum! {
    SecretFillKind {
        General = "general",
        Password = "password",
        Totp = "totp",
    }
}

wire_enum! {
    SecretFillStatus {
        Filled = "filled",
        OriginChanged = "origin_changed",
        UnsafeForm = "unsafe_form",
        NotPassword = "not_password",
        Hidden = "hidden",
        Occluded = "occluded",
        Untypable = "untypable",
        NotApplied = "not_applied",
    }
}

wire_struct! {
    SecretFillResult {
        status: SecretFillStatus,
        filled_targets: Vec<ElementTarget>,
    }
}

wire_struct! {
    CaptureOrigins {
        top_origin: String,
        frame_origin: String,
    }
}

wire_enum! {
    CaptureVia {
        Auto = "auto",
        Clipboard = "clipboard",
        Dom = "dom",
    }
}

wire_enum! {
    CaptureSource {
        Clipboard = "clipboard",
        Dom = "dom",
    }
}

wire_enum! {
    CaptureSecretStatus {
        Captured = "captured",
        Empty = "empty",
        Masked = "masked",
        OriginChanged = "origin_changed",
        Hidden = "hidden",
        Occluded = "occluded",
        NotHeadless = "not_headless",
        Unsupported = "unsupported",
    }
}

wire_struct! {
    CaptureSecretResult {
        status: CaptureSecretStatus,
        source: Option<CaptureSource>,
        value: Option<SecretText>,
    }
}

wire_enum! {
    CaptureCandidateKind {
        Input = "input",
        Code = "code",
        Pre = "pre",
        Button = "button",
        Heading = "heading",
        Dialog = "dialog",
        Text = "text",
    }
}

wire_struct! {
    CaptureCandidate {
        target: ElementTarget,
        kind: CaptureCandidateKind,
        byte_len: Option<i64>,
        multiline: bool,
        masked: bool,
        command_like: bool,
        label: Option<String>,
    }
}

wire_struct! {
    CaptureCandidatesResult {
        origin: Option<String>,
        candidates: Vec<CaptureCandidate>,
    }
}

wire_struct! {
    Cookie {
        name: String,
        value: String,
        domain: String,
        path: String,
        expires: Option<FiniteF64>,
        secure: bool,
        http_only: bool,
    }
}
