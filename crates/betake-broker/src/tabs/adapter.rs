use std::marker::PhantomData;
use std::rc::Rc;

use betake_adapter_protocol::{Call, ops};
use betake_core::{Capability as Declared, CapabilitySet, Deadline};
use betake_registry::{Engine, TabKind};
use thiserror::Error;

use super::commands::{OpensTab, covers};
use super::kind::{Kind, Tab};
use super::table::Minted;
use crate::adapter_client::{EngineError, EngineLink};

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AttachError {
    #[error("{} serves {} tabs, not {} tabs", .engine.name(), .engine.kind().name(), .wanted.name())]
    OtherKind { engine: Engine, wanted: TabKind },
    #[error("the {} adapter declared {declared}, not the capabilities the registry gives {}", .engine.name(), .engine.name())]
    Capabilities { engine: Engine, declared: String },
}

pub struct Adapter<K: Kind> {
    engine: Engine,
    link: EngineLink,
    kind: PhantomData<fn() -> K>,
}

pub struct Opened<K: Kind> {
    pub tab: Tab<K>,
    pub url: String,
    pub title: String,
}

fn registered(engine: Engine) -> CapabilitySet {
    engine
        .capabilities()
        .iter()
        .filter_map(|capability| Declared::parse(capability.as_str()))
        .collect()
}

impl<K: Kind> Adapter<K> {
    pub fn attach(engine: Engine, link: EngineLink) -> Result<Rc<Self>, AttachError> {
        if engine.kind() != K::KIND {
            return Err(AttachError::OtherKind {
                engine,
                wanted: K::KIND,
            });
        }
        let declared = link.capabilities();
        if declared != registered(engine) {
            return Err(AttachError::Capabilities {
                engine,
                declared: declared
                    .iter()
                    .map(Declared::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
            });
        }
        Ok(Rc::new(Self {
            engine,
            link,
            kind: PhantomData,
        }))
    }

    pub const fn engine(&self) -> Engine {
        self.engine
    }

    pub(super) const fn link(&self) -> &EngineLink {
        &self.link
    }

    pub async fn open<C: OpensTab<Kind = K>>(
        self: &Rc<Self>,
        minted: Minted,
        url: Option<String>,
        deadline: &Deadline,
    ) -> Result<Opened<K>, EngineError> {
        const {
            assert!(
                covers(
                    C::OPERATION.runs_on().needs,
                    <ops::CreateTab as Call>::OPERATION.capabilities()
                ),
                "opening a tab needs a capability its command does not declare"
            );
        };
        let created = self
            .link
            .send(
                ops::CreateTab {
                    url,
                    tab_id: None,
                    jar: None,
                },
                deadline,
            )?
            .await?;
        Ok(Opened {
            tab: Tab::new(minted.id(), created.tab_id, Rc::clone(self)),
            url: created.url,
            title: created.title,
        })
    }
}
