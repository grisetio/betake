mod input;
mod stream;
#[cfg(test)]
mod tests;
mod window;

use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use betake_adapter_protocol::types::{EncodedHeader, EncodedMessage, Frame, StreamEndReason};
use betake_adapter_protocol::{Event, RequestId, StreamId as ProtocolStreamId, TabId};
use betake_firefox::keys::{Editing, HeldKeys};
use betake_firefox::launch::Platform;
use betake_firefox::plan::{Point, View};
use betake_firefox::wire::command::{Codec as WireCodec, FrameSource};
use betake_firefox::wire::ids::{StreamId as ExtensionStreamId, TabHandle};

use crate::adapter::Adapter;
use crate::channel::ExtensionChannel;
use crate::failure::Failure;
use crate::outbox::STREAM_LANE_MESSAGES;

pub use self::input::{focused_field, forward_input};
pub use self::stream::{stream_close, stream_control, stream_encoded_open, stream_frames_open};
pub use self::window::{size_window, window_room};

pub(crate) const JPEG_LANE_LIMIT: usize = 1;
pub(super) const VIDEO_TAG: u8 = 0;
pub(super) const STILL_TAG: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StreamKind {
    Frames,
    Encoded(WireCodec),
}

impl StreamKind {
    pub(super) const fn is_encoded(self) -> bool {
        matches!(self, Self::Encoded(_))
    }

    pub(super) const fn is_frames(self) -> bool {
        matches!(self, Self::Frames)
    }
}

#[derive(Debug, Clone)]
pub(super) enum BufferedFrame {
    Jpeg(Frame),
    Encoded(EncodedMessage),
}

pub(super) struct OpeningStream {
    pub(super) protocol_stream: ProtocolStreamId,
    pub(super) ext_stream: ExtensionStreamId,
    pub(super) tab_id: TabId,
    pub(super) handle: TabHandle,
    pub(super) kind: StreamKind,
    pub(super) channel: Rc<ExtensionChannel>,
    pub(super) buffered: VecDeque<BufferedFrame>,
    pub(super) dropped_h264: bool,
    pub(super) ended: Option<StreamEndReason>,
}

pub(super) struct ActiveStream {
    pub(super) protocol_stream: ProtocolStreamId,
    pub(super) ext_stream: ExtensionStreamId,
    pub(super) tab_id: TabId,
    pub(super) handle: TabHandle,
    pub(super) kind: StreamKind,
    pub(super) channel: Rc<ExtensionChannel>,
    pub(super) awaiting_key: bool,
}

pub(crate) struct ClosingStream {
    pub(super) ext_stream: ExtensionStreamId,
    pub(super) tab_id: TabId,
    pub(super) handle: TabHandle,
    pub(super) kind: StreamKind,
    pub(super) channel: Rc<ExtensionChannel>,
}

impl ActiveStream {
    pub(super) fn into_closing(self) -> ClosingStream {
        ClosingStream {
            ext_stream: self.ext_stream,
            tab_id: self.tab_id,
            handle: self.handle,
            kind: self.kind,
            channel: self.channel,
        }
    }
}

pub struct HandoffState {
    next_stream: u64,
    next_aim: u64,
    editing: Editing,
    stopping: bool,
    opening: BTreeMap<ExtensionStreamId, OpeningStream>,
    active: BTreeMap<ExtensionStreamId, ActiveStream>,
    pending_open_frames: BTreeMap<RequestId, Vec<BufferedFrame>>,
    views: BTreeMap<TabId, View>,
    sources: BTreeMap<TabId, FrameSource>,
    keys: BTreeMap<TabId, HeldKeys>,
    pans: BTreeMap<TabId, Point>,
    aims: BTreeMap<TabId, self::input::ActiveAim>,
}

impl Default for HandoffState {
    fn default() -> Self {
        Self {
            next_stream: 0,
            next_aim: 0,
            editing: Editing::of(Platform::current()),
            stopping: false,
            opening: BTreeMap::new(),
            active: BTreeMap::new(),
            pending_open_frames: BTreeMap::new(),
            views: BTreeMap::new(),
            sources: BTreeMap::new(),
            keys: BTreeMap::new(),
            pans: BTreeMap::new(),
            aims: BTreeMap::new(),
        }
    }
}

impl HandoffState {
    pub(super) fn editing(&self) -> Editing {
        self.editing
    }

    pub(crate) fn set_stopping(&mut self, stopping: bool) {
        self.stopping = stopping;
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.stopping
    }

    #[cfg(test)]
    pub(super) fn set_editing(&mut self, editing: Editing) {
        self.editing = editing;
    }

    pub(super) fn next_stream_id(&mut self) -> Result<ExtensionStreamId, Failure> {
        self.next_stream += 1;
        ExtensionStreamId::new(self.next_stream).ok_or(Failure::Unexpected("OverflowError"))
    }

    pub(super) fn next_aim_number(&mut self) -> u64 {
        self.next_aim += 1;
        self.next_aim
    }

    pub(super) fn has_encoded(&self, tab_id: &TabId) -> bool {
        self.active
            .values()
            .any(|stream| stream.tab_id == *tab_id && stream.kind.is_encoded())
            || self.opening.values().any(|stream| {
                stream.tab_id == *tab_id && stream.kind.is_encoded() && stream.ended.is_none()
            })
    }

