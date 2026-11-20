use std::collections::BTreeMap;

use super::standin::{Command, Dialog, DialogHandle, DialogKind, Event, HoldId, TabId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub event: Event,
    pub dismissal: Option<Command>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub command: Command,
    pub event: Event,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AnswerRefusal {
    #[error("no dialog is open")]
    NoDialog,
    #[error("only a prompt dialog takes text")]
    TextForNoPrompt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogWatch {
    Unwatched,
    Waiting,
    Open,
}

#[derive(Debug)]
struct HeldDialog {
    handle: DialogHandle,
    dialog: Dialog,
}

#[derive(Debug, Default)]
pub struct HeldDialogs {
    holds: BTreeMap<HoldId, TabId>,
    open: BTreeMap<TabId, HeldDialog>,
}

impl HeldDialogs {
    pub fn begin_hold(&mut self, hold: HoldId, tab: TabId) {
        self.holds.insert(hold, tab);
    }

    pub fn end_hold(&mut self, hold: HoldId) {
        self.holds.remove(&hold);
    }

    pub fn holding(&self, tab: &TabId) -> bool {
        self.holds.values().any(|held| held == tab)
    }

    pub fn opened(&mut self, tab: &TabId, handle: DialogHandle, dialog: Dialog) -> Opened {
        let answered_at_once = match dialog.kind {
            DialogKind::Alert => true,
            DialogKind::Confirm | DialogKind::Prompt => false,
        };
        if answered_at_once || !self.holding(tab) || self.open.contains_key(tab) {
            return Opened {
                event: Event::DialogOpened {
                    tab_id: tab.clone(),
                    dialog: Dialog {
                        default_value: String::new(),
                        ..dialog
                    },
                    held: false,
                },
                dismissal: Some(Command::DialogAnswer {
                    dialog: handle,
                    accept: false,
                    text: None,
                }),
            };
        }
        let event = Event::DialogOpened {
            tab_id: tab.clone(),
            dialog: dialog.clone(),
            held: true,
        };
        self.open.insert(tab.clone(), HeldDialog { handle, dialog });
        Opened {
            event,
            dismissal: None,
        }
    }

    pub fn closed(&mut self, tab: &TabId, handle: &DialogHandle) -> Option<Event> {
        if self.open.get(tab)?.handle != *handle {
            return None;
        }
        self.open.remove(tab);
        Some(Event::DialogClosed {
            tab_id: tab.clone(),
        })
    }

    pub fn answer(
        &mut self,
        tab: &TabId,
        accept: bool,
        text: Option<String>,
    ) -> Result<Answer, AnswerRefusal> {
        let prompt = match self
            .open
            .get(tab)
            .ok_or(AnswerRefusal::NoDialog)?
            .dialog
            .kind
        {
            DialogKind::Prompt => true,
            DialogKind::Alert | DialogKind::Confirm => false,
        };
        if text.is_some() && !prompt {
            return Err(AnswerRefusal::TextForNoPrompt);
        }
        let held = self.open.remove(tab).ok_or(AnswerRefusal::NoDialog)?;
        Ok(Answer {
            command: Command::DialogAnswer {
                dialog: held.handle,
                accept,
                text: (accept && prompt).then(|| text.unwrap_or(held.dialog.default_value)),
            },
            event: Event::DialogClosed {
                tab_id: tab.clone(),
            },
        })
    }

    pub fn open(&self, tab: &TabId) -> Option<&Dialog> {
        self.open.get(tab).map(|held| &held.dialog)
    }

    pub fn watch(&self, tab: &TabId) -> DialogWatch {
        if !self.holding(tab) {
            DialogWatch::Unwatched
        } else if self.open.contains_key(tab) {
            DialogWatch::Open
        } else {
            DialogWatch::Waiting
        }
    }

    pub fn forget(&mut self, tab: &TabId) {
        self.open.remove(tab);
    }

    pub fn reset(&mut self) {
        self.open.clear();
    }
}
