use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::types::{
    Crop, CropChange as ProtocolCropChange, EncodedCodec, EncodedHeader, EncodedMessage,
    EncodedProfile, EncodedStill, EncodedUnit, Frame, Rectangle, StreamApplied, StreamEndReason,
};
use betake_adapter_protocol::{Bytes, Event, FiniteF64, StreamId as ProtocolStreamId, ops};
use betake_firefox::wire::command::{
    Codec as WireCodec, Command, Crop as WireCrop, CropChange as WireCropChange, FrameSource,
    Profile as WireProfile, Size as WireSize, StreamChange, StreamStart, StreamTuning,
};
use betake_firefox::wire::error::ExtensionError;
use betake_firefox::wire::ids::{StreamId as ExtensionStreamId, TabHandle};
use betake_firefox::wire::json::{Finite, Json as WireJson, Object as WireObject};
use betake_firefox::wire::stream::{EncodedKind, StreamHeader, classify_header};

use super::input::finish_aim;
use super::{
    ActiveStream, BufferedFrame, ClosingStream, JPEG_LANE_LIMIT, OpeningStream, STILL_TAG,
    StreamKind, VIDEO_TAG,
};
use crate::adapter::{Adapter, admitted};
use crate::channel::ExtensionChannel;
use crate::clock::within;
use crate::failure::Failure;
use crate::input::whole;
use crate::outbox::STREAM_LANE_MESSAGES;
use crate::private::BrowserKind;
use crate::request::Request;
use crate::tabs::TabBinding;

const SCREEN_WIDTH: u32 = 1920;
const SCREEN_HEIGHT: u32 = 1080;
const STREAM_FRAME_QUALITY: f64 = 70.0 / 100.0;
const STREAM_FRAMES_PER_SECOND: f64 = 30.0;
const STREAM_SNAPSHOT_SPACING: u32 = 10;
const MIN_ENCODED_BITRATE: i64 = 100_000;
const STREAM_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

fn invalid_stream() -> Failure {
    Failure::Extension(ExtensionError::Other("invalid_stream".to_owned()))
}

fn wire_codec(codec: EncodedCodec) -> WireCodec {
    match codec {
        EncodedCodec::H264 => WireCodec::H264,
        EncodedCodec::Png => WireCodec::Png,
    }
}

fn wire_profile(profile: EncodedProfile) -> WireProfile {
    match profile {
        EncodedProfile::ConstrainedBaseline => WireProfile::ConstrainedBaseline,
        EncodedProfile::ConstrainedHigh => WireProfile::ConstrainedHigh,
    }
}

fn optional_positive_u32(value: Option<i64>) -> Result<Option<u32>, Failure> {
    match value {
        None => Ok(None),
        Some(value) if value > 0 => u32::try_from(value).map(Some).map_err(|_| invalid_stream()),
        Some(_) => Err(invalid_stream()),
    }
}

fn optional_bitrate(value: Option<i64>) -> Result<Option<u64>, Failure> {
    match value {
        None => Ok(None),
        Some(value) if value < MIN_ENCODED_BITRATE => Err(Failure::BitrateTooLow),
        Some(value) => u64::try_from(value).map(Some).map_err(|_| invalid_stream()),
    }
}

fn wire_crop_change(change: ProtocolCropChange) -> Result<WireCropChange, Failure> {
    match change {
        ProtocolCropChange::Keep => Ok(WireCropChange::Keep),
        ProtocolCropChange::Clear => Ok(WireCropChange::Clear),
        ProtocolCropChange::Set(set) => {
            let x = u32::try_from(set.crop.x).map_err(|_| invalid_stream())?;
            let y = u32::try_from(set.crop.y).map_err(|_| invalid_stream())?;
            let width = optional_positive_u32(Some(set.crop.width))?.ok_or_else(invalid_stream)?;
            let height =
                optional_positive_u32(Some(set.crop.height))?.ok_or_else(invalid_stream)?;
            Ok(WireCropChange::Set(WireCrop {
                x,
                y,
                width,
                height,
            }))
        }
    }
}

fn end_failure(reason: StreamEndReason) -> Failure {
    match reason {
        StreamEndReason::TabClosed => Failure::TabNotFound,
        StreamEndReason::EngineStopped | StreamEndReason::Failed => Failure::NotRunning,
    }
}

