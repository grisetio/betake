use std::fmt;
use std::marker::PhantomData;

use betake_adapter_protocol::Call;
use betake_core::{Deadline, ErrorCode, TabId};
use betake_registry::{Capability, Engine, Installed, Operation, RunsOn, TabKind, TabUse};
use thiserror::Error;

use super::commands::{TabCommand, declares_or_core};
use super::kind::{Aim, AnyTab, Linked, OnEngine};
use crate::adapter_client::{EngineError, InFlight};

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Refusal {
    #[error(transparent)]
    WrongTabKind(#[from] Misaimed),
    #[error(transparent)]
    Unequipped(#[from] Unequipped),
}

impl Refusal {
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::WrongTabKind(_) => ErrorCode::WrongTabKind,
            Self::Unequipped(_) => ErrorCode::UnsupportedOperation,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Misaimed {
    pub tab: TabId,
    pub kind: TabKind,
    pub operation: Operation,
    pub declared: RunsOn,
}

fn command_words(operation: Operation) -> String {
    format!("betake {}", operation.command().path.join(" "))
}

fn opener(kind: TabKind) -> Option<Operation> {
    Operation::ALL
        .iter()
        .copied()
        .find(|operation| operation.runs_on().tab == TabUse::Opens(kind))
}

impl fmt::Display for Misaimed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kinds = match self.declared.tab {
            TabUse::Existing(kinds) if !kinds.is_empty() => kinds,
            TabUse::Existing(_) | TabUse::NoTab | TabUse::OwnTabs(_) | TabUse::Opens(_) => {
                return write!(
                    formatter,
                    "{} takes no tab; run it without {}",
                    command_words(self.operation),
                    self.tab,
                );
            }
        };
        let wanted: Vec<&str> = kinds.iter().map(|kind| kind.name()).collect();
        let wanted = wanted.join(" or ");
        write!(
            formatter,
            "{} is a {} tab, and {} runs only on {wanted} tabs; ",
            self.tab,
            self.kind.name(),
            command_words(self.operation),
        )?;
        match (
            self.declared.elsewhere,
            kinds.first().copied().and_then(opener),
        ) {
            (Some(elsewhere), _) => {
                write!(formatter, "run {} instead", command_words(elsewhere))
            }
            (None, Some(opens)) => write!(
                formatter,
                "give it a {wanted} tab, or open one with {}",
                command_words(opens)
            ),
            (None, None) => write!(formatter, "give it a {wanted} tab"),
        }
    }
}

impl std::error::Error for Misaimed {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unequipped {
    pub tab: TabId,
    pub engine: Engine,
    pub operation: Operation,
    pub lacking: Capability,
    pub able: Vec<Engine>,
}

impl fmt::Display for Unequipped {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} is a {} tab, and {} needs {}, which {} lacks; ",
            self.tab,
            self.engine.name(),
            command_words(self.operation),
            self.lacking.as_str(),
            self.engine.name(),
        )?;
        if self.able.is_empty() {
            return write!(
                formatter,
                "no installed {} engine has it",
                self.engine.kind().name()
            );
        }
        let able: Vec<&str> = self.able.iter().map(|engine| engine.name()).collect();
        write!(formatter, "give it a {} tab", able.join(" or "))
    }
}

impl std::error::Error for Unequipped {}

pub fn admission(
    operation: Operation,
    declared: RunsOn,
    tab: &AnyTab,
    installed: Installed,
) -> Result<(), Refusal> {
    let aimed = match declared.tab {
        TabUse::Existing(kinds) => kinds.contains(&tab.kind()),
        TabUse::NoTab | TabUse::OwnTabs(_) | TabUse::Opens(_) => false,
    };
    if !aimed {
        return Err(Misaimed {
            tab: tab.id(),
            kind: tab.kind(),
            operation,
            declared,
        }
        .into());
    }
    let engine = tab.engine();
    if let Some(lacking) = declared
        .needs
        .iter()
        .copied()
        .find(|capability| !engine.has(*capability))
    {
        return Err(Unequipped {
            tab: tab.id(),
            engine,
            operation,
            lacking,
            able: declared
                .engines(installed)
                .filter(|able| able.kind() == engine.kind())
                .collect(),
        }
        .into());
    }
    Ok(())
}

pub struct Admitted<C: TabCommand> {
    tab: <C::Aim as Aim>::Tab,
    command: PhantomData<fn() -> C>,
}

impl<C: TabCommand> Admitted<C> {
    pub const fn tab(&self) -> &<C::Aim as Aim>::Tab {
        &self.tab
    }

    pub fn send<A: Call>(&self, call: A, deadline: &Deadline) -> Result<InFlight<A>, EngineError> {
        const {
            assert!(
                declares_or_core(C::OPERATION.runs_on().needs, A::OPERATION.capabilities()),
                "an adapter call needs a capability its command does not declare"
            );
        };
        self.tab.link().send(call, deadline)
    }
}

pub fn admit<C: TabCommand>(tab: &AnyTab, installed: Installed) -> Result<Admitted<C>, Refusal> {
    let declared = C::OPERATION.runs_on();
    admission(C::OPERATION, declared, tab, installed)?;
    let aimed = C::Aim::aim(tab).ok_or_else(|| Misaimed {
        tab: tab.id(),
        kind: tab.kind(),
        operation: C::OPERATION,
        declared,
    })?;
    Ok(Admitted {
        tab: aimed,
        command: PhantomData,
    })
}
