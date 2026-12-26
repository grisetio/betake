use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, ElementInspection, ElementMatch, Geometry, Inertness,
    JsonResponse as ProtocolJsonResponse, Media, MediaBody, PageData as ProtocolPageData,
    PageSignals, PageSnapshot, RenderedText, ShownDocument, ShownFile, SkippedData, View,
};
use betake_adapter_protocol::{Bytes, Json as PageJson, TabId, ops};
use betake_firefox::page::{Host as PageHost, Page, Target as PageTarget};
use betake_firefox::state::dialogs::DialogWatch;
use betake_firefox::state::responses::{CaptureWait, Patience};
use betake_firefox::state::standin::TabId as StateTabId;
use betake_firefox::wire::command::Command as FirefoxCommand;
use betake_firefox::wire::ids::TabHandle;
use betake_firefox::wire::json::Json as WireJson;

use crate::adapter::Adapter;
use crate::channel::ExtensionChannel;
use crate::downloads::bounded_count;
use crate::failure::Failure;
use crate::input::Input;
use crate::private::BrowserKind;
use crate::request::Request;
use crate::tabs::TabBinding;

pub(crate) struct AdapterPageHost {
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    browser: BrowserKind,
    channel: Rc<ExtensionChannel>,
    tab_id: TabId,
    handle: String,
    armed_media: Option<(TabHandle, String)>,
}

impl AdapterPageHost {
    pub(crate) fn new(
        adapter: Rc<Adapter>,
        request: Rc<Request>,
        browser: BrowserKind,
        channel: Rc<ExtensionChannel>,
        tab_id: TabId,
        handle: String,
    ) -> Self {
        Self {
            adapter,
            request,
            browser,
            channel,
            tab_id,
            handle,
            armed_media: None,
        }
    }

    fn tab_handle(&self) -> TabHandle {
        TabHandle::new(self.handle.clone())
    }

    fn ensure_bound(&self) -> Result<(), Failure> {
        if !self
            .adapter
            .is_active_channel_for(self.browser, &self.channel)
            || self
                .adapter
                .tabs
                .borrow()
                .binding(&self.tab_id)
                .ok()
                .is_none_or(|binding| {
                    binding.browser != self.browser || binding.handle != self.handle
                })
        {
            return Err(Failure::TabNotFound);
        }
        Ok(())
    }

    async fn call_bound(&self, command: &FirefoxCommand) -> Result<WireJson, Failure> {
        self.ensure_bound()?;
        let outcome = self
            .adapter
            .call_command_on_channel(&self.channel, &self.request, command)
            .await;
        if self.browser == BrowserKind::Private
            && let Err(ref failure) = outcome
            && failure.is_browser_crashed()
        {
            self.adapter.probe_private_soon();
        }
        outcome
    }
}

impl Drop for AdapterPageHost {
    fn drop(&mut self) {
        if let Some((tab, url)) = self.armed_media.take()
            && self
                .adapter
                .is_active_channel_for(self.browser, &self.channel)
            && self.channel.is_open()
            && self
                .adapter
                .tabs
                .borrow()
                .binding(&self.tab_id)
                .ok()
                .is_some_and(|binding| {
                    binding.browser == self.browser && binding.handle == self.handle
                })
            && let Ok(pending) = self
                .channel
                .request_command(&FirefoxCommand::MediaUnexpect { tab, url })
        {
            pending.abandon();
        }
    }
}

impl PageHost for AdapterPageHost {
    async fn call(&mut self, command: FirefoxCommand) -> Result<WireJson, AdapterError> {
        let expect = if let FirefoxCommand::MediaExpect { tab, url } = &command {
            Some((tab.clone(), url.clone()))
        } else {
            None
        };
        let clears = matches!(
            command,
            FirefoxCommand::MediaArrived { .. } | FirefoxCommand::MediaUnexpect { .. }
        );
        let outcome = self.call_bound(&command).await.map_err(AdapterError::from);
        if outcome.is_ok() {
            if let Some(armed) = expect {
                self.armed_media = Some(armed);
            } else if clears {
                self.armed_media = None;
            }
        }
        outcome
    }

    async fn reveal(&mut self, target: &PageTarget) -> Result<(), AdapterError> {
        self.ensure_bound().map_err(AdapterError::from)?;
        Input::bound(
            Rc::clone(&self.adapter),
            Rc::clone(&self.request),
            self.browser,
            Rc::clone(&self.channel),
            self.tab_id.clone(),
            self.tab_handle(),
        )
        .reveal(target)
        .await
        .map_err(AdapterError::from)
    }

