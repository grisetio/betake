use std::sync::Arc;
use std::time::Duration;

use betake_adapter_protocol::types::{DialogKind, LoadState, StreamEndReason, Tab, WindowRoom};
use betake_adapter_protocol::{Event, StreamId, TabId, ops};
use serde_json::{Value, json};
use tokio::sync::OwnedMutexGuard;
use tokio::time::{Instant, sleep, timeout};

use crate::backend::{Backend, PageKey};
use crate::files::millis;
use crate::page::{Ran, Runner};
use crate::refusal::Refusal;
use crate::scripts;
use crate::server::Shared;
use crate::target::TOP_FRAME;
use crate::values::{REPLACEMENT_POLL, WAIT_POLL};

pub(crate) fn deadline_in(milliseconds: i64) -> Option<Instant> {
    Instant::now().checked_add(Duration::from_millis(
        u64::try_from(milliseconds).unwrap_or(0),
    ))
}

async fn launch<B: Backend>(core: &Shared<B>) -> Result<(), Refusal> {
    let configuration = core
        .backend
        .start(core.sink())
        .await
        .map_err(Refusal::Launch)?;
    core.mirror.launched(Some(configuration));
    Ok(())
}

async fn halt<B: Backend>(core: &Shared<B>) {
    core.backend.stop().await;
    core.mirror.stopped();
}

async fn halt_holding<B: Backend>(
    core: &Arc<Shared<B>>,
    guard: OwnedMutexGuard<()>,
) -> Option<OwnedMutexGuard<()>> {
    let halting = Arc::clone(core);
    core.run_to_end(async move {
        halt(&halting).await;
        guard
    })
    .await
}

struct Launching<B: Backend> {
    core: Arc<Shared<B>>,
    guard: Option<OwnedMutexGuard<()>>,
}

impl<B: Backend> Drop for Launching<B> {
    fn drop(&mut self) {
        let Some(guard) = self.guard.take() else {
            return;
        };
        let core = Arc::clone(&self.core);
        self.core.clean_up(async move {
            let _guard = guard;
            halt(&core).await;
        });
    }
}

async fn launch_holding<B: Backend>(
    core: &Arc<Shared<B>>,
    guard: OwnedMutexGuard<()>,
) -> Result<(), Refusal> {
    let mut launching = Launching {
        core: Arc::clone(core),
        guard: Some(guard),
    };
    let launched = launch(core).await;
    launching.guard = None;
    launched
}

pub(crate) async fn start<B: Backend>(core: Arc<Shared<B>>, _: ops::Start) -> Result<(), Refusal> {
    let guard = Arc::clone(&core.lifecycle).lock_owned().await;
    launch_holding(&core, guard).await
}

pub(crate) async fn stop<B: Backend>(core: Arc<Shared<B>>, _: ops::Stop) -> Result<(), Refusal> {
    let guard = Arc::clone(&core.lifecycle).lock_owned().await;
    halt_holding(&core, guard).await;
    Ok(())
}

pub(crate) async fn recover<B: Backend>(
    core: Arc<Shared<B>>,
    _: ops::Recover,
) -> Result<(), Refusal> {
    let guard = Arc::clone(&core.lifecycle).lock_owned().await;
    let Some(guard) = halt_holding(&core, guard).await else {
        return Err(Refusal::Stopped);
    };
    launch_holding(&core, guard).await
}

pub(crate) async fn check_health<B: Backend>(
    core: Arc<Shared<B>>,
    _: ops::CheckHealth,
) -> Result<(), Refusal> {
    Ok(core.backend.round_trip().await?)
}

pub(crate) async fn sync<B: Backend>(core: Arc<Shared<B>>, _: ops::Sync) -> Result<(), Refusal> {
    Ok(core.backend.round_trip().await?)
}

struct Abandoned<B: Backend> {
    core: Arc<Shared<B>>,
    tab: Option<(TabId, PageKey)>,
}

impl<B: Backend> Drop for Abandoned<B> {
    fn drop(&mut self) {
        let Some((tab, page)) = self.tab.take() else {
            return;
        };
        let closed = self.core.tabs().close(&tab);
        if let Some(state) = closed {
            self.core.mirror.discard(state.downloads);
        }
        let core = Arc::clone(&self.core);
        self.core
            .clean_up(async move { drop(core.backend.close_page(page).await) });
    }
}