    pub(super) fn encoded_stream(&self, tab_id: &TabId) -> Option<ExtensionStreamId> {
        self.active
            .values()
            .find(|stream| stream.tab_id == *tab_id && stream.kind.is_encoded())
            .map(|stream| stream.ext_stream)
    }

    pub(super) fn remove_active_by_protocol(
        &mut self,
        protocol_stream: ProtocolStreamId,
    ) -> Option<ActiveStream> {
        let key = self
            .active
            .iter()
            .find(|(_, stream)| stream.protocol_stream == protocol_stream)
            .map(|(key, _)| *key)?;
        self.active.remove(&key)
    }

    pub(crate) fn discard_pending_open_frames(&mut self, id: RequestId) {
        self.pending_open_frames.remove(&id);
    }

    pub(crate) fn forget_tab(&mut self, tab_id: &TabId) {
        self.views.remove(tab_id);
        self.sources.remove(tab_id);
        self.keys.remove(tab_id);
        self.pans.remove(tab_id);
        if let Some(aim) = self.aims.remove(tab_id) {
            aim.stop.ask();
        }
    }

    pub(crate) fn reset(&mut self) {
        self.opening.clear();
        self.active.clear();
        self.pending_open_frames.clear();
        self.views.clear();
        self.sources.clear();
        self.keys.clear();
        self.pans.clear();
        for (_, aim) in std::mem::take(&mut self.aims) {
            aim.stop.ask();
        }
    }
}

impl Adapter {
    pub(crate) fn flush_opening_frames(&self, id: RequestId) {
        let Some(frames) = self.handoff.borrow_mut().pending_open_frames.remove(&id) else {
            return;
        };
        let stream = ProtocolStreamId::from(id);
        for buffered in frames {
            match buffered {
                BufferedFrame::Jpeg(frame) => {
                    self.emit_stream(
                        stream,
                        Event::StreamFrame { stream, frame },
                        JPEG_LANE_LIMIT,
                    );
                }
                BufferedFrame::Encoded(message) => {
                    let is_still = matches!(message.header, EncodedHeader::Still(_));
                    self.emit_stream_tagged(
                        stream,
                        Event::StreamEncoded { stream, message },
                        STREAM_LANE_MESSAGES,
                        if is_still { STILL_TAG } else { VIDEO_TAG },
                        is_still,
                    );
                }
            }
        }
    }

    pub(crate) fn detach_tab_streams(
        &self,
        tab_id: &TabId,
        reason: StreamEndReason,
    ) -> Vec<ClosingStream> {
        self.detach_streams(|stream_tab, _| stream_tab == tab_id, reason)
    }

    pub(crate) async fn end_tab_streams(self: &Rc<Self>, tab_id: &TabId, reason: StreamEndReason) {
        let closing = self.detach_tab_streams(tab_id, reason);
        self.finish_closing_streams(closing).await;
    }

    pub(crate) async fn end_all_streams(self: &Rc<Self>, reason: StreamEndReason) {
        let closing = self.detach_streams(|_, _| true, reason);
        self.finish_closing_streams(closing).await;
    }

    pub(crate) fn channel_closed(&self, channel: &Rc<ExtensionChannel>) {
        if !self.is_active_channel(channel) {
            return;
        }
        let closing = self.detach_streams(
            |_, stream_channel| Rc::ptr_eq(stream_channel, channel),
            StreamEndReason::EngineStopped,
        );
        let mut handoff = self.handoff.borrow_mut();
        for stream in closing {
            handoff.views.remove(&stream.tab_id);
            handoff.sources.remove(&stream.tab_id);
            handoff.pans.remove(&stream.tab_id);
            if stream.kind.is_frames() {
                handoff.keys.remove(&stream.tab_id);
            }
            if let Some(aim) = handoff.aims.remove(&stream.tab_id) {
                aim.stop.ask();
            }
        }
    }

    pub(crate) fn detach_streams(
        &self,
        matches: impl Fn(&TabId, &Rc<ExtensionChannel>) -> bool,
        reason: StreamEndReason,
    ) -> Vec<ClosingStream> {
        let (ended, closing) = {
            let mut handoff = self.handoff.borrow_mut();
            let keys: Vec<ExtensionStreamId> = handoff
                .active
                .iter()
                .filter(|(_, stream)| matches(&stream.tab_id, &stream.channel))
                .map(|(key, _)| *key)
                .collect();
            let mut ended = Vec::with_capacity(keys.len());
            let mut closing = Vec::with_capacity(keys.len());
            for key in keys {
                if let Some(stream) = handoff.active.remove(&key) {
                    ended.push(stream.protocol_stream);
                    closing.push(stream.into_closing());
                }
            }
            for opening in handoff.opening.values_mut() {
                if opening.ended.is_none() && matches(&opening.tab_id, &opening.channel) {
                    opening.ended = Some(reason);
                    opening.buffered.clear();
                }
            }
            (ended, closing)
        };
        for stream in ended {
            self.purge_stream(stream);
            self.emit(Event::StreamEnded { stream, reason });
        }
        closing
    }

    pub(crate) async fn finish_closing_streams(self: &Rc<Self>, closing: Vec<ClosingStream>) {
        for stream in closing {
            self::stream::teardown_stream(self, stream).await;
        }
    }
}