    async fn pause(&mut self, ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.adapter.now().as_millis()).unwrap_or(u64::MAX)
    }

    fn engine_timeout_ms(&self) -> u64 {
        self.request.deadline().remaining_ms()
    }

    fn requests_holding(&self) -> usize {
        self.adapter
            .bookkeeping_for(self.browser)
            .borrow()
            .responses
            .holding(&StateTabId::new(self.tab_id.as_str()), self.adapter.now())
    }
}

macro_rules! page_operation {
    ($adapter:expr, $request:expr, $tab_id:expr, |$page:ident| $body:expr) => {{
        let TabBinding { browser, handle } = $adapter.tabs.borrow().binding(&$tab_id)?;
        let adapter = Rc::clone(&$adapter);
        $adapter
            .run_for_browser(browser, async move {
                let channel = adapter.channel_for(browser)?;
                let mut host = AdapterPageHost::new(
                    Rc::clone(&adapter),
                    Rc::clone(&$request),
                    browser,
                    channel,
                    $tab_id.clone(),
                    handle.clone(),
                );
                adapter
                    .bounded(&$request, async move {
                        let mut $page = Page::new(&mut host, TabHandle::new(handle));
                        $body.await.map_err(Failure::Page)
                    })
                    .await
            })
            .await
    }};
}

pub(crate) use page_operation;

pub async fn settle(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Settle,
) -> Result<(), Failure> {
    let TabBinding { browser, handle } = adapter.tabs.borrow().binding(&call.tab_id)?;
    let watch = adapter.dialog_watch(browser, &call.tab_id);
    if watch == DialogWatch::Open {
        return Ok(());
    }
    let tab_id = call.tab_id.clone();
    let run = async {
        let channel = adapter.channel_for(browser)?;
        let mut host = AdapterPageHost::new(
            Rc::clone(&adapter),
            Rc::clone(&request),
            browser,
            channel,
            call.tab_id,
            handle.clone(),
        );
        let settling = adapter.bounded(&request, async move {
            let limit = Duration::from_millis(u64::try_from(call.timeout_ms).unwrap_or_default());
            let mut page = Page::new(&mut host, TabHandle::new(handle));
            let settling = page.settle(call.include_frames, call.quiet_ms, call.timeout_ms);
            tokio::time::timeout(limit, settling)
                .await
                .unwrap_or(Ok(()))
                .map_err(Failure::Page)
        });
        match watch {
            DialogWatch::Unwatched | DialogWatch::Open => settling.await,
            DialogWatch::Waiting => {
                tokio::select! {
                    biased;
                    settled = settling => settled,
                    () = adapter.dialog_held(browser, &tab_id) => Ok(()),
                }
            }
        }
    };
    adapter.run_for_browser(browser, run).await
}

pub async fn capture(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Capture,
) -> Result<PageSnapshot, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.capture(call.target.as_ref())
    })
}

pub async fn find(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Find,
) -> Result<Vec<ElementMatch>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.find(call.kind, &call.query, call.name.as_deref(), call.limit)
    })
}

pub async fn resolve_url(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ResolveUrl,
) -> Result<Option<String>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.resolve_url(&call.target)
    })
}

pub async fn wait_for_element(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::WaitForElement,
) -> Result<(), Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.wait_for_element(&call.target, call.state, call.timeout_ms)
    })
}

pub async fn wait_for_url(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::WaitForUrl,
) -> Result<(), Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.wait_for_url(&call.url_glob, call.timeout_ms)
    })
}

pub async fn wait_for_text(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::WaitForText,
) -> Result<(), Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.wait_for_text(&call.text, call.timeout_ms)
    })
}

pub async fn read_rendered_text(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ReadRenderedText,
) -> Result<RenderedText, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.read_rendered_text(call.target.as_ref(), &call.controls, &call.media)
    })
}

pub async fn inspect_element(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::InspectElement,
) -> Result<ElementInspection, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.inspect_element(&call.target, call.kind, call.attribute_name.as_deref())
    })
}

pub async fn inertness(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Inertness,
) -> Result<Inertness, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.inertness(&call.dialogs)
    })
}

pub async fn consent_handler_busy(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ConsentHandlerBusy,
) -> Result<bool, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.consent_handler_busy()
    })
}

pub async fn behind_dialog(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::BehindDialog,
) -> Result<Vec<bool>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.behind_dialog(&call.dialog, &call.targets)
    })
}

pub async fn same_elements(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::SameElements,
) -> Result<Vec<Option<i64>>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.same_elements(&call.known, &call.found)
    })
}

