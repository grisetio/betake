use std::rc::Rc;

use betake_adapter_protocol::{RequestId, TabId, ops};
use betake_firefox::state::dialogs::{AnswerRefusal, DialogWatch};
use betake_firefox::state::standin::{
    Command as StateCommand, HoldId as StateHoldId, TabId as StateTabId,
};
use betake_firefox::wire::command::Command as FirefoxCommand;
use betake_firefox::wire::ids::{DialogHandle, DownloadHandle};

use crate::adapter::Adapter;
use crate::failure::Failure;
use crate::private::BrowserKind;
use crate::request::Request;
use crate::tabs::from_state_event;

pub(crate) fn state_tab_id(tab_id: &TabId) -> StateTabId {
    StateTabId::new(tab_id.as_str())
}

fn state_hold(id: i64) -> Option<StateHoldId> {
    u64::try_from(id).ok().map(StateHoldId)
}

pub(crate) fn wire_command(command: StateCommand) -> FirefoxCommand {
    match command {
        StateCommand::DialogAnswer {
            dialog,
            accept,
            text,
        } => FirefoxCommand::DialogAnswer {
            dialog: DialogHandle::new(dialog.as_str()),
            accept,
            text,
        },
        StateCommand::DownloadDiscard { download } => FirefoxCommand::DownloadDiscard {
            download: DownloadHandle::new(download.as_str()),
        },
    }
}

fn refusal(refusal: AnswerRefusal) -> Failure {
    match refusal {
        AnswerRefusal::NoDialog => Failure::NoDialog,
        AnswerRefusal::TextForNoPrompt => Failure::InvalidTarget(refusal.to_string()),
    }
}

pub fn hold_dialogs(
    adapter: &Adapter,
    call: ops::HoldDialogs,
    id: RequestId,
) -> Result<(), Failure> {
    if let Some(hold) = state_hold(id.get()) {
        let tab = state_tab_id(&call.tab_id);
        match adapter.tabs.borrow().binding(&call.tab_id) {
            Ok(binding) => {
                adapter
                    .bookkeeping_for(binding.browser)
                    .borrow_mut()
                    .dialogs
                    .begin_hold(hold, tab);
            }
            Err(_) => {
                adapter
                    .bookkeeping
                    .borrow_mut()
                    .dialogs
                    .begin_hold(hold, tab.clone());
                adapter
                    .private_bookkeeping
                    .borrow_mut()
                    .dialogs
                    .begin_hold(hold, tab);
            }
        }
    }
    Ok(())
}

pub fn release_dialogs(
    adapter: &Adapter,
    call: ops::ReleaseDialogs,
    _id: RequestId,
) -> Result<(), Failure> {
    if let Some(hold) = state_hold(call.hold.0) {
        adapter.bookkeeping.borrow_mut().dialogs.end_hold(hold);
        adapter
            .private_bookkeeping
            .borrow_mut()
            .dialogs
            .end_hold(hold);
    }
    Ok(())
}

pub async fn answer_dialog(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::AnswerDialog,
) -> Result<(), Failure> {
    let browser = adapter.tabs.borrow().binding(&call.tab_id)?.browser;
    let answer = adapter
        .bookkeeping_for(browser)
        .borrow_mut()
        .dialogs
        .answer(&state_tab_id(&call.tab_id), call.accept, call.text)
        .map_err(refusal)?;
    adapter.emit(from_state_event(answer.event));
    let command = wire_command(answer.command);
    adapter
        .run_for_browser(browser, async {
            adapter
                .call_command_on(browser, &request, &command)
                .await
                .map(drop)
        })
        .await
}

impl Adapter {
    pub(crate) fn dialog_watch(&self, browser: BrowserKind, tab_id: &TabId) -> DialogWatch {
        self.bookkeeping_for(browser)
            .borrow()
            .dialogs
            .watch(&state_tab_id(tab_id))
    }

    pub(crate) async fn dialog_held(&self, browser: BrowserKind, tab_id: &TabId) {
        self.changed_until(|adapter| adapter.dialog_watch(browser, tab_id) == DialogWatch::Open)
            .await;
    }
}
