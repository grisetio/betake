use std::sync::{Mutex, MutexGuard, PoisonError};

use betake_adapter_protocol::types::{
    Dialog, DialogKind, LaunchConfiguration, PageLoad, PageOpened, StreamEndReason,
};
use betake_adapter_protocol::{AdapterSession, Encoded, Event, RequestId, SendError};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::backend::{BackendEvent, DialogKey, DownloadKey, PageKey, PageKeys};
use crate::tabs::{Download, Requested, Tabs};

pub(crate) const QUEUED_ITEMS: usize = 16_384;
const QUEUED_FRAMES: usize = 64;
const QUEUED_FRAME_BYTES: usize = 16 << 20;

pub(crate) type Answer = Box<dyn FnOnce(&mut AdapterSession) -> Result<(), SendError> + Send>;

pub(crate) enum Timeline {
    Emit(Event),
    Dismiss(PageKey, DialogKey),
    Discard(DownloadKey),
    Answer {
        id: RequestId,
        opens_stream: bool,
        answer: Answer,
    },
    Write(Encoded),
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Charge {
    frame_bytes: Option<usize>,
}

impl Charge {
    pub(crate) fn of(event: Option<&Event>) -> Self {
        let mut charge = Self::default();
        if let Some(Event::StreamFrame { frame, .. }) = event {
            charge.frame_bytes = Some(frame.jpeg.len());
        }
        charge
    }
}

impl Timeline {
    fn frame_bytes(&self) -> Option<usize> {
        if let Self::Emit(Event::StreamFrame { frame, .. }) = self {
            Some(frame.jpeg.len())
        } else {
            None
        }
    }
}

#[derive(Debug, Default)]
struct Backlog {
    items: usize,
    frames: usize,
    frame_bytes: usize,
    overflowed: bool,
}

#[derive(Debug)]
pub(crate) struct Mirror {
    tabs: Mutex<Tabs>,
    backlog: Mutex<Backlog>,
    timeline: mpsc::UnboundedSender<Timeline>,
    overflowed: watch::Sender<bool>,
    pub(crate) pages: PageKeys,
}

impl std::fmt::Debug for Timeline {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Emit(event) => write!(formatter, "Emit({})", event.name()),
            Self::Dismiss(page, key) => write!(formatter, "Dismiss({page:?}, {key:?})"),
            Self::Discard(download) => write!(formatter, "Discard({})", download.as_str()),
            Self::Answer { id, .. } => write!(formatter, "Answer({id})"),
            Self::Write(_) => formatter.write_str("Write"),
        }
    }
}

impl Mirror {
    pub(crate) fn new(timeline: mpsc::UnboundedSender<Timeline>) -> Self {
        Self {
            tabs: Mutex::new(Tabs::default()),
            backlog: Mutex::new(Backlog::default()),
            timeline,
            overflowed: watch::Sender::new(false),
            pages: PageKeys::default(),
        }
    }

    pub(crate) fn overflowed(&self) -> watch::Receiver<bool> {
        self.overflowed.subscribe()
    }

    pub(crate) fn tabs(&self) -> MutexGuard<'_, Tabs> {
        self.tabs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn backlog(&self) -> MutexGuard<'_, Backlog> {
        self.backlog.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn admit(&self, backlog: &mut Backlog) -> bool {
        if backlog.items >= QUEUED_ITEMS {
            if !backlog.overflowed {
                backlog.overflowed = true;
                self.overflowed.send_replace(true);
            }
            return false;
        }
        backlog.items += 1;
        true
    }

    fn send(&self, item: Timeline) {
        let frame_bytes = item.frame_bytes();
        let mut backlog = self.backlog();
        if let Some(bytes) = frame_bytes
            && (backlog.frames >= QUEUED_FRAMES
                || backlog.frame_bytes.saturating_add(bytes) > QUEUED_FRAME_BYTES)
        {
            return;
        }
        if !self.admit(&mut backlog) {
            return;
        }
        if let Some(bytes) = frame_bytes {
            backlog.frames += 1;
            backlog.frame_bytes += bytes;
        }
        drop(self.timeline.send(item));
    }

    pub(crate) fn reserve(&self) -> bool {
        let mut backlog = self.backlog();
        self.admit(&mut backlog)
    }

    pub(crate) fn delivered(&self, charge: Charge) {
        let mut backlog = self.backlog();
        backlog.items = backlog.items.saturating_sub(1);
        if let Some(bytes) = charge.frame_bytes {
            backlog.frames = backlog.frames.saturating_sub(1);
            backlog.frame_bytes = backlog.frame_bytes.saturating_sub(bytes);
        }
    }

    pub(crate) fn emit(&self, event: Event) {
        self.send(Timeline::Emit(event));
    }

    pub(crate) fn answer(&self, id: RequestId, opens_stream: bool, answer: Answer) {
        drop(self.timeline.send(Timeline::Answer {
            id,
            opens_stream,
            answer,
        }));
    }

    pub(crate) fn write(&self, encoded: Encoded) {
        self.send(Timeline::Write(encoded));
    }

    pub(crate) fn stopped(&self) {
        let mut tabs = self.tabs();
        for (tab_id, streams) in tabs.drain() {
            for stream in streams {
                self.emit(Event::StreamEnded {
                    stream,
                    reason: StreamEndReason::EngineStopped,
                });
            }
            self.emit(Event::PageClosed { tab_id });
        }
        self.launched(None);
    }

