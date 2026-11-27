use std::marker::PhantomData;
use std::rc::Rc;

use betake_adapter_protocol::{Call, ops};
use betake_core::{Capability as Declared, CapabilitySet, Deadline};
use betake_registry::{Engine, TabKind};
use thiserror::Error;

use super::commands::{OpensTab, declares, opens};
use super::kind::{Kind, Tab};
use super::table::Reservation;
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
    reservation: Reservation,
    tab: Tab<K>,
    url: String,
    title: String,
}

impl<K: Kind> Opened<K> {
    pub(super) fn into_parts(self) -> (Reservation, Tab<K>, String, String) {
        (self.reservation, self.tab, self.url, self.title)
    }
}

fn registered(engine: Engine) -> CapabilitySet {
    engine
        .capabilities()
        .iter()
        .filter_map(|capability| Declared::parse(capability.as_str()))
        .collect()
}

fn named(capabilities: CapabilitySet) -> String {
    if capabilities.is_empty() {
        return "no capabilities".to_owned();
    }
    capabilities
        .iter()
        .map(Declared::as_str)
        .collect::<Vec<_>>()
        .join(", ")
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
                declared: named(declared),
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
        reservation: Reservation,
        url: Option<String>,
        deadline: &Deadline,
    ) -> Result<Opened<K>, EngineError> {
        const {
            assert!(
                opens(C::OPERATION.runs_on().tab, K::KIND),
                "a command opens a tab of another kind than its adapter serves"
            );
            assert!(
                declares(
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
            tab: Tab::new(reservation.id(), created.tab_id, Rc::clone(self)),
            reservation,
            url: created.url,
            title: created.title,
        })
    }
}

#[cfg(test)]
mod tests {
    use betake_core::CapabilitySet;
    use betake_registry::Engine;

    use super::{named, registered};

    #[test]
    fn every_capability_the_registry_gives_an_engine_is_one_an_adapter_can_declare() {
        for engine in Engine::ALL {
            assert_eq!(
                Ok(engine.capabilities().len()),
                usize::try_from(registered(*engine).len()),
                "{}",
                engine.name()
            );
        }
    }

    #[test]
    fn an_empty_declaration_reads_as_no_capabilities() {
        assert_eq!("no capabilities", named(CapabilitySet::EMPTY));
    }
}
