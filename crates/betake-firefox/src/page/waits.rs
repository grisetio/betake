use betake_adapter_protocol::ElementTarget;
use betake_adapter_protocol::types::{
    AdapterError, ElementWaitState, ErrorCode, RenderedPart, RenderedText,
};
use betake_observation::{normalize_rendered_text, render_page_text};
use betake_page::fnmatchcase;

use super::fault::{Fault, Step, detached, refused};
use super::frames::Frames;
use super::rendered::PAGE_TEXT_FAILURE_DETAIL;
use super::reply::{field, int, list, mapping};
use super::target::{TOP_FRAME, Tokens, scoped};
use super::{Host, Page};
use crate::scripts::{QUIET_SOURCE, SETTLE_SCRIPT, VISIBILITY_SCRIPT};
use crate::wire::json::{Json, Object};

pub const WAIT_POLL_MS: u64 = 100;
pub const REPLACEMENT_POLL_MS: u64 = 20;

fn observed(rendered: &RenderedText) -> betake_observation::RenderedText {
    betake_observation::RenderedText {
        parts: rendered
            .parts
            .iter()
            .filter_map(|part| match part {
                RenderedPart::Text(chunk) => Some(betake_observation::RenderedPart::Text(
                    betake_observation::TextChunk {
                        text: chunk.text.clone(),
                    },
                )),
                RenderedPart::Control(mark) => Some(betake_observation::RenderedPart::Control(
                    betake_observation::ControlMark {
                        target: betake_observation::ElementTarget::new(mark.target.as_str())?,
                        value: mark.value.clone(),
                        placeholder: mark.placeholder.clone(),
                        shown_text: mark.shown_text.clone(),
                    },
                )),
                RenderedPart::Frame(frame) => Some(betake_observation::RenderedPart::Frame(
                    betake_observation::ChildFrame {
                        document: frame.document.as_ref().map(observed),
                    },
                )),
            })
            .collect(),
    }
}

fn timed_out(description: &str) -> Fault {
    refused(
        ErrorCode::WaitTimeout,
        &format!("{description} wait timed out"),
    )
}