fn stream_applied_of(reply: &WireJson) -> StreamApplied {
    let Some(fields) = reply.as_object() else {
        return StreamApplied {
            bitrate: None,
            max_fps: None,
            width: None,
            height: None,
            crop: None,
        };
    };
    let crop = fields
        .get("crop")
        .and_then(WireJson::as_object)
        .and_then(|crop| {
            Some(Crop {
                x: whole(crop.get("x"))?,
                y: whole(crop.get("y"))?,
                width: whole(crop.get("width"))?,
                height: whole(crop.get("height"))?,
            })
        });
    StreamApplied {
        bitrate: whole(fields.get("bitrate")),
        max_fps: whole(fields.get("max_fps")),
        width: whole(fields.get("width")),
        height: whole(fields.get("height")),
        crop,
    }
}

fn count_i64(fields: &WireObject, key: &str) -> Option<i64> {
    i64::try_from(fields.get(key)?.as_u64()?).ok()
}

fn ratio_f64(fields: &WireObject, key: &str) -> Option<FiniteF64> {
    FiniteF64::new(fields.get(key)?.as_number()?.as_f64()?)
}

fn encoded_header_of(
    kind: EncodedKind,
    stream: ExtensionStreamId,
    header: &WireObject,
) -> Option<EncodedHeader> {
    let stream = i64::try_from(stream.get()).ok()?;
    let composite = count_i64(header, "composite")?;
    let device_pixel_ratio = ratio_f64(header, "device_pixel_ratio")?;
    match kind {
        EncodedKind::Unit => {
            let source = header.get("source")?.as_object()?;
            Some(EncodedHeader::Frame(EncodedUnit {
                stream,
                codec: EncodedCodec::H264,
                composite,
                timestamp_us: count_i64(header, "timestamp_us")?,
                key: header.get("key")?.as_bool()?,
                width: count_i64(header, "width")?,
                height: count_i64(header, "height")?,
                profile: header.text("profile")?.to_owned(),
                source: Rectangle {
                    x: count_i64(source, "x")?,
                    y: count_i64(source, "y")?,
                    width: count_i64(source, "width")?,
                    height: count_i64(source, "height")?,
                },
                device_pixel_ratio,
            }))
        }
        EncodedKind::Still => Some(EncodedHeader::Still(EncodedStill {
            stream,
            codec: EncodedCodec::Png,
            composite,
            x: count_i64(header, "x")?,
            y: count_i64(header, "y")?,
            width: count_i64(header, "width")?,
            height: count_i64(header, "height")?,
            device_pixel_ratio,
        })),
    }
}

async fn cleanup_call(channel: &Rc<ExtensionChannel>, command: Command) {
    let Ok(mut pending) = channel.request_command_with_timeout(
        &command,
        Some(u64::try_from(STREAM_CLEANUP_TIMEOUT.as_millis()).unwrap_or(u64::MAX)),
    ) else {
        return;
    };
    let _ = within(STREAM_CLEANUP_TIMEOUT, pending.reply()).await;
}

pub(super) async fn teardown_stream(adapter: &Rc<Adapter>, closing: ClosingStream) {
    finish_aim(adapter, &closing.tab_id, true).await;
    {
        let mut handoff = adapter.handoff.borrow_mut();
        handoff.views.remove(&closing.tab_id);
        handoff.sources.remove(&closing.tab_id);
        handoff.pans.remove(&closing.tab_id);
        if closing.kind.is_frames() {
            handoff.keys.remove(&closing.tab_id);
        }
    }
    if closing.channel.is_open() {
        cleanup_call(
            &closing.channel,
            Command::StreamStop {
                stream: closing.ext_stream,
            },
        )
        .await;
    }
    if closing.channel.is_open() {
        let held = tokio::select! {
            biased;
            () = adapter.closed() => None,
            held = adapter.input_gate.lock() => Some(held),
        };
        if let Some(_turn) = held {
            cleanup_call(
                &closing.channel,
                Command::InputRelease {
                    tab: closing.handle,
                },
            )
            .await;
        }
    }
}

