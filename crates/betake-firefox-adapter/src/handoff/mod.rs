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
use crate::private::BrowserKind;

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
    pub(super) browser: BrowserKind,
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
    pub(super) browser: BrowserKind,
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

pub(crate) struct StoppingGuard<'a> {
    adapter: &'a Adapter,
    browser: BrowserKind,
}

impl Drop for StoppingGuard<'_> {
    fn drop(&mut self) {
        self.adapter.handoff.borrow_mut().end_stopping(self.browser);
    }
}

pub struct HandoffState {
    next_stream: u64,
    next_aim: u64,
    editing: Editing,
    stopping_main: usize,
    stopping_private: usize,
    opening: BTreeMap<(BrowserKind, ExtensionStreamId), OpeningStream>,
    active: BTreeMap<(BrowserKind, ExtensionStreamId), ActiveStream>,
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
            stopping_main: 0,
            stopping_private: 0,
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

    fn stopping_count(&mut self, browser: BrowserKind) -> &mut usize {
        match browser {
            BrowserKind::Main => &mut self.stopping_main,
            BrowserKind::Private => &mut self.stopping_private,
        }
    }

    pub(crate) fn begin_stopping(&mut self, browser: BrowserKind) {
        *self.stopping_count(browser) += 1;
    }

    pub(crate) fn end_stopping(&mut self, browser: BrowserKind) {
        let count = self.stopping_count(browser);
        *count = count.saturating_sub(1);
    }

    pub(crate) fn is_stopping(&self, browser: BrowserKind) -> bool {
        match browser {
            BrowserKind::Main => self.stopping_main > 0,
            BrowserKind::Private => self.stopping_private > 0,
        }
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

    pub(super) fn encoded_stream(
        &self,
        browser: BrowserKind,
        tab_id: &TabId,
    ) -> Option<(Rc<ExtensionChannel>, ExtensionStreamId)> {
        self.active
            .values()
            .find(|stream| {
                stream.browser == browser && stream.tab_id == *tab_id && stream.kind.is_encoded()
            })
            .map(|stream| (Rc::clone(&stream.channel), stream.ext_stream))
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
}

impl Adapter {
    pub(crate) fn enter_stopping(&self, browser: BrowserKind) -> StoppingGuard<'_> {
        self.handoff.borrow_mut().begin_stopping(browser);
        StoppingGuard {
            adapter: self,
            browser,
        }
    }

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
        self.detach_streams(|_, stream_tab, _| stream_tab == tab_id, reason)
    }

    pub(crate) fn detach_browser_streams(
        &self,
        browser: BrowserKind,
        reason: StreamEndReason,
    ) -> Vec<ClosingStream> {
        self.detach_streams(|stream_browser, _, _| stream_browser == browser, reason)
    }

    pub(crate) async fn end_tab_streams(self: &Rc<Self>, tab_id: &TabId, reason: StreamEndReason) {
        let closing = self.detach_tab_streams(tab_id, reason);
        self.finish_closing_streams(closing).await;
    }

    pub(crate) async fn end_browser_streams(
        self: &Rc<Self>,
        browser: BrowserKind,
        reason: StreamEndReason,
    ) {
        let closing = self.detach_browser_streams(browser, reason);
        self.finish_closing_streams(closing).await;
    }

    pub(crate) async fn end_all_streams(self: &Rc<Self>, reason: StreamEndReason) {
        let closing = self.detach_streams(|_, _, _| true, reason);
        self.finish_closing_streams(closing).await;
    }

    pub(crate) fn channel_closed(&self, browser: BrowserKind, channel: &Rc<ExtensionChannel>) {
        if !self.is_active_channel_for(browser, channel) {
            return;
        }
        self.activity.notify_waiters();
        let closing = self.detach_streams(
            |stream_browser, _, stream_channel| {
                stream_browser == browser && Rc::ptr_eq(stream_channel, channel)
            },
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
        matches: impl Fn(BrowserKind, &TabId, &Rc<ExtensionChannel>) -> bool,
        reason: StreamEndReason,
    ) -> Vec<ClosingStream> {
        let (ended, closing) = {
            let mut handoff = self.handoff.borrow_mut();
            let keys: Vec<(BrowserKind, ExtensionStreamId)> = handoff
                .active
                .iter()
                .filter(|(_, stream)| matches(stream.browser, &stream.tab_id, &stream.channel))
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
                if opening.ended.is_none()
                    && matches(opening.browser, &opening.tab_id, &opening.channel)
                {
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