pub async fn row_texts(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::RowTexts,
) -> Result<Vec<Option<String>>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.row_texts(&call.targets)
    })
}

pub async fn geometry(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Geometry,
) -> Result<Geometry, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.geometry(&call.targets, call.shown)
    })
}

pub async fn finish_animations(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::FinishAnimations,
) -> Result<bool, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.finish_animations(&call.around, call.margin_px, call.timeout_ms)
    })
}

pub async fn shown_document(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ShownDocument,
) -> Result<ShownDocument, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.shown_document()
    })
}

pub async fn shown_file(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ShownFile,
) -> Result<Option<ShownFile>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| page.shown_file())
}

pub async fn run_page_script(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::RunPageScript,
) -> Result<PageJson, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.run_page_script(&call.script, &call.argument)
    })
}

pub async fn capture_view(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::CaptureView,
) -> Result<View, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.capture_view(
            call.target.as_ref(),
            &call.marks,
            &call.media,
            call.region.as_ref(),
            &call.redact_targets,
        )
    })
}

pub async fn capture_pixels(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::CapturePixels,
) -> Result<Option<Bytes>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.capture_pixels(&call.r#box)
    })
}

pub async fn page_data(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::PageData,
) -> Result<ProtocolPageData, Failure> {
    let TabBinding { browser, handle } = adapter.tabs.borrow().binding(&call.tab_id)?;
    let state_id = StateTabId::new(call.tab_id.as_str());
    let patience = Patience {
        quiet: bounded_count(call.quiet_ms),
        hold: bounded_count(call.hold_ms),
        timeout: bounded_count(call.timeout_ms),
    };
    let run = async {
        let channel = adapter.channel_for(browser)?;
        let mut host = AdapterPageHost::new(
            Rc::clone(&adapter),
            Rc::clone(&request),
            browser,
            channel,
            call.tab_id.clone(),
            handle.clone(),
        );
        let reader = Rc::clone(&adapter);
        adapter
            .bounded(&request, async move {
                let capture = reader.bookkeeping_for(browser).borrow().responses.capture(
                    &state_id,
                    reader.now(),
                    patience,
                );
                loop {
                    let notified = reader.responses_changed.notified();
                    let wait = reader
                        .bookkeeping_for(browser)
                        .borrow()
                        .responses
                        .capture_wait(&capture, reader.now());
                    match wait {
                        CaptureWait::Ready => break,
                        CaptureWait::Pause(pause) => {
                            tokio::select! {
                                () = notified => {}
                                () = tokio::time::sleep(pause) => {}
                            }
                        }
                    }
                }
                host.ensure_bound()?;
                let (responses, loading, skipped) = {
                    let bookkeeping = reader.bookkeeping_for(browser).borrow();
                    let responses = bookkeeping
                        .responses
                        .kept(&state_id)
                        .map(|entry| ProtocolJsonResponse {
                            sequence: i64::try_from(entry.sequence).unwrap_or(i64::MAX),
                            url: entry.url.clone(),
                            size: i64::try_from(entry.size).unwrap_or(i64::MAX),
                            content: Bytes::from(entry.content.clone()),
                        })
                        .collect();
                    let loading =
                        i64::try_from(bookkeeping.responses.loading(&state_id)).unwrap_or(i64::MAX);
                    let skipped = bookkeeping.responses.skipped(&state_id);
                    (responses, loading, skipped)
                };
                let mut page = Page::new(&mut host, TabHandle::new(handle));
                let embedded = page.embedded_data().await.map_err(Failure::Page)?;
                let sockets = page.sockets().await.map_err(Failure::Page)?;
                Ok(ProtocolPageData {
                    responses,
                    embedded: embedded.scripts,
                    loading,
                    meta: embedded.meta,
                    skipped: SkippedData {
                        scripts: embedded.skipped,
                        sockets,
                        ..skipped
                    },
                })
            })
            .await
    };
    adapter.run_for_browser(browser, run).await
}

pub async fn find_media(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::FindMedia,
) -> Result<Media, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.find_media(&call.target)
    })
}

pub async fn received_media(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ReceivedMedia,
) -> Result<Option<MediaBody>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.received_media(&call.url)
    })
}

pub async fn request_media(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::RequestMedia,
) -> Result<MediaBody, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.request_media(&call.url)
    })
}

pub async fn read_page_signals(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ReadPageSignals,
) -> Result<PageSignals, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.read_page_signals(&call.load)
    })
}

pub async fn read_current_page_signals(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ReadCurrentPageSignals,
) -> Result<PageSignals, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.read_current_page_signals()
    })
}