pub(crate) async fn create_tab<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::CreateTab,
) -> Result<Tab, Refusal> {
    if call.jar.is_some() {
        return Err(Refusal::Unsupported("private jars"));
    }
    let page = core.mirror.pages.next();
    let tab = core
        .tabs()
        .open(call.tab_id, page, "about:blank".to_owned(), String::new())?;
    let mut abandoned = Abandoned {
        core: Arc::clone(&core),
        tab: Some((tab.clone(), page)),
    };
    core.backend.open_page(page).await?;
    if let Some(url) = &call.url {
        core.backend
            .navigate(page, url, LoadState::Domcontentloaded)
            .await?;
    }
    let described = core.tabs().describe(&tab)?;
    abandoned.tab = None;
    Ok(described)
}

pub(crate) async fn navigate<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Navigate,
) -> Result<Tab, Refusal> {
    let page = core.page(&call.tab_id)?;
    core.backend
        .navigate(page, &call.url, call.wait_until)
        .await?;
    core.tabs().describe(&call.tab_id)
}

pub(crate) async fn traverse_history<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::TraverseHistory,
) -> Result<Tab, Refusal> {
    let page = core.page(&call.tab_id)?;
    core.backend
        .traverse_history(page, call.direction, call.wait_until)
        .await?;
    core.tabs().describe(&call.tab_id)
}

pub(crate) async fn reload<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Reload,
) -> Result<Tab, Refusal> {
    let page = core.page(&call.tab_id)?;
    core.backend.reload(page, call.wait_until).await?;
    core.tabs().describe(&call.tab_id)
}

pub(crate) async fn get_url<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::GetUrl,
) -> Result<String, Refusal> {
    Ok(core.tabs().get(&call.tab_id)?.url.clone())
}

pub(crate) async fn get_title<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::GetTitle,
) -> Result<String, Refusal> {
    Ok(core.tabs().get(&call.tab_id)?.title.clone())
}

struct Closing<B: Backend> {
    core: Arc<Shared<B>>,
    page: Option<PageKey>,
}

impl<B: Backend> Drop for Closing<B> {
    fn drop(&mut self) {
        if let Some(page) = self.page.take()
            && close_ended(&self.core, page)
        {
            self.core.clean_up(resume(Arc::clone(&self.core), page));
        }
    }
}

fn close_ended<B: Backend>(core: &Shared<B>, page: PageKey) -> bool {
    let mut tabs = core.tabs();
    if let Some((_, state)) = tabs.on_page(page) {
        state.closing -= 1;
        return state.closing == 0 && state.paused;
    }
    if let Some(tab_id) = tabs.end_withheld_close(page) {
        core.mirror.emit(Event::PageClosed { tab_id });
    }
    false
}

async fn resume<B: Backend>(core: Arc<Shared<B>>, page: PageKey) {
    let _serial = core.streaming.lock().await;
    let resuming = core.tabs().on_page(page).is_some_and(|(_, state)| {
        let resuming = state.closing == 0 && state.paused;
        if resuming {
            state.paused = false;
        }
        resuming && !state.streams.is_empty()
    });
    if !resuming {
        return;
    }
    let started = core.backend.start_frames(page).await;
    let mut tabs = core.tabs();
    let Some((_, state)) = tabs.on_page(page) else {
        return;
    };
    if started.is_ok() {
        state.framing = true;
    } else {
        for stream in std::mem::take(&mut state.streams) {
            core.mirror.emit(Event::StreamEnded {
                stream,
                reason: StreamEndReason::Failed,
            });
        }
    }
}