fn request_keyframe(channel: &Rc<ExtensionChannel>, stream: ExtensionStreamId) {
    if let Ok(pending) = channel.request_command(&Command::StreamControl {
        stream,
        change: StreamChange {
            keyframe: true,
            ..StreamChange::default()
        },
    }) {
        pending.abandon();
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "stream opening threads browser, tab binding, channel, and wire start request directly"
)]
async fn open_stream(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    browser: BrowserKind,
    tab_id: betake_adapter_protocol::TabId,
    handle: TabHandle,
    channel: Rc<ExtensionChannel>,
    kind: StreamKind,
    start: StreamStart,
) -> Result<(), Failure> {
    admitted(&request)?;
    if adapter.handoff.borrow().is_stopping(browser) {
        return Err(Failure::NotRunning);
    }
    let ext_stream = adapter.handoff.borrow_mut().next_stream_id()?;
    let protocol_stream = ProtocolStreamId::from(request.id);
    adapter.handoff.borrow_mut().opening.insert(
        (browser, ext_stream),
        OpeningStream {
            browser,
            protocol_stream,
            ext_stream,
            tab_id: tab_id.clone(),
            handle: handle.clone(),
            kind,
            channel: Rc::clone(&channel),
            buffered: VecDeque::new(),
            dropped_h264: false,
            ended: None,
        },
    );
    let command = Command::StreamStart {
        stream: ext_stream,
        tab: handle.clone(),
        start,
    };
    let budget = request.deadline().remaining_ms();
    let started = match channel.request_command_with_timeout(&command, Some(budget)) {
        Ok(mut pending) => {
            let answered = adapter.answer(&request, &mut pending).await;
            if answered.is_err() {
                pending.abandon();
            }
            answered
        }
        Err(error) => Err(Failure::from(error)),
    };

    let opening = adapter
        .handoff
        .borrow_mut()
        .opening
        .remove(&(browser, ext_stream));
    let Some(opening) = opening else {
        teardown_stream(
            &adapter,
            ClosingStream {
                ext_stream,
                tab_id,
                handle,
                kind,
                channel,
            },
        )
        .await;
        return Err(match started {
            Err(error) => error,
            Ok(_) => Failure::NotRunning,
        });
    };

    let reply = match started {
        Ok(reply) => reply,
        Err(error) => {
            teardown_stream(
                &adapter,
                ClosingStream {
                    ext_stream: opening.ext_stream,
                    tab_id: opening.tab_id,
                    handle: opening.handle,
                    kind: opening.kind,
                    channel: opening.channel,
                },
            )
            .await;
            return Err(error);
        }
    };

    let cancelled = request.cancel.observe()
        || adapter.is_request_cancelled(request.id)
        || adapter.is_closing();
    let stopping = adapter.handoff.borrow().is_stopping(opening.browser);
    let still_bound = adapter.is_active_channel_for(opening.browser, &opening.channel)
        && adapter
            .tabs
            .borrow()
            .binding(&opening.tab_id)
            .ok()
            .is_some_and(|binding| {
                binding.browser == opening.browser && binding.handle == opening.handle.as_str()
            });
    let abort = if cancelled {
        Some(Failure::Cancelled)
    } else if let Some(reason) = opening.ended {
        Some(end_failure(reason))
    } else if stopping || !still_bound {
        Some(Failure::NotRunning)
    } else {
        None
    };

    if let Some(failure) = abort {
        teardown_stream(
            &adapter,
            ClosingStream {
                ext_stream: opening.ext_stream,
                tab_id: opening.tab_id,
                handle: opening.handle,
                kind: opening.kind,
                channel: opening.channel,
            },
        )
        .await;
        return Err(failure);
    }

    let source = match opening.kind {
        StreamKind::Encoded(_) => FrameSource::Compositor,
        StreamKind::Frames => match reply.as_object().and_then(|fields| fields.text("source")) {
            Some("compositor") => FrameSource::Compositor,
            _ => FrameSource::Snapshot,
        },
    };
    let dropped_h264 = opening.dropped_h264;
    let active_channel = Rc::clone(&opening.channel);
    let active_ext_stream = opening.ext_stream;
    {
        let mut handoff = adapter.handoff.borrow_mut();
        handoff.sources.insert(opening.tab_id.clone(), source);
        if !opening.buffered.is_empty() {
            handoff
                .pending_open_frames
                .insert(request.id, opening.buffered.into_iter().collect());
        }
        handoff.active.insert(
            (opening.browser, opening.ext_stream),
            ActiveStream {
                browser: opening.browser,
                protocol_stream: opening.protocol_stream,
                ext_stream: opening.ext_stream,
                tab_id: opening.tab_id,
                handle: opening.handle,
                kind: opening.kind,
                channel: opening.channel,
                awaiting_key: dropped_h264,
            },
        );
    }
    if dropped_h264 {
        request_keyframe(&active_channel, active_ext_stream);
    }
    Ok(())
}

pub async fn stream_frames_open(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::StreamFramesOpen,
) -> Result<(), Failure> {
    let TabBinding { browser, handle } = adapter.tabs.borrow().binding(&call.tab_id)?;
    adapter
        .run_for_browser(browser, async {
            let channel = adapter.channel_for(browser)?;
            let quality =
                Finite::new(STREAM_FRAME_QUALITY).ok_or(Failure::Unexpected("ValueError"))?;
            let interval_ms = Finite::new(1000.0 / STREAM_FRAMES_PER_SECOND)
                .ok_or(Failure::Unexpected("ValueError"))?;
            let start = StreamStart::Frames {
                size: WireSize {
                    width: SCREEN_WIDTH,
                    height: SCREEN_HEIGHT,
                },
                quality,
                interval_ms,
                snapshot_spacing: STREAM_SNAPSHOT_SPACING,
                source: adapter.stream_source_for(browser),
            };
            open_stream(
                Rc::clone(&adapter),
                Rc::clone(&request),
                browser,
                call.tab_id,
                TabHandle::new(handle),
                channel,
                StreamKind::Frames,
                start,
            )
            .await
        })
        .await
}

