use betake_adapter_protocol::ops;
use betake_core::{Deadline, SessionId, TabId};
use betake_protocol::Object;

use crate::adapter_client::EngineLink;
use crate::broker::Broker;
use crate::convert::engine_tab;
use crate::engine::{EngineFailure, call};
use crate::failure::RequestFailure;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dismissal {
    Dismiss,
    Keep,
}

#[derive(Debug, Clone, Default)]
pub struct ModalCheck {
    pub dismissed: Vec<Object>,
    pub open: Option<Object>,
}

impl ModalCheck {
    pub fn notice(&self) -> Object {
        let mut extra = Object::new();
        if !self.dismissed.is_empty() {
            extra.insert(
                "modal_dismissed",
                betake_protocol::Value::Array(
                    self.dismissed
                        .iter()
                        .cloned()
                        .map(betake_protocol::Value::Object)
                        .collect(),
                ),
            );
        }
        if let Some(open) = &self.open {
            extra.insert("modal", betake_protocol::Value::Object(open.clone()));
        }
        extra
    }
}

impl Broker {
    pub async fn check_modals(
        &self,
        session: SessionId,
        tab: TabId,
        dismissal: Dismissal,
        link: &EngineLink,
        deadline: Option<&Deadline>,
    ) -> Result<ModalCheck, RequestFailure> {
        let engine = engine_tab(tab);
        if link.with_mirrors(|mirrors| mirrors.open_dialog(&engine).is_some()) {
            return Ok(ModalCheck::default());
        }
        let _ = dismissal;
        let inspected = call(
            link,
            ops::Inertness {
                tab_id: engine,
                dialogs: Vec::new(),
            },
            deadline,
        )
        .await;
        self.modal_checked.borrow_mut().insert(session, tab);
        match inspected {
            Err(EngineFailure::DeadlineExpired) => Err(EngineFailure::DeadlineExpired.into()),
            Ok(_) | Err(_) => Ok(ModalCheck::default()),
        }
    }
}
