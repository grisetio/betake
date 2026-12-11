use betake_core::refs::WorkspaceRefs;
use betake_core::{SessionId, TabId};

use crate::broker::Broker;

impl Broker {
    pub fn invalidate_refs(&self, tab: TabId) {
        for refs in self.refs.borrow_mut().values_mut() {
            refs.invalidate_tab(tab);
        }
        self.modal_checked
            .borrow_mut()
            .retain(|_, (checked, _)| *checked != tab);
        self.look_frames.borrow_mut().forget(|key| key.1 == tab);
        self.modal_guard.borrow_mut().forget_tab(tab);
        self.secrets.borrow_mut().forget_tab(tab);
    }

    pub fn invalidate_all_refs(&self) {
        for refs in self.refs.borrow_mut().values_mut() {
            refs.invalidate_all();
        }
        self.modal_checked.borrow_mut().clear();
        self.dialog_baselines.borrow_mut().forget(|_| true);
        self.claims.borrow_mut().forget_actions();
        self.secrets.borrow_mut().forget_all_tabs();
    }

    pub fn absorb_document_changes(&self) {
        for tab in self.engine.inbox.take_changed() {
            if let Some(tab) = TabId::parse(tab.as_str()) {
                self.invalidate_refs(tab);
            }
        }
    }

    pub fn with_refs<T>(
        &self,
        session: SessionId,
        work: impl FnOnce(&mut WorkspaceRefs) -> T,
    ) -> T {
        self.absorb_document_changes();
        work(self.refs.borrow_mut().entry(session).or_default())
    }

    pub fn forget_refs(&self, session: SessionId) {
        self.refs.borrow_mut().remove(&session);
        self.modal_checked.borrow_mut().remove(&session);
    }
}
