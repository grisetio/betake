use std::collections::BTreeSet;
use std::fmt;

use betake_core::downloads::DOWNLOAD_MAX_BYTES;
use betake_core::page_media::{MEDIA_RESPONSES_PER_TAB, MEDIA_TAB_MAX_BYTES};
use betake_core::shown_documents::DOCUMENT_PAGE_TYPES;
use betake_page_data::skipped::SOCKETS_TRACKED;

use crate::state::responses::{DATA_BODY_MAX_BYTES, DATA_MAX_READING};

use super::base64;
use super::frame::{FrameError, encode_message};
use super::ids::{
    DialogHandle, DownloadHandle, ElementMarker, FrameId, JarId, RequestId, StopToken, StreamId,
    TabHandle,
};
use super::json::{Finite, Json, Object};

named!(Method {
    StartupReport => "startup_report",
    WebglRenderer => "webgl_renderer",
    Ping => "ping",
    Quit => "quit",
    DownloadLimit => "download_limit",
    DataWatch => "data_watch",
    OpenTab => "open_tab",
    OpenJar => "open_jar",
    OpenJarTab => "open_jar_tab",
    CloseJar => "close_jar",
    Navigate => "navigate",
    Traverse => "traverse",
    Reload => "reload",
    DescribeTab => "describe_tab",
    CloseTab => "close_tab",
    DialogAnswer => "dialog_answer",
    DownloadAwait => "download_await",
    DownloadDiscard => "download_discard",
    DocumentShown => "document_shown",
    DocumentDescribed => "document_described",
    DataSockets => "data_sockets",
    MediaReceived => "media_received",
    MediaExpect => "media_expect",
    MediaArrived => "media_arrived",
    MediaCached => "media_cached",
    MediaUnexpect => "media_unexpect",
    PageCookies => "page_cookies",
    PageRun => "page_run",
    PageFrames => "page_frames",
    ViewerText => "viewer_text",
    ViewerView => "viewer_view",
    PageImage => "page_image",
    InputRead => "input_read",
    InputFrames => "input_frames",
    InputSegments => "input_segments",
    InputActivate => "input_activate",
    InputPointer => "input_pointer",
    InputCovered => "input_covered",
    InputDropdown => "input_dropdown",
    InputRun => "input_run",
    InputCaptureClipboard => "input_capture_clipboard",
    InputStop => "input_stop",
    InputRelease => "input_release",
    InputCloseChoosersOnPress => "input_close_choosers_on_press",
    InputKeepChoosers => "input_keep_choosers",
    UploadArm => "upload_arm",
    UploadAnswered => "upload_answered",
    UploadDisarm => "upload_disarm",
    PanAlike => "pan_alike",
    FieldFocused => "field_focused",
    FieldPaste => "field_paste",
    FieldFill => "field_fill",
    StreamStart => "stream_start",
    StreamControl => "stream_control",
    StreamStop => "stream_stop",
    WindowRoom => "window_room",
    WindowSize => "window_size",
    CookiesRead => "cookies_read",
});

named!(Direction {
    Back => "back",
    Forward => "forward",
});

named!(Codec {
    H264 => "h264",
    Png => "png",
});

named!(Profile {
    ConstrainedBaseline => "constrained-baseline",
    ConstrainedHigh => "constrained-high",
});

named!(FrameSource {
    Compositor => "compositor",
    Snapshot => "snapshot",
});

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: Finite,
    pub y: Finite,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: Finite,
    pub y: Finite,
    pub width: Finite,
    pub height: Finite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataWatch {
    pub json: JsonWatch,
    pub media: MediaWatch,
    pub document: DocumentWatch,
    pub sockets: SocketWatch,
}

