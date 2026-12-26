use std::time::Duration;

pub mod choosers;
pub mod dialogs;
pub mod downloads;
pub mod requests;
pub mod responses;
pub mod standin;

use choosers::FileChoosers;
use dialogs::{HeldDialogs, Opened};
use downloads::{Downloads, Started};
use responses::{BodyRead, ResponseLimits, ResponseTap};
use standin::{Command, Dialog, Event, PageEvent, PageLoad, TabId};

const MAX_SCHEME_CHARS: usize = 32;

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Emit(Event),
    Send(Command),
    Read(BodyRead),
}

#[derive(Debug, Default)]
pub struct Bookkeeping {
    pub dialogs: HeldDialogs,
    pub downloads: Downloads,
    pub responses: ResponseTap,
    pub choosers: FileChoosers,
}

impl Bookkeeping {
    pub fn new(limits: ResponseLimits) -> Self {
        Self {
            responses: ResponseTap::new(limits),
            ..Self::default()
        }
    }

    pub fn event(&mut self, tab: &TabId, event: PageEvent, now: Duration) -> Vec<Effect> {
        let emitted = |event: Option<Event>| event.map(Effect::Emit).into_iter().collect();
        match event {
            PageEvent::PageRequest { request } => {
                emitted(self.responses.page_requested(tab, request, now))
            }
            PageEvent::PageRequestEnded { request } => {
                emitted(self.responses.page_request_ended(tab, request))
            }
            PageEvent::DataRequest { request } => {
                emitted(self.responses.requested(tab, request, now))
            }
            PageEvent::DataRequestEnded { request } => {
                emitted(self.responses.ended(tab, request, now))
            }
            PageEvent::DataResponse { request, response } => {
                self.responses.responded(tab, request, response, now);
                Vec::new()
            }
            PageEvent::DataBody { request, body } => self
                .responses
                .arrived(tab, &request, body, now)
                .map(Effect::Read)
                .into_iter()
                .collect(),
            PageEvent::PageLoad { url, status } => emitted(Some(Event::PageLoaded {
                tab_id: tab.clone(),
                load: PageLoad {
                    url,
                    status: Some(status),
                },
            })),
            PageEvent::DialogOpened {
                dialog,
                kind,
                message,
                default,
            } => {
                let described = Dialog {
                    kind,
                    message,
                    default_value: default,
                };
                match self.dialogs.opened(tab, dialog, described) {
                    Opened::Held(event) => vec![Effect::Emit(event)],
                    Opened::Dismissed { dismissal, report } => {
                        vec![Effect::Send(dismissal), Effect::Emit(report)]
                    }
                }
            }
            PageEvent::DialogClosed { dialog } => emitted(self.dialogs.closed(tab, &dialog)),
            PageEvent::DownloadStarted {
                download,
                filename,
                declared,
            } => match self.downloads.started(tab, download, filename, declared) {
                Started::Announced(event) => vec![Effect::Emit(event)],
                Started::Discarded(command) => vec![Effect::Send(command)],
            },
            PageEvent::DownloadFinished { download, outcome } => {
                self.downloads.finished(&download, outcome);
                Vec::new()
            }
            PageEvent::FileChooserOpened => emitted(self.choosers.opened(tab)),
            PageEvent::ExternalAppRequested { scheme } => {
                emitted(is_url_scheme(&scheme).then(|| Event::ExternalAppRequested {
                    tab_id: tab.clone(),
                    scheme,
                }))
            }
            PageEvent::PrintRequested => emitted(Some(Event::PrintRequested {
                tab_id: tab.clone(),
            })),
        }
    }

    pub fn navigated(&mut self, tab: &TabId, now: Duration) {
        self.responses.navigated(tab, now);
    }

    pub fn forget(&mut self, tab: &TabId) {
        self.dialogs.forget(tab);
        self.responses.forget(tab);
        self.choosers.forget(tab);
    }

    pub fn reset(&mut self) {
        self.dialogs.reset();
        self.downloads.reset();
        self.responses.reset();
        self.choosers.reset();
    }
}

fn is_url_scheme(scheme: &str) -> bool {
    let mut characters = scheme.chars();
    scheme.len() <= MAX_SCHEME_CHARS
        && characters
            .next()
            .is_some_and(|first| first.is_ascii_lowercase())
        && characters.all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '+' | '.' | '-')
        })
}
