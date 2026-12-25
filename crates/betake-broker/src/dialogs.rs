use std::collections::HashMap;
use std::future::Future;
use std::rc::Rc;

use betake_adapter_protocol::{HoldId, ops, types};
use betake_core::actions::DialogAnswer;
use betake_core::{SessionId, TabId};
use betake_protocol::{JsonString, Object, Value};

use crate::action_changes::{Baseline, MAX_TEXT_CHARS, clip_text, without};
use crate::adapter_client::{EngineError, EngineLink};
use crate::broker::Broker;
use crate::convert::engine_tab;
use crate::credentials::{BLIND_DIALOG_TEXT, Secrets};
use crate::engine::EngineFailure;
use crate::failure::RequestFailure;
use crate::input::InputRefusal;
use crate::json::text;
use crate::look::TabKey;
use crate::modals::Spot;
use crate::workspace::TabLoad;

const DOWNLOAD_START_WAIT_MS: u64 = 5_000;
pub const PAGE_LEFT_KEYS: [&str; 3] = ["navigated", "dialog", "loading"];

pub fn has_any(report: &Object, keys: &[&str]) -> bool {
    keys.iter().any(|key| report.get(key).is_some())
}

#[derive(Debug, Default)]
pub struct DialogBaselines(HashMap<TabKey, Baseline>);

impl DialogBaselines {
    pub fn take(&mut self, key: TabKey) -> Option<Baseline> {
        self.0.remove(&key)
    }

    pub fn keep(&mut self, key: TabKey, baseline: Baseline) {
        self.0.insert(key, baseline);
    }

    pub fn forget(&mut self, matches: impl Fn(&TabKey) -> bool) {
        self.0.retain(|key, _| !matches(key));
    }
}

pub struct DialogHold {
    link: EngineLink,
    hold: Option<HoldId>,
}

impl Drop for DialogHold {
    fn drop(&mut self) {
        if let Some(hold) = self.hold.take()
            && let Ok(sent) = self.link.request(ops::ReleaseDialogs { hold }, None)
        {
            sent.detach();
        }
    }
}

pub fn with_loading(report: Object, url: String) -> Object {
    if has_any(&report, &PAGE_LEFT_KEYS) {
        return report;
    }
    let mut shown = without(&report, &["no_effect"]);
    shown.insert("changed", Value::Bool(true));
    let mut loading = Object::new();
    loading.insert("url", text(url));
    shown.insert("loading", Value::Object(loading));
    shown
}

fn dialog_row(secrets: &Secrets, tab: TabId, dialog: &types::Dialog) -> Object {
    let mut row = Object::new();
    row.insert("kind", text(dialog.kind.as_str()));
    let message = if secrets.is_blind(tab) {
        BLIND_DIALOG_TEXT.to_owned()
    } else {
        clip_text(secrets, &dialog.message, MAX_TEXT_CHARS)
    };
    row.insert("message", text(message));
    row
}

impl Broker {
    pub fn hold_dialogs(&self, link: &EngineLink, tab: TabId) -> Result<DialogHold, EngineFailure> {
        let hold = match link.request(
            ops::HoldDialogs {
                tab_id: engine_tab(tab),
            },
            None,
        ) {
            Ok(sent) => {
                let hold = HoldId::from(sent.id());
                sent.detach();
                Some(hold)
            }
            Err(EngineError::Lost) => None,
            Err(failure) => return Err(failure.into()),
        };
        Ok(DialogHold {
            link: link.clone(),
            hold,
        })
    }

    async fn await_download(
        &self,
        spot: Spot<'_>,
        began: betake_core::Monotonic,
    ) -> Option<types::DownloadWait> {
        let since = self.clock.monotonic().saturating_since(began).as_micros();
        let since_ms = since.div_ceil(1_000);
        let timeout_ms = DOWNLOAD_START_WAIT_MS.min(self.engine_timeout_ms(spot.session) / 3);
        self.spot_call(
            spot,
            ops::AwaitDownload {
                tab_id: engine_tab(spot.tab),
                since_ms: i64::try_from(since_ms).unwrap_or(i64::MAX),
                timeout_ms: i64::try_from(timeout_ms).unwrap_or(i64::MAX),
            },
        )
        .await
        .ok()
    }