impl DataWatch {
    pub fn default_watch() -> Self {
        Self {
            json: JsonWatch {
                kinds: vec!["fetch".to_owned(), "xhr".to_owned()],
                types: vec![
                    "application/json".to_owned(),
                    "application/x-json".to_owned(),
                    "text/json".to_owned(),
                ],
                family: vec!["application/".to_owned(), "+json".to_owned()],
                max_body_bytes: DATA_BODY_MAX_BYTES as u64,
                max_reading: DATA_MAX_READING as u64,
            },
            media: MediaWatch {
                max_entries: MEDIA_RESPONSES_PER_TAB as u64,
                max_bytes: MEDIA_TAB_MAX_BYTES as u64,
                max_body_bytes: DOWNLOAD_MAX_BYTES as u64,
            },
            document: DocumentWatch {
                page_types: DOCUMENT_PAGE_TYPES
                    .iter()
                    .map(|kind| (*kind).to_owned())
                    .collect(),
                max_body_bytes: DOWNLOAD_MAX_BYTES as u64,
            },
            sockets: SocketWatch {
                max_entries: SOCKETS_TRACKED as u64,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonWatch {
    pub kinds: Vec<String>,
    pub types: Vec<String>,
    pub family: Vec<String>,
    pub max_body_bytes: u64,
    pub max_reading: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaWatch {
    pub max_entries: u64,
    pub max_bytes: u64,
    pub max_body_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentWatch {
    pub page_types: Vec<String>,
    pub max_body_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SocketWatch {
    pub max_entries: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbckCookie {
    pub name: String,
    pub markers: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameTarget {
    pub frame: FrameId,
    pub target: ElementMarker,
    pub exact: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputRun {
    Agent {
        frames: BTreeSet<FrameId>,
        check: Option<Object>,
        dropdown: bool,
        hold: bool,
        note_focus: Option<FrameId>,
        focus: Option<FrameTarget>,
        highlight: Option<i64>,
    },
    Viewer {
        stop: Option<StopToken>,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamTuning {
    pub bitrate: Option<u64>,
    pub max_fps: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StreamStart {
    Encoded {
        codec: Codec,
        stills: bool,
        profile: Profile,
        tuning: StreamTuning,
    },
    Frames {
        size: Size,
        quality: Finite,
        interval_ms: Finite,
        snapshot_spacing: u32,
        source: FrameSource,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CropChange {
    #[default]
    Keep,
    Clear,
    Set(Crop),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamChange {
    pub tuning: StreamTuning,
    pub crop: CropChange,
    pub keyframe: bool,
}

#[derive(Clone, PartialEq)]
pub enum Command {
    StartupReport,
    WebglRenderer,
    Ping,
    Quit,
    DownloadLimit {
        max_bytes: u64,
    },
    DataWatch(DataWatch),
    OpenTab,
    OpenJar,
    OpenJarTab {
        jar: JarId,
    },
    CloseJar {
        jar: JarId,
    },
    Navigate {
        tab: TabHandle,
        url: String,
    },
    Traverse {
        tab: TabHandle,
        direction: Direction,
    },
    Reload {
        tab: TabHandle,
    },
    DescribeTab {
        tab: TabHandle,
    },
    CloseTab {
        tab: TabHandle,
    },
    DialogAnswer {
        dialog: DialogHandle,
        accept: bool,
        text: Option<String>,
    },
    DownloadAwait {
        tab: TabHandle,
        since_ms: u64,
        wait_ms: u64,
    },
    DownloadDiscard {
        download: DownloadHandle,
    },
    DocumentShown {
        tab: TabHandle,
        wait_ms: u64,
    },
    DocumentDescribed {
        tab: TabHandle,
    },
    DataSockets {
        tab: TabHandle,
    },
    MediaReceived {
        tab: TabHandle,
        url: String,
        wait_ms: u64,
    },
    MediaExpect {
        tab: TabHandle,
        url: String,
    },
    MediaArrived {
        tab: TabHandle,
        url: String,
        wait_ms: u64,
    },
    MediaCached {
        tab: TabHandle,
        url: String,
    },
    MediaUnexpect {
        tab: TabHandle,
        url: String,
    },
    PageCookies {
        tab: TabHandle,
        patterns: Vec<String>,
        abck: AbckCookie,
    },
    PageRun {
        tab: TabHandle,
        frame: FrameId,
        source: String,
        receiver: Option<ElementMarker>,
        arg: Json,
    },
    PageFrames {
        tab: TabHandle,
    },
    ViewerText {
        tab: TabHandle,
        wait_ms: u64,
        max_chars: u64,
    },
    ViewerView {
        tab: TabHandle,
    },
    PageImage {
        tab: TabHandle,
        rect: Rect,
        scale: Finite,
    },
    InputRead {
        tab: TabHandle,
        frame: FrameId,
        name: String,
        args: Object,
    },
    InputFrames {
        tab: TabHandle,
        name: String,
        args: Object,
    },
    InputSegments {
        tab: TabHandle,
        frame: FrameId,
        target: ElementMarker,
    },
    InputActivate {
        tab: TabHandle,
        deadline: Finite,
    },
    InputPointer {
        tab: TabHandle,
    },
    InputCovered {
        tab: TabHandle,
        frame: FrameId,
        target: ElementMarker,
        point: Point,
    },
    InputDropdown {
        tab: TabHandle,
    },
    InputRun {
        tab: TabHandle,
        steps: Vec<Object>,
        deadline: Finite,
        run: InputRun,
    },
    InputCaptureClipboard {
        tab: TabHandle,
        frames: BTreeSet<FrameId>,
        steps: Vec<Object>,
        check: Object,
        token: StopToken,
        deadline: Finite,
        wait_ms: Option<u64>,
    },
    InputStop {
        token: StopToken,
    },
    InputRelease {
        tab: TabHandle,
    },
    InputCloseChoosersOnPress {
        tab: TabHandle,
        frame: FrameId,
    },
    InputKeepChoosers {
        tab: TabHandle,
        frame: FrameId,
    },
    UploadArm {
        tab: TabHandle,
        frame: FrameId,
        name: String,
        content: betake_adapter_protocol::Bytes,
    },
    UploadAnswered {
        tab: TabHandle,
        frame: FrameId,
        window: Json,
    },
    UploadDisarm {
        tab: TabHandle,
        frame: FrameId,
    },
    PanAlike {
        tab: TabHandle,
        pointer: Point,
        finger: Point,
    },
    FieldFocused {
        tab: TabHandle,
    },
    FieldPaste {
        tab: TabHandle,
        text: String,
    },
    FieldFill {
        tab: TabHandle,
        username: Option<String>,
        password: Option<String>,
        code: Option<String>,
    },
    StreamStart {
        stream: StreamId,
        tab: TabHandle,
        start: StreamStart,
    },
    StreamControl {
        stream: StreamId,
        change: StreamChange,
    },
    StreamStop {
        stream: StreamId,
    },
    WindowRoom {
        tab: TabHandle,
    },
    WindowSize {
        tab: TabHandle,
        size: Option<Size>,
    },
    CookiesRead {
        domain: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: RequestId,
    pub command: Command,
    pub timeout_ms: Option<u64>,
}

impl From<Point> for Json {
    fn from(point: Point) -> Self {
        vec![point.x, point.y].into()
    }
}

impl From<Rect> for Json {
    fn from(rect: Rect) -> Self {
        Object::new()
            .with("x", rect.x)
            .with("y", rect.y)
            .with("width", rect.width)
            .with("height", rect.height)
            .into()
    }
}

impl From<Crop> for Json {
    fn from(crop: Crop) -> Self {
        Object::new()
            .with("x", crop.x)
            .with("y", crop.y)
            .with("width", crop.width)
            .with("height", crop.height)
            .into()
    }
}

impl From<&FrameTarget> for Json {
    fn from(focus: &FrameTarget) -> Self {
        let mut object = Object::new()
            .with("frame", focus.frame)
            .with("target", &focus.target);
        if focus.exact {
            object = object.with("exact", true);
        }
        object.into()
    }
}

impl From<&DataWatch> for Object {
    fn from(watch: &DataWatch) -> Self {
        let json = Self::new()
            .with("kinds", watch.json.kinds.clone())
            .with("types", watch.json.types.clone())
            .with("family", watch.json.family.clone())
            .with("maxBodyBytes", watch.json.max_body_bytes)
            .with("maxReading", watch.json.max_reading);
        let media = Self::new()
            .with("maxEntries", watch.media.max_entries)
            .with("maxBytes", watch.media.max_bytes)
            .with("maxBodyBytes", watch.media.max_body_bytes);
        let document = Self::new()
            .with("pageTypes", watch.document.page_types.clone())
            .with("maxBodyBytes", watch.document.max_body_bytes);
        let sockets = Self::new().with("maxEntries", watch.sockets.max_entries);
        Self::new()
            .with("json", json)
            .with("media", media)
            .with("document", document)
            .with("sockets", sockets)
    }
}

impl From<&AbckCookie> for Json {
    fn from(abck: &AbckCookie) -> Self {
        let markers: Vec<Json> = abck
            .markers
            .iter()
            .map(|(marker, state)| vec![marker, state].into())
            .collect();
        Object::new()
            .with("name", &abck.name)
            .with("markers", markers)
            .into()
    }
}

impl StreamTuning {
    fn onto(self, params: Object) -> Object {
        params
            .with_some("bitrate", self.bitrate)
            .with_some("max_fps", self.max_fps)
            .with_some("width", self.width)
            .with_some("height", self.height)
    }
}

fn on(tab: &TabHandle) -> Object {
    Object::new().with("tab", tab)
}

fn within(tab: &TabHandle, frame: FrameId) -> Object {
    on(tab).with("frame", frame)
}

fn started(stream: StreamId, tab: &TabHandle, start: StreamStart) -> Object {
    let params = Object::new().with("stream", stream).with("tab", tab);
    match start {
        StreamStart::Encoded {
            codec,
            stills,
            profile,
            tuning,
        } => params.with("source", FrameSource::Compositor).with(
            "encoded",
            tuning.onto(
                Object::new()
                    .with("codec", codec)
                    .with("stills", stills)
                    .with("profile", profile),
            ),
        ),
        StreamStart::Frames {
            size,
            quality,
            interval_ms,
            snapshot_spacing,
            source,
        } => params
            .with("width", size.width)
            .with("height", size.height)
            .with("quality", quality)
            .with("intervalMs", interval_ms)
            .with("snapshotSpacing", snapshot_spacing)
            .with("source", source),
    }
}

fn controlled(stream: StreamId, change: StreamChange) -> Object {
    let params = change.tuning.onto(Object::new().with("stream", stream));
    let params = match change.crop {
        CropChange::Keep => params,
        CropChange::Clear => params.with("crop", Json::Null),
        CropChange::Set(crop) => params.with("crop", crop),
    };
    params.with_some("keyframe", change.keyframe.then_some(true))
}

fn run(tab: &TabHandle, steps: &[Object], deadline: Finite, run: &InputRun) -> Object {
    match run {
        InputRun::Agent {
            frames,
            check,
            dropdown,
            hold,
            note_focus,
            focus,
            highlight,
        } => on(tab)
            .with("frames", frames.iter().copied().collect::<Vec<_>>())
            .with("steps", steps.to_vec())
            .with("deadline", deadline)
            .with("check", check.clone())
            .with("dropdown", *dropdown)
            .with("hold", *hold)
            .with("noteFocus", *note_focus)
            .with("focus", focus.as_ref())
            .with("highlight", *highlight),
        InputRun::Viewer { stop } => on(tab)
            .with("frames", Vec::<Json>::new())
            .with("steps", steps.to_vec())
            .with("deadline", deadline)
            .with("check", Json::Null)
            .with("hold", true)
            .with("queue", true)
            .with_some("stop", stop.as_ref()),
    }
}

impl Command {
    pub fn method(&self) -> Method {
        match self {
            Self::StartupReport => Method::StartupReport,
            Self::WebglRenderer => Method::WebglRenderer,
            Self::Ping => Method::Ping,
            Self::Quit => Method::Quit,
            Self::DownloadLimit { .. } => Method::DownloadLimit,
            Self::DataWatch(_) => Method::DataWatch,
            Self::OpenTab => Method::OpenTab,
            Self::OpenJar => Method::OpenJar,
            Self::OpenJarTab { .. } => Method::OpenJarTab,
            Self::CloseJar { .. } => Method::CloseJar,
            Self::Navigate { .. } => Method::Navigate,
            Self::Traverse { .. } => Method::Traverse,
            Self::Reload { .. } => Method::Reload,
            Self::DescribeTab { .. } => Method::DescribeTab,
            Self::CloseTab { .. } => Method::CloseTab,
            Self::DialogAnswer { .. } => Method::DialogAnswer,
            Self::DownloadAwait { .. } => Method::DownloadAwait,
            Self::DownloadDiscard { .. } => Method::DownloadDiscard,
            Self::DocumentShown { .. } => Method::DocumentShown,
            Self::DocumentDescribed { .. } => Method::DocumentDescribed,
            Self::DataSockets { .. } => Method::DataSockets,
            Self::MediaReceived { .. } => Method::MediaReceived,
            Self::MediaExpect { .. } => Method::MediaExpect,
            Self::MediaArrived { .. } => Method::MediaArrived,
            Self::MediaCached { .. } => Method::MediaCached,
            Self::MediaUnexpect { .. } => Method::MediaUnexpect,
            Self::PageCookies { .. } => Method::PageCookies,
            Self::PageRun { .. } => Method::PageRun,
            Self::PageFrames { .. } => Method::PageFrames,
            Self::ViewerText { .. } => Method::ViewerText,
            Self::ViewerView { .. } => Method::ViewerView,
            Self::PageImage { .. } => Method::PageImage,
            Self::InputRead { .. } => Method::InputRead,
            Self::InputFrames { .. } => Method::InputFrames,
            Self::InputSegments { .. } => Method::InputSegments,
            Self::InputActivate { .. } => Method::InputActivate,
            Self::InputPointer { .. } => Method::InputPointer,
            Self::InputCovered { .. } => Method::InputCovered,
            Self::InputDropdown { .. } => Method::InputDropdown,
            Self::InputRun { .. } => Method::InputRun,
            Self::InputCaptureClipboard { .. } => Method::InputCaptureClipboard,
            Self::InputStop { .. } => Method::InputStop,
            Self::InputRelease { .. } => Method::InputRelease,
            Self::InputCloseChoosersOnPress { .. } => Method::InputCloseChoosersOnPress,
            Self::InputKeepChoosers { .. } => Method::InputKeepChoosers,
            Self::UploadArm { .. } => Method::UploadArm,
            Self::UploadAnswered { .. } => Method::UploadAnswered,
            Self::UploadDisarm { .. } => Method::UploadDisarm,
            Self::PanAlike { .. } => Method::PanAlike,
            Self::FieldFocused { .. } => Method::FieldFocused,
            Self::FieldPaste { .. } => Method::FieldPaste,
            Self::FieldFill { .. } => Method::FieldFill,
            Self::StreamStart { .. } => Method::StreamStart,
            Self::StreamControl { .. } => Method::StreamControl,
            Self::StreamStop { .. } => Method::StreamStop,
            Self::WindowRoom { .. } => Method::WindowRoom,
            Self::WindowSize { .. } => Method::WindowSize,
            Self::CookiesRead { .. } => Method::CookiesRead,
        }
    }

    pub fn params(&self) -> Object {
        match self {
            Self::StartupReport
            | Self::WebglRenderer
            | Self::Ping
            | Self::Quit
            | Self::OpenTab
            | Self::OpenJar => Object::new(),
            Self::DownloadLimit { max_bytes } => Object::new().with("maxBytes", *max_bytes),
            Self::DataWatch(watch) => watch.into(),
            Self::OpenJarTab { jar } | Self::CloseJar { jar } => Object::new().with("jar", *jar),
            Self::Navigate { tab, url } => on(tab).with("url", url),
            Self::Traverse { tab, direction } => on(tab).with("direction", *direction),
            Self::Reload { tab }
            | Self::DescribeTab { tab }
            | Self::CloseTab { tab }
            | Self::DocumentDescribed { tab }
            | Self::DataSockets { tab }
            | Self::PageFrames { tab }
            | Self::ViewerView { tab }
            | Self::InputPointer { tab }
            | Self::InputDropdown { tab }
            | Self::InputRelease { tab }
            | Self::FieldFocused { tab }
            | Self::WindowRoom { tab } => on(tab),
            Self::DialogAnswer {
                dialog,
                accept,
                text,
            } => Object::new()
                .with("dialog", dialog)
                .with("accept", *accept)
                .with_some("text", text.as_ref()),
            Self::DownloadAwait {
                tab,
                since_ms,
                wait_ms,
            } => on(tab).with("sinceMs", *since_ms).with("waitMs", *wait_ms),
            Self::DownloadDiscard { download } => Object::new().with("download", download),
            Self::DocumentShown { tab, wait_ms } => on(tab).with("waitMs", *wait_ms),
            Self::MediaReceived { tab, url, wait_ms }
            | Self::MediaArrived { tab, url, wait_ms } => {
                on(tab).with("url", url).with("waitMs", *wait_ms)
            }
            Self::MediaExpect { tab, url }
            | Self::MediaCached { tab, url }
            | Self::MediaUnexpect { tab, url } => on(tab).with("url", url),
            Self::PageCookies {
                tab,
                patterns,
                abck,
            } => on(tab)
                .with("patterns", patterns.clone())
                .with("abck", abck),
            Self::PageRun {
                tab,
                frame,
                source,
                receiver,
                arg,
            } => within(tab, *frame)
                .with("source", source)
                .with("receiver", receiver.as_ref())
                .with("arg", arg.clone()),
            Self::ViewerText {
                tab,
                wait_ms,
                max_chars,
            } => on(tab)
                .with("waitMs", *wait_ms)
                .with("maxChars", *max_chars),
            Self::PageImage { tab, rect, scale } => {
                on(tab).with("rect", *rect).with("scale", *scale)
            }
            Self::InputRead {
                tab,
                frame,
                name,
                args,
            } => within(tab, *frame)
                .with("name", name)
                .with("args", args.clone()),
            Self::InputFrames { tab, name, args } => {
                on(tab).with("name", name).with("args", args.clone())
            }
            Self::InputSegments { tab, frame, target } => {
                within(tab, *frame).with("target", target)
            }
            Self::InputActivate { tab, deadline } => on(tab).with("deadline", *deadline),
            Self::InputCovered {
                tab,
                frame,
                target,
                point,
            } => within(tab, *frame)
                .with("target", target)
                .with("point", *point),
            Self::InputRun {
                tab,
                steps,
                deadline,
                run: kind,
            } => run(tab, steps, *deadline, kind),
            Self::InputCaptureClipboard {
                tab,
                frames,
                steps,
                check,
                token,
                deadline,
                wait_ms,
            } => on(tab)
                .with("frames", frames.iter().copied().collect::<Vec<_>>())
                .with("steps", steps.clone())
                .with("check", check.clone())
                .with("token", token)
                .with("deadline", *deadline)
                .with_some("waitMs", *wait_ms),
            Self::InputStop { token } => Object::new().with("token", token),
            Self::InputCloseChoosersOnPress { tab, frame }
            | Self::InputKeepChoosers { tab, frame }
            | Self::UploadDisarm { tab, frame } => within(tab, *frame),
            Self::UploadArm {
                tab,
                frame,
                name,
                content,
            } => within(tab, *frame)
                .with("name", name)
                .with("content", base64::encode(content)),
            Self::UploadAnswered { tab, frame, window } => {
                within(tab, *frame).with("window", window.clone())
            }
            Self::PanAlike {
                tab,
                pointer,
                finger,
            } => on(tab).with("pointer", *pointer).with("finger", *finger),
            Self::FieldPaste { tab, text } => on(tab).with("text", text),
            Self::FieldFill {
                tab,
                username,
                password,
                code,
            } => on(tab)
                .with_some("username", username.as_ref())
                .with_some("password", password.as_ref())
                .with_some("code", code.as_ref()),
            Self::StreamStart { stream, tab, start } => started(*stream, tab, *start),
            Self::StreamControl { stream, change } => controlled(*stream, *change),
            Self::StreamStop { stream } => Object::new().with("stream", *stream),
            Self::WindowSize { tab, size } => on(tab)
                .with_some("width", size.map(|size| size.width))
                .with_some("height", size.map(|size| size.height)),
            Self::CookiesRead { domain } => Object::new().with("domain", domain),
        }
    }
}

impl fmt::Debug for Command {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Command({})", self.method().as_str())
    }
}

impl Request {
    pub fn message(&self) -> Object {
        let params = self
            .command
            .params()
            .with_some("timeoutMs", self.timeout_ms);
        Object::new()
            .with("type", "request")
            .with("id", self.id)
            .with("method", self.command.method())
            .with("params", params)
    }

    pub fn encode(&self) -> Result<Vec<u8>, FrameError> {
        encode_message(&self.message())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_prints_its_method_and_none_of_what_it_carries() {
        let request = Request {
            id: RequestId::FIRST,
            command: Command::FieldFill {
                tab: TabHandle::new("t1"),
                username: Some("someone".to_owned()),
                password: Some("hunter2".to_owned()),
                code: None,
            },
            timeout_ms: Some(1),
        };

        let printed = format!("{request:?}");

        assert!(printed.contains("Command(field_fill)"), "{printed}");
        assert!(!printed.contains("hunter2") && !printed.contains("someone"));
    }

    #[test]
    fn a_timeout_replaces_no_parameter_and_ids_count_from_one() {
        let request = Request {
            id: RequestId::FIRST.next().unwrap(),
            command: Command::Ping,
            timeout_ms: Some(30_000),
        };

        assert_eq!(
            r#"{"type":"request","id":2,"method":"ping","params":{"timeoutMs":30000}}"#,
            request.message().to_text()
        );
        assert_eq!(None, RequestId::new(0));
        assert_eq!(None, StreamId::new(0));
    }
}
