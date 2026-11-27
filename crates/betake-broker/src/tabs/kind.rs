use std::rc::Rc;

use betake_adapter_protocol::TabId as AdapterTabId;
use betake_core::TabId;
use betake_registry::{Engine, TabKind};

use super::adapter::Adapter;
use crate::adapter_client::EngineLink;

mod sealed {
    use crate::adapter_client::EngineLink;

    pub trait Sealed {}

    pub trait Linked {
        fn link(&self) -> &EngineLink;
    }
}

pub(super) use sealed::Linked;

pub trait Kind: sealed::Sealed + Sized + 'static {
    const KIND: TabKind;

    fn wrap(tab: Tab<Self>) -> AnyTab;
}

#[derive(Debug)]
pub enum SignedIn {}

#[derive(Debug)]
pub enum Lab {}

#[derive(Debug)]
pub enum EitherKind {}

impl sealed::Sealed for SignedIn {}
impl sealed::Sealed for Lab {}
impl sealed::Sealed for EitherKind {}

impl Kind for SignedIn {
    const KIND: TabKind = TabKind::SignedIn;

    fn wrap(tab: Tab<Self>) -> AnyTab {
        AnyTab::SignedIn(tab)
    }
}

impl Kind for Lab {
    const KIND: TabKind = TabKind::Lab;

    fn wrap(tab: Tab<Self>) -> AnyTab {
        AnyTab::Lab(tab)
    }
}

pub struct Tab<K: Kind> {
    id: TabId,
    in_adapter: AdapterTabId,
    adapter: Rc<Adapter<K>>,
}

impl<K: Kind> Clone for Tab<K> {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            in_adapter: self.in_adapter.clone(),
            adapter: Rc::clone(&self.adapter),
        }
    }
}

impl<K: Kind> Tab<K> {
    pub(super) const fn new(id: TabId, in_adapter: AdapterTabId, adapter: Rc<Adapter<K>>) -> Self {
        Self {
            id,
            in_adapter,
            adapter,
        }
    }

    fn belongs_to<O: Kind>(&self, adapter: &Rc<Adapter<O>>) -> bool {
        std::ptr::addr_eq(Rc::as_ptr(&self.adapter), Rc::as_ptr(adapter))
    }
}

pub trait OnEngine: Clone + Linked {
    fn id(&self) -> TabId;
    fn in_adapter(&self) -> &AdapterTabId;
    fn kind(&self) -> TabKind;
    fn engine(&self) -> Engine;
}

impl<K: Kind> OnEngine for Tab<K> {
    fn id(&self) -> TabId {
        self.id
    }

    fn in_adapter(&self) -> &AdapterTabId {
        &self.in_adapter
    }

    fn kind(&self) -> TabKind {
        K::KIND
    }

    fn engine(&self) -> Engine {
        self.adapter.engine()
    }
}

impl<K: Kind> Linked for Tab<K> {
    fn link(&self) -> &EngineLink {
        self.adapter.link()
    }
}

#[derive(Clone)]
pub enum AnyTab {
    SignedIn(Tab<SignedIn>),
    Lab(Tab<Lab>),
}

impl OnEngine for AnyTab {
    fn id(&self) -> TabId {
        match self {
            Self::SignedIn(tab) => tab.id(),
            Self::Lab(tab) => tab.id(),
        }
    }

    fn in_adapter(&self) -> &AdapterTabId {
        match self {
            Self::SignedIn(tab) => tab.in_adapter(),
            Self::Lab(tab) => tab.in_adapter(),
        }
    }

    fn kind(&self) -> TabKind {
        match self {
            Self::SignedIn(tab) => tab.kind(),
            Self::Lab(tab) => tab.kind(),
        }
    }

    fn engine(&self) -> Engine {
        match self {
            Self::SignedIn(tab) => tab.engine(),
            Self::Lab(tab) => tab.engine(),
        }
    }
}

impl AnyTab {
    pub(super) fn belongs_to<K: Kind>(&self, adapter: &Rc<Adapter<K>>) -> bool {
        match self {
            Self::SignedIn(tab) => tab.belongs_to(adapter),
            Self::Lab(tab) => tab.belongs_to(adapter),
        }
    }
}

impl Linked for AnyTab {
    fn link(&self) -> &EngineLink {
        match self {
            Self::SignedIn(tab) => tab.link(),
            Self::Lab(tab) => tab.link(),
        }
    }
}

pub trait Aim: sealed::Sealed {
    const KINDS: &'static [TabKind];
    type Tab: OnEngine;

    fn aim(tab: &AnyTab) -> Option<Self::Tab>;
}

impl Aim for SignedIn {
    const KINDS: &'static [TabKind] = &[TabKind::SignedIn];
    type Tab = Tab<Self>;

    fn aim(tab: &AnyTab) -> Option<Self::Tab> {
        match tab {
            AnyTab::SignedIn(tab) => Some(tab.clone()),
            AnyTab::Lab(_) => None,
        }
    }
}

impl Aim for Lab {
    const KINDS: &'static [TabKind] = &[TabKind::Lab];
    type Tab = Tab<Self>;

    fn aim(tab: &AnyTab) -> Option<Self::Tab> {
        match tab {
            AnyTab::Lab(tab) => Some(tab.clone()),
            AnyTab::SignedIn(_) => None,
        }
    }
}

impl Aim for EitherKind {
    const KINDS: &'static [TabKind] = &[TabKind::SignedIn, TabKind::Lab];
    type Tab = AnyTab;

    fn aim(tab: &AnyTab) -> Option<Self::Tab> {
        Some(tab.clone())
    }
}