impl<H: Host> Page<'_, H> {
    pub async fn settle(
        &mut self,
        include_frames: bool,
        quiet_ms: i64,
        timeout_ms: i64,
    ) -> Result<(), AdapterError> {
        let start = self.host.now_ms();
        let deadline = start.saturating_add(u64::try_from(timeout_ms).unwrap_or_default());
        let quiet_ms = u64::try_from(quiet_ms).unwrap_or_default();
        let mut quiet_from = start;
        let mut replaced = false;
        loop {
            let now = self.host.now_ms();
            let remaining_ms = deadline.saturating_sub(now);
            if remaining_ms == 0 {
                return Ok(());
            }
            if self.host.requests_holding() > 0 {
                self.host.pause(WAIT_POLL_MS.min(remaining_ms)).await;
                quiet_from = self.host.now_ms();
                continue;
            }
            let settled = if include_frames {
                self.frames_quiet_ms(remaining_ms)
                    .await
                    .map(|quiet| quiet.min(now.saturating_sub(quiet_from)))
            } else {
                let arg: Json = Object::new()
                    .with("quietMs", quiet_ms.min(remaining_ms))
                    .with("maxMs", remaining_ms)
                    .into();
                self.run(TOP_FRAME, SETTLE_SCRIPT, arg, None)
                    .await
                    .map(|_| quiet_ms)
            };
            match settled {
                Ok(quiet) if quiet < quiet_ms => {
                    self.host.pause((quiet_ms - quiet).min(remaining_ms)).await;
                    continue;
                }
                Ok(_) => {}
                Err(Fault::Viewer) => return Ok(()),
                Err(fault) if fault.passes() => return Err(fault.into_error()),
                Err(Fault::Gone) => {
                    if replaced {
                        self.host.pause(REPLACEMENT_POLL_MS).await;
                    }
                    replaced = true;
                    continue;
                }
                Err(_) => {
                    self.host.pause(WAIT_POLL_MS).await;
                    continue;
                }
            }
            if self.host.requests_holding() == 0 {
                return Ok(());
            }
        }
    }

    async fn frames_quiet_ms(&mut self, watch_ms: u64) -> Step<u64> {
        let mut frames = Frames::from(TOP_FRAME);
        let mut quiet = u64::MAX;
        let mut pending = vec![(TOP_FRAME, 0)];
        while let Some((frame, entered)) = pending.pop() {
            let found = match self
                .run(frame, QUIET_SOURCE, Json::from(watch_ms), None)
                .await
            {
                Ok(found) => found,
                Err(fault) if frame != TOP_FRAME && fault.in_page() => continue,
                Err(fault) => return Err(fault),
            };
            let payload = mapping(&found).ok_or(Fault::Malformed)?;
            let (Some(found), Some(shown)) = (
                int(field(payload, "quietMs")),
                list(field(payload, "frames")),
            ) else {
                return Err(Fault::Malformed);
            };
            quiet = quiet.min(u64::try_from(found).unwrap_or_default());
            for child in shown.iter().filter_map(int) {
                if let Some(entered) = frames.enter(entered, child) {
                    pending.push((child, entered));
                }
            }
        }
        Ok(quiet)
    }

    pub async fn wait_for_element(
        &mut self,
        target: &ElementTarget,
        state: ElementWaitState,
        timeout_ms: i64,
    ) -> Result<(), AdapterError> {
        let element = scoped(target)
            .ok_or_else(detached)
            .map_err(Fault::into_error)?;
        let deadline = self.deadline(timeout_ms);
        loop {
            let shown = match self
                .run(
                    element.frame(),
                    VISIBILITY_SCRIPT,
                    Json::Null,
                    Some(&element),
                )
                .await
            {
                Ok(shown) => shown,
                Err(fault) => {
                    return Err(self
                        .element_failure(fault, Some(&element), "element state could not be read")
                        .await
                        .into_error());
                }
            };
            let reached = match (shown.as_bool(), state) {
                (Some(true), ElementWaitState::Visible)
                | (Some(false), ElementWaitState::Hidden) => true,
                (Some(_), _) => false,
                (None, _) => {
                    return Err(refused(
                        ErrorCode::ObservationFailed,
                        "the browser returned an invalid element state",
                    )
                    .into_error());
                }
            };
            if self
                .waited(reached, deadline, "element")
                .await
                .map_err(Fault::into_error)?
            {
                return Ok(());
            }
        }
    }

    pub async fn wait_for_url(
        &mut self,
        url_glob: &str,
        timeout_ms: i64,
    ) -> Result<(), AdapterError> {
        let deadline = self.deadline(timeout_ms);
        loop {
            let url = self.tab_url().await.map_err(Fault::into_error)?;
            let reached = fnmatchcase(&url, url_glob);
            if self
                .waited(reached, deadline, "URL")
                .await
                .map_err(Fault::into_error)?
            {
                return Ok(());
            }
        }
    }

    pub async fn wait_for_text(&mut self, text: &str, timeout_ms: i64) -> Result<(), AdapterError> {
        let deadline = self.deadline(timeout_ms);
        loop {
            let reached = self.text_present(text).await.map_err(Fault::into_error)?;
            if self
                .waited(reached, deadline, "text")
                .await
                .map_err(Fault::into_error)?
            {
                return Ok(());
            }
        }
    }

    async fn text_present(&mut self, text: &str) -> Step<bool> {
        let rendered = match self
            .rendered(TOP_FRAME, None, &[], &[], &mut Tokens::output())
            .await
        {
            Ok(rendered) => rendered,
            Err(Fault::Stale | Fault::Gone) => return Ok(false),
            Err(Fault::Viewer) => self.viewer_rendered(0).await?,
            Err(fault) => {
                return Err(self
                    .element_failure(fault, None, PAGE_TEXT_FAILURE_DETAIL)
                    .await);
            }
        };
        Ok(rendered.is_some_and(|rendered| {
            normalize_rendered_text(&render_page_text(&observed(&rendered), |_, _, _| None))
                .contains(text)
        }))
    }

    fn deadline(&self, timeout_ms: i64) -> u64 {
        self.host
            .now_ms()
            .saturating_add(u64::try_from(timeout_ms).unwrap_or_default())
    }

    async fn waited(&mut self, reached: bool, deadline: u64, description: &str) -> Step<bool> {
        if reached {
            return Ok(true);
        }
        if self.host.now_ms() >= deadline {
            return Err(timed_out(description));
        }
        self.host.pause(WAIT_POLL_MS).await;
        Ok(false)
    }
}