    pub(crate) fn discard(&self, downloads: Vec<DownloadKey>) {
        for download in downloads {
            self.send(Timeline::Discard(download));
        }
    }

    pub(crate) fn launched(&self, configuration: Option<LaunchConfiguration>) {
        self.emit(Event::LaunchConfiguration { configuration });
    }

    pub(crate) fn dialog_closed(&self, page: PageKey, key: DialogKey) {
        let mut tabs = self.tabs();
        if let Some((tab_id, state)) = tabs.on_page(page)
            && state.dialog.as_ref().is_some_and(|(held, _)| *held == key)
        {
            state.dialog = None;
            state.touch();
            self.emit(Event::DialogClosed { tab_id });
        }
    }

    pub(crate) fn apply(&self, event: BackendEvent) {
        let mut tabs = self.tabs();
        match event {
            BackendEvent::PageOpened {
                page,
                opener,
                url,
                title,
            } => {
                let opener_tab_id = opener.and_then(|opener| tabs.of_page(opener).cloned());
                if let Ok(tab) = tabs.open(None, page, url, title)
                    && let Ok(tab) = tabs.describe(&tab)
                {
                    self.emit(Event::PageOpened {
                        opened: PageOpened {
                            tab,
                            opener_tab_id,
                            private: false,
                        },
                    });
                }
            }
            BackendEvent::PageClosed { page } => {
                let Some((tab_id, state)) = tabs.close_page(page) else {
                    return;
                };
                self.discard(state.downloads);
                for stream in state.streams {
                    self.emit(Event::StreamEnded {
                        stream,
                        reason: StreamEndReason::TabClosed,
                    });
                }
                if state.closing == 0 {
                    self.emit(Event::PageClosed { tab_id });
                } else {
                    tabs.withhold_close(page, tab_id, state.closing);
                }
            }
            BackendEvent::Navigated { page, url } => {
                if let Some((tab_id, state)) = tabs.on_page(page) {
                    state.url.clone_from(&url);
                    state.touch();
                    self.emit(Event::TabNavigated { tab_id, url });
                }
            }
            BackendEvent::DocumentChanged { page } => {
                if let Some((tab_id, state)) = tabs.on_page(page) {
                    state.touch();
                    self.emit(Event::DocumentChanged { tab_id });
                }
            }
            BackendEvent::Titled { page, title } => {
                if let Some((_, state)) = tabs.on_page(page) {
                    state.title = title;
                }
            }
            BackendEvent::Loaded { page, url, status } => {
                if let Some((tab_id, _)) = tabs.on_page(page) {
                    self.emit(Event::PageLoaded {
                        tab_id,
                        load: PageLoad { url, status },
                    });
                }
            }
            BackendEvent::RequestStarted {
                page,
                request,
                builds_page,
            } => {
                if let Some((tab_id, state)) = tabs.on_page(page) {
                    let requested = Requested {
                        at: Instant::now(),
                        reported: builds_page,
                    };
                    state.requests.insert(request.clone(), requested);
                    state.touch();
                    if builds_page {
                        self.emit(Event::NetworkRequestStarted { tab_id, request });
                    }
                }
            }
            BackendEvent::RequestEnded { page, request } => {
                if let Some((tab_id, state)) = tabs.on_page(page) {
                    let ended = state.requests.remove(&request);
                    state.touch();
                    if ended.is_some_and(|requested| requested.reported) {
                        self.emit(Event::NetworkRequestEnded { tab_id, request });
                    }
                }
            }
            BackendEvent::DialogOpened { page, key, dialog } => {
                let Some((tab_id, state)) = tabs.on_page(page) else {
                    self.send(Timeline::Dismiss(page, key));
                    return;
                };
                let held = !state.holds.is_empty()
                    && state.dialog.is_none()
                    && dialog.kind != DialogKind::Alert;
                if held {
                    self.emit(Event::DialogOpened {
                        tab_id,
                        dialog: dialog.clone(),
                        held,
                    });
                    state.dialog = Some((key, dialog));
                    state.touch();
                } else {
                    self.emit(Event::DialogOpened {
                        tab_id,
                        dialog: Dialog {
                            default_value: String::new(),
                            ..dialog
                        },
                        held,
                    });
                    self.send(Timeline::Dismiss(page, key));
                }
            }
            BackendEvent::DialogClosed { page, key } => {
                drop(tabs);
                self.dialog_closed(page, key);
            }
            BackendEvent::FileChooserOpened { page } => {
                if let Some((tab_id, _)) = tabs.on_page(page) {
                    self.emit(Event::FileChooserOpened { tab_id });
                }
            }
            BackendEvent::DownloadStarted {
                page,
                download,
                suggested,
                declared,
            } => {
                let started = Download {
                    suggested,
                    declared,
                    end: None,
                };
                match tabs.start_download(page, download.clone(), started) {
                    Some(tab_id) => self.emit(Event::DownloadStarted { tab_id }),
                    None => self.send(Timeline::Discard(download)),
                }
            }
            BackendEvent::DownloadEnded { download, end } => tabs.end_download(&download, end),
            BackendEvent::Frame { page, frame } => {
                if let Some((_, state)) = tabs.on_page(page) {
                    for stream in &state.streams {
                        self.emit(Event::StreamFrame {
                            stream: *stream,
                            frame: frame.clone(),
                        });
                    }
                }
            }
            BackendEvent::Stopped => {
                drop(tabs);
                self.stopped();
            }
        }
    }
}