pub async fn stream_encoded_open(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::StreamEncodedOpen,
) -> Result<(), Failure> {
    let TabBinding { browser, handle } = adapter.tabs.borrow().binding(&call.tab_id)?;
    adapter
        .run_for_browser(browser, async {
            let channel = adapter.channel_for(browser)?;
            if adapter.stream_source_for(browser) != FrameSource::Compositor {
                return Err(Failure::UnsupportedCodec);
            }
            let bitrate = optional_bitrate(call.bitrate)?;
            if adapter.handoff.borrow().has_encoded(&call.tab_id) {
                return Err(Failure::EncodedStreamRunning);
            }
            let codec = wire_codec(call.codec);
            let start = StreamStart::Encoded {
                codec,
                stills: call.stills,
                profile: wire_profile(call.profile),
                tuning: StreamTuning {
                    bitrate,
                    max_fps: optional_positive_u32(call.max_fps)?,
                    width: optional_positive_u32(call.width)?,
                    height: optional_positive_u32(call.height)?,
                },
            };
            open_stream(
                Rc::clone(&adapter),
                Rc::clone(&request),
                browser,
                call.tab_id,
                TabHandle::new(handle),
                channel,
                StreamKind::Encoded(codec),
                start,
            )
            .await
        })
        .await
}

pub async fn stream_control(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::StreamControl,
) -> Result<StreamApplied, Failure> {
    let browser = adapter
        .tabs
        .borrow()
        .binding(&call.tab_id)
        .map_or(BrowserKind::Main, |binding| binding.browser);
    adapter
        .run_for_browser(browser, async {
            let _channel = adapter.channel_for(browser)?;
            let (channel, ext_stream) = adapter
                .handoff
                .borrow()
                .encoded_stream(browser, &call.tab_id)
                .ok_or(Failure::NoEncodedStream)?;
            let bitrate = optional_bitrate(call.bitrate)?;
            let change = StreamChange {
                tuning: StreamTuning {
                    bitrate,
                    max_fps: optional_positive_u32(call.max_fps)?,
                    width: optional_positive_u32(call.width)?,
                    height: optional_positive_u32(call.height)?,
                },
                crop: wire_crop_change(call.crop)?,
                keyframe: call.keyframe,
            };
            if !adapter.is_active_channel_for(browser, &channel) {
                return Err(Failure::NotRunning);
            }
            let reply = adapter
                .call_command_on_channel(
                    &channel,
                    &request,
                    &Command::StreamControl {
                        stream: ext_stream,
                        change,
                    },
                )
                .await?;
            Ok(stream_applied_of(&reply))
        })
        .await
}

pub async fn stream_close(
    adapter: Rc<Adapter>,
    _request: Rc<Request>,
    call: ops::StreamClose,
) -> Result<(), Failure> {
    let active = adapter
        .handoff
        .borrow_mut()
        .remove_active_by_protocol(call.stream);
    adapter.purge_stream(call.stream);
    let Some(active) = active else {
        return Ok(());
    };
    teardown_stream(&adapter, active.into_closing()).await;
    Ok(())
}

fn buffer_opening_encoded(opening: &mut OpeningStream, message: EncodedMessage) {
    let h264 = opening.kind == StreamKind::Encoded(WireCodec::H264);
    if !h264 {
        while opening.buffered.len() >= STREAM_LANE_MESSAGES {
            opening.buffered.pop_front();
        }
        opening.buffered.push_back(BufferedFrame::Encoded(message));
        return;
    }
    match &message.header {
        EncodedHeader::Frame(unit) if unit.key => {
            if opening.buffered.len() >= STREAM_LANE_MESSAGES {
                opening.buffered.clear();
            }
            opening.dropped_h264 = false;
            opening.buffered.push_back(BufferedFrame::Encoded(message));
        }
        EncodedHeader::Frame(_) => {
            if opening.dropped_h264 {
                return;
            }
            if opening.buffered.len() >= STREAM_LANE_MESSAGES {
                opening.dropped_h264 = true;
                return;
            }
            opening.buffered.push_back(BufferedFrame::Encoded(message));
        }
        EncodedHeader::Still(_) => {
            if opening.buffered.len() >= STREAM_LANE_MESSAGES {
                let Some(oldest_still) = opening.buffered.iter().position(|item| {
                    matches!(
                        item,
                        BufferedFrame::Encoded(EncodedMessage {
                            header: EncodedHeader::Still(_),
                            ..
                        })
                    )
                }) else {
                    return;
                };
                opening.buffered.remove(oldest_still);
            }
            opening.buffered.push_back(BufferedFrame::Encoded(message));
        }
    }
}