    pub async fn report_holding_dialogs(
        &self,
        spot: Spot<'_>,
        act: impl Future<Output = Result<(), RequestFailure>>,
        measured: impl FnOnce() -> Baseline,
    ) -> Result<Object, RequestFailure> {
        let key = (spot.session, spot.tab);
        let began = self.clock.monotonic();
        let hold = self.hold_dialogs(spot.link, spot.tab)?;
        act.await?;
        let waited = self.await_download(spot, began).await;
        let baseline = measured();
        let mut report = self.finish_changes(spot, &baseline).await;
        drop(hold);
        if let Some(loading) = waited.and_then(|waited| waited.loading) {
            report = with_loading(report, loading);
        }
        let report = self
            .with_downloads(spot.session, spot.tab, spot.link, report, true)
            .await?;
        if report.get("dialog").is_some() {
            self.dialog_baselines.borrow_mut().keep(key, baseline);
        }
        if report.get("scrolled").is_some() || report.get("scrolled_within").is_some() {
            self.page_look_scrolled(key);
        }
        Ok(report)
    }

    pub fn open_dialog_tab(&self, session: SessionId) -> Option<TabId> {
        self.lifecycle.borrow().engine()?.with_mirrors(|mirrors| {
            self.tabs
                .borrow()
                .workspace_tab_ids(session)
                .iter()
                .copied()
                .find(|&tab| mirrors.open_dialog(&engine_tab(tab)).is_some())
        })
    }

    pub async fn dismiss_open_dialogs(&self, session: SessionId, link: &EngineLink) -> Vec<Object> {
        let tabs = self.tabs.borrow().workspace_tab_ids(session).to_vec();
        let mut dismissed = Vec::new();
        for tab in tabs {
            self.dialog_baselines.borrow_mut().take((session, tab));
            let engine = engine_tab(tab);
            let Some(dialog) = link.with_mirrors(|mirrors| mirrors.open_dialog(&engine).cloned())
            else {
                continue;
            };
            let spot = Spot { session, tab, link };
            let answered = self
                .spot_call(
                    spot,
                    ops::AnswerDialog {
                        tab_id: engine,
                        accept: false,
                        text: None,
                    },
                )
                .await;
            if answered.is_ok() {
                dismissed.push(dialog_row(&self.secrets.borrow(), tab, &dialog));
            }
        }
        dismissed
    }

    pub async fn answer_dialog(
        self: &Rc<Self>,
        session: SessionId,
        tab: Option<&JsonString>,
        answer: &DialogAnswer,
        link: &EngineLink,
    ) -> Result<Object, RequestFailure> {
        let deadline = self.current_deadline(session);
        let shown = self
            .resolve(session, tab, TabLoad::Restored, link, deadline.as_ref())
            .await?;
        let spot = Spot {
            session,
            tab: shown.id,
            link,
        };
        let key = (session, shown.id);
        let engine = engine_tab(shown.id);
        let open = link.with_mirrors(|mirrors| mirrors.open_dialog(&engine).cloned());
        let Some(dialog) = open else {
            self.dialog_baselines.borrow_mut().take(key);
            return Err(InputRefusal::NoDialog.into());
        };
        let (accept, reply) = match answer {
            DialogAnswer::Accept { text } => (true, text.clone()),
            DialogAnswer::Dismiss => (false, None),
        };
        if reply.is_some() && dialog.kind != types::DialogKind::Prompt {
            return Err(InputRefusal::PromptOnly.into());
        }
        let baseline = match self.dialog_baselines.borrow_mut().take(key) {
            Some(baseline) => baseline,
            None => self.resume_changes(session, shown.id),
        };
        let act = self.run_action(spot, None, |_| async {
            if let Some(acting) = self.acting(session) {
                acting.mark_started();
            }
            self.spot_call(
                spot,
                ops::AnswerDialog {
                    tab_id: engine_tab(shown.id),
                    accept,
                    text: reply.clone(),
                },
            )
            .await?;
            Ok(())
        });
        self.report_holding_dialogs(spot, act, || baseline).await
    }
}