pub(crate) async fn close_tab<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::CloseTab,
) -> Result<(), Refusal> {
    let (page, streaming) = {
        let mut tabs = core.tabs();
        let state = tabs.get_mut(&call.tab_id)?;
        state.closing += 1;
        (state.page, !state.streams.is_empty())
    };
    let mut closing = Closing {
        core: Arc::clone(&core),
        page: Some(page),
    };
    if streaming {
        let _serial = core.streaming.lock().await;
        if let Some((_, state)) = core.tabs().on_page(page) {
            state.paused = true;
            state.framing = false;
        }
        drop(core.backend.stop_frames(page).await);
    }
    let closed = core.backend.close_page(page).await;
    closing.page = None;
    if let Err(failure) = closed {
        if close_ended(&core, page) {
            core.run_to_end(resume(Arc::clone(&core), page)).await;
        }
        return Err(failure.into());
    }
    let mut tabs = core.tabs();
    tabs.forget_withheld_close(page);
    if let Some((_, state)) = tabs.close_page(page) {
        core.mirror.discard(state.downloads);
        for stream in state.streams {
            core.mirror.emit(Event::StreamEnded {
                stream,
                reason: StreamEndReason::TabClosed,
            });
        }
    }
    Ok(())
}

async fn held_dialog<B: Backend>(core: &Shared<B>, tab: &TabId) {
    let watched = core.tabs().get(tab).map(|state| state.watch());
    let Ok(mut changed) = watched else {
        return std::future::pending().await;
    };
    loop {
        if core
            .tabs()
            .get(tab)
            .is_ok_and(|state| state.dialog.is_some())
        {
            return;
        }
        if changed.changed().await.is_err() {
            return std::future::pending().await;
        }
    }
}

fn whole_ms(span: Duration) -> i64 {
    i64::try_from(span.as_millis()).unwrap_or(i64::MAX)
}

async fn frames_quiet_ms<B: Backend>(runner: &Runner<'_, B>, watch_ms: i64) -> Result<i64, Ran> {
    let mut quiet = i64::MAX;
    let mut pending = vec![TOP_FRAME];
    while let Some(frame) = pending.pop() {
        let found = match runner
            .run(frame, scripts::QUIET, json!(watch_ms), None)
            .await
        {
            Ok(found) => found,
            Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) if frame != TOP_FRAME => {
                continue;
            }
            Err(ran) => return Err(ran),
        };
        let (Some(unchanged), Some(shown)) = (
            found.get("quietMs").and_then(Value::as_i64),
            found.get("frames").and_then(Value::as_array),
        ) else {
            return Err(Ran::Malformed);
        };
        quiet = quiet.min(unchanged);
        pending.extend(
            shown
                .iter()
                .filter_map(|child| u32::try_from(child.as_i64()?).ok())
                .filter(|child| runner.parent(*child) == Some(frame)),
        );
    }
    Ok(quiet)
}

async fn quiet<B: Backend>(core: &Shared<B>, call: &ops::Settle) -> Result<(), Refusal> {
    let deadline = deadline_in(call.timeout_ms);
    let holding = || {
        Ok::<_, Refusal>(
            core.tabs()
                .get(&call.tab_id)?
                .requests_holding(Instant::now()),
        )
    };
    let mut quiet_from = Instant::now();
    let mut replaced = false;
    loop {
        let now = Instant::now();
        let remaining = deadline.map_or(Duration::MAX, |deadline| {
            deadline.saturating_duration_since(now)
        });
        let remaining_ms = whole_ms(remaining);
        if remaining_ms <= 0 {
            return Ok(());
        }
        if holding()? > 0 {
            sleep(WAIT_POLL.min(remaining)).await;
            quiet_from = Instant::now();
            continue;
        }
        let ran = match Runner::open(core, &call.tab_id).await {
            Ok(runner) if call.include_frames => frames_quiet_ms(&runner, remaining_ms)
                .await
                .map(|quiet| quiet.min(whole_ms(now.saturating_duration_since(quiet_from)))),
            Ok(runner) => runner
                .run(
                    TOP_FRAME,
                    scripts::SETTLE,
                    json!({
                        "quietMs": call.quiet_ms.min(remaining_ms),
                        "maxMs": remaining_ms,
                    }),
                    None,
                )
                .await
                .map(|_| call.quiet_ms),
            Err(Refusal::TabClosed) => Err(Ran::Gone),
            Err(refusal) => Err(Ran::Refused(refusal)),
        };
        match ran {
            Ok(quiet) if quiet < call.quiet_ms => {
                sleep(millis(call.quiet_ms.saturating_sub(quiet)).min(remaining)).await;
            }
            Ok(_) => {
                if holding()? == 0 {
                    return Ok(());
                }
            }
            Err(Ran::Gone) => {
                if replaced {
                    sleep(REPLACEMENT_POLL).await;
                }
                replaced = true;
            }
            Err(Ran::Refused(refusal)) => return Err(refusal),
            Err(Ran::Stale | Ran::Thrown | Ran::Malformed) => sleep(WAIT_POLL).await,
        }
    }
}