impl Adapter {
    pub(crate) fn extension_binary(
        &self,
        browser: BrowserKind,
        channel: &Rc<ExtensionChannel>,
        header_object: WireObject,
        payload: Bytes,
    ) {
        let Some(classified) = classify_header(header_object, payload.len()) else {
            return;
        };
        match classified {
            StreamHeader::Jpeg {
                stream,
                width,
                height,
            } => {
                let (Ok(width), Ok(height)) = (i64::try_from(width), i64::try_from(height)) else {
                    return;
                };
                let frame = Frame {
                    jpeg: payload,
                    width,
                    height,
                };
                let target = {
                    let mut handoff = self.handoff.borrow_mut();
                    if let Some(opening) = handoff.opening.get_mut(&(browser, stream)) {
                        if opening.kind.is_frames()
                            && opening.ended.is_none()
                            && Rc::ptr_eq(&opening.channel, channel)
                        {
                            opening.buffered.clear();
                            opening.buffered.push_back(BufferedFrame::Jpeg(frame));
                        }
                        return;
                    }
                    handoff
                        .active
                        .get(&(browser, stream))
                        .filter(|active| {
                            active.kind.is_frames() && Rc::ptr_eq(&active.channel, channel)
                        })
                        .map(|active| active.protocol_stream)
                };
                if let Some(protocol_stream) = target {
                    self.emit_stream(
                        protocol_stream,
                        Event::StreamFrame {
                            stream: protocol_stream,
                            frame,
                        },
                        JPEG_LANE_LIMIT,
                    );
                }
            }
            StreamHeader::Encoded {
                kind,
                stream,
                header,
            } => {
                let Some(encoded_header) = encoded_header_of(kind, stream, &header) else {
                    return;
                };
                let message = EncodedMessage {
                    header: encoded_header,
                    payload,
                };
                let (is_h264_delta, is_h264_key, is_still) = match &message.header {
                    EncodedHeader::Frame(unit) => (!unit.key, unit.key, false),
                    EncodedHeader::Still(_) => (false, false, true),
                };
                let action = {
                    let mut handoff = self.handoff.borrow_mut();
                    if let Some(opening) = handoff.opening.get_mut(&(browser, stream)) {
                        if opening.kind.is_encoded()
                            && opening.ended.is_none()
                            && Rc::ptr_eq(&opening.channel, channel)
                        {
                            buffer_opening_encoded(opening, message);
                        }
                        return;
                    }
                    let Some(active) =
                        handoff.active.get_mut(&(browser, stream)).filter(|active| {
                            active.kind.is_encoded() && Rc::ptr_eq(&active.channel, channel)
                        })
                    else {
                        return;
                    };
                    let protocol_stream = active.protocol_stream;
                    let h264 = active.kind == StreamKind::Encoded(WireCodec::H264);
                    if h264 && is_h264_delta {
                        if active.awaiting_key {
                            return;
                        }
                        if self.stream_queued(protocol_stream) >= STREAM_LANE_MESSAGES {
                            active.awaiting_key = true;
                            let channel = Rc::clone(&active.channel);
                            drop(handoff);
                            request_keyframe(&channel, stream);
                            return;
                        }
                        (protocol_stream, false, VIDEO_TAG, false)
                    } else if h264 && is_h264_key {
                        active.awaiting_key = false;
                        let purge = self.stream_queued(protocol_stream) >= STREAM_LANE_MESSAGES;
                        (protocol_stream, purge, VIDEO_TAG, false)
                    } else if is_still {
                        (protocol_stream, false, STILL_TAG, h264)
                    } else {
                        (protocol_stream, false, VIDEO_TAG, false)
                    }
                };
                let (protocol_stream, purge, tag, replace_same_tag_only) = action;
                if purge {
                    self.purge_stream(protocol_stream);
                }
                self.emit_stream_tagged(
                    protocol_stream,
                    Event::StreamEncoded {
                        stream: protocol_stream,
                        message,
                    },
                    STREAM_LANE_MESSAGES,
                    tag,
                    replace_same_tag_only,
                );
            }
        }
    }
}
