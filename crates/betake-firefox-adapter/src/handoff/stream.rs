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
    ActiveStream, BufferedFrame, ClosingStream, JPEG_LANE_LIMIT, OpeningStream, StreamKind,
};
use crate::adapter::{Adapter, admitted};
use crate::channel::ExtensionChannel;
use crate::clock::within;
use crate::extension_wire::value_to_wire_json;
use crate::failure::Failure;
use crate::input::whole;
use crate::outbox::STREAM_LANE_MESSAGES;
use crate::request::Request;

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

async fn open_stream(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    tab_id: betake_adapter_protocol::TabId,
    handle: TabHandle,
    channel: Rc<ExtensionChannel>,
    kind: StreamKind,
    start: StreamStart,
) -> Result<(), Failure> {
    admitted(&request)?;
    let ext_stream = adapter.handoff.borrow_mut().next_stream_id()?;
    let protocol_stream = ProtocolStreamId::from(request.id);
    adapter.handoff.borrow_mut().opening.insert(
        ext_stream,
        OpeningStream {
            protocol_stream,
            ext_stream,
            tab_id: tab_id.clone(),
            handle: handle.clone(),
            kind,
            channel: Rc::clone(&channel),
            buffered: VecDeque::new(),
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
            answered.map(|value| value_to_wire_json(&value))
        }
        Err(error) => Err(Failure::from(error)),
    };

    let opening = adapter.handoff.borrow_mut().opening.remove(&ext_stream);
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
        return Err(Failure::NotRunning);
    };

    let reply = match started {
        Ok(reply) => reply,
        Err(error) => {
            let ended = opening.ended;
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
            return Err(match (error, ended) {
                (Failure::Cancelled, _) => Failure::Cancelled,
                (_, Some(reason)) => end_failure(reason),
                (error, None) => error,
            });
        }
    };

    let cancelled = request.cancel.observe()
        || adapter.is_request_cancelled(request.id)
        || adapter.is_closing();
    let still_bound = adapter.is_active_channel(&opening.channel)
        && adapter
            .tabs
            .borrow()
            .handle(&opening.tab_id)
            .ok()
            .as_deref()
            == Some(opening.handle.as_str());
    let abort = if cancelled {
        Some(Failure::Cancelled)
    } else if let Some(reason) = opening.ended {
        Some(end_failure(reason))
    } else if !still_bound {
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
    let mut handoff = adapter.handoff.borrow_mut();
    handoff.sources.insert(opening.tab_id.clone(), source);
    if !opening.buffered.is_empty() {
        handoff
            .pending_open_frames
            .insert(request.id, opening.buffered.into_iter().collect());
    }
    handoff.active.insert(
        opening.ext_stream,
        ActiveStream {
            protocol_stream: opening.protocol_stream,
            ext_stream: opening.ext_stream,
            tab_id: opening.tab_id,
            handle: opening.handle,
            kind: opening.kind,
            channel: opening.channel,
            awaiting_key: false,
        },
    );
    Ok(())
}

pub async fn stream_frames_open(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::StreamFramesOpen,
) -> Result<(), Failure> {
    let channel = adapter.channel()?;
    let handle = TabHandle::new(adapter.tabs.borrow().handle(&call.tab_id)?);
    let quality = Finite::new(STREAM_FRAME_QUALITY).ok_or(Failure::Unexpected("ValueError"))?;
    let interval_ms =
        Finite::new(1000.0 / STREAM_FRAMES_PER_SECOND).ok_or(Failure::Unexpected("ValueError"))?;
    let start = StreamStart::Frames {
        size: WireSize {
            width: SCREEN_WIDTH,
            height: SCREEN_HEIGHT,
        },
        quality,
        interval_ms,
        snapshot_spacing: STREAM_SNAPSHOT_SPACING,
        source: adapter.stream_source(),
    };
    open_stream(
        adapter,
        request,
        call.tab_id,
        handle,
        channel,
        StreamKind::Frames,
        start,
    )
    .await
}

pub async fn stream_encoded_open(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::StreamEncodedOpen,
) -> Result<(), Failure> {
    let channel = adapter.channel()?;
    let handle = TabHandle::new(adapter.tabs.borrow().handle(&call.tab_id)?);
    if adapter.stream_source() != FrameSource::Compositor {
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
        adapter,
        request,
        call.tab_id,
        handle,
        channel,
        StreamKind::Encoded(codec),
        start,
    )
    .await
}

pub async fn stream_control(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::StreamControl,
) -> Result<StreamApplied, Failure> {
    let _channel = adapter.channel()?;
    let ext_stream = adapter
        .handoff
        .borrow()
        .encoded_stream(&call.tab_id)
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
    let reply = adapter
        .call_command(
            &request,
            &Command::StreamControl {
                stream: ext_stream,
                change,
            },
        )
        .await?;
    Ok(stream_applied_of(&reply))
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
    let Some(active) = active else {
        return Ok(());
    };
    adapter.purge_stream(call.stream);
    teardown_stream(&adapter, active.into_closing()).await;
    Ok(())
}

impl Adapter {
    pub(crate) fn extension_binary(&self, header: Bytes, payload: Bytes) {
        let Some(header_text) = std::str::from_utf8(&header).ok() else {
            return;
        };
        let Some(header_object) = WireJson::parse(header_text)
            .ok()
            .and_then(WireJson::into_object)
        else {
            return;
        };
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
                    if let Some(opening) = handoff.opening.get_mut(&stream) {
                        if opening.kind.is_frames() && opening.ended.is_none() {
                            opening.buffered.clear();
                            opening.buffered.push_back(BufferedFrame::Jpeg(frame));
                        }
                        return;
                    }
                    handoff
                        .active
                        .get(&stream)
                        .filter(|active| active.kind.is_frames())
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
                let (is_h264_delta, is_h264_key) = match &message.header {
                    EncodedHeader::Frame(unit) => (!unit.key, unit.key),
                    EncodedHeader::Still(_) => (false, false),
                };
                let action = {
                    let mut handoff = self.handoff.borrow_mut();
                    if let Some(opening) = handoff.opening.get_mut(&stream) {
                        if opening.kind.is_encoded() && opening.ended.is_none() {
                            while opening.buffered.len() >= STREAM_LANE_MESSAGES {
                                opening.buffered.pop_front();
                            }
                            opening.buffered.push_back(BufferedFrame::Encoded(message));
                        }
                        return;
                    }
                    let Some(active) = handoff
                        .active
                        .get_mut(&stream)
                        .filter(|active| active.kind.is_encoded())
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
                            if let Ok(pending) = channel.request_command(&Command::StreamControl {
                                stream,
                                change: StreamChange {
                                    keyframe: true,
                                    ..StreamChange::default()
                                },
                            }) {
                                pending.abandon();
                            }
                            return;
                        }
                        (protocol_stream, false)
                    } else if h264 && is_h264_key {
                        active.awaiting_key = false;
                        let purge = self.stream_queued(protocol_stream) >= STREAM_LANE_MESSAGES;
                        (protocol_stream, purge)
                    } else {
                        (protocol_stream, false)
                    }
                };
                let (protocol_stream, purge) = action;
                if purge {
                    self.purge_stream(protocol_stream);
                }
                self.emit_stream(
                    protocol_stream,
                    Event::StreamEncoded {
                        stream: protocol_stream,
                        message,
                    },
                    STREAM_LANE_MESSAGES,
                );
            }
        }
    }
}