pub(crate) async fn settle<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Settle,
) -> Result<(), Refusal> {
    core.page(&call.tab_id)?;
    tokio::select! {
        biased;
        () = held_dialog(&core, &call.tab_id) => Ok(()),
        settled = timeout(millis(call.timeout_ms), quiet(&core, &call)) => settled.unwrap_or(Ok(())),
    }
}

pub(crate) async fn answer_dialog<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::AnswerDialog,
) -> Result<(), Refusal> {
    let (page, key, dialog) = {
        let mut tabs = core.tabs();
        let state = tabs.get_mut(&call.tab_id)?;
        let kind = state
            .dialog
            .as_ref()
            .ok_or(Refusal::NotFound("no dialog is open"))?
            .1
            .kind;
        if call.text.is_some() && kind != DialogKind::Prompt {
            return Err(Refusal::InvalidTarget("only a prompt dialog takes text"));
        }
        let (key, dialog) = state
            .dialog
            .take()
            .ok_or(Refusal::NotFound("no dialog is open"))?;
        state.touch();
        core.mirror.emit(Event::DialogClosed {
            tab_id: call.tab_id.clone(),
        });
        (state.page, key, dialog)
    };
    let text = (call.accept && dialog.kind == DialogKind::Prompt)
        .then(|| call.text.unwrap_or(dialog.default_value));
    core.backend
        .answer_dialog(page, key, call.accept, text)
        .await?;
    Ok(())
}

struct Unopened<B: Backend> {
    core: Arc<Shared<B>>,
    stream: Option<StreamId>,
}

impl<B: Backend> Drop for Unopened<B> {
    fn drop(&mut self) {
        if let Some(stream) = self.stream.take() {
            let core = Arc::clone(&self.core);
            self.core
                .clean_up(async move { core.release(stream).await });
        }
    }
}

pub(crate) async fn stream_frames_open<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::StreamFramesOpen,
    stream: StreamId,
) -> Result<(), Refusal> {
    let serial = core.streaming.lock().await;
    let page = {
        let mut tabs = core.tabs();
        let state = tabs.get_mut(&call.tab_id)?;
        if state.closing > 0 {
            return Err(Refusal::TabClosed);
        }
        let starts = !state.framing;
        state.streams.insert(stream);
        (state.page, starts)
    };
    let (page, starts) = page;
    let mut unopened = Unopened {
        core: Arc::clone(&core),
        stream: Some(stream),
    };
    if starts {
        core.backend.start_frames(page).await?;
    }
    unopened.stream = None;
    if let Some((_, state)) = core.tabs().on_page(page) {
        state.paused = false;
        state.framing = true;
    }
    drop(serial);
    Ok(())
}

pub(crate) async fn stream_close<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::StreamClose,
) -> Result<(), Refusal> {
    let releasing = Arc::clone(&core);
    core.run_to_end(async move { releasing.release(call.stream).await })
        .await;
    Ok(())
}

pub(crate) async fn window_room<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::WindowRoom,
) -> Result<Option<WindowRoom>, Refusal> {
    let page = core.page(&call.tab_id)?;
    Ok(core.backend.window_room(page).await?)
}

pub(crate) async fn size_window<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::SizeWindow,
) -> Result<(), Refusal> {
    if call
        .size
        .as_ref()
        .is_some_and(|size| size.width <= 0 || size.height <= 0)
    {
        return Err(Refusal::InvalidTarget("a window size must be positive"));
    }
    let page = core.page(&call.tab_id)?;
    Ok(core.backend.size_window(page, call.size).await?)
}
