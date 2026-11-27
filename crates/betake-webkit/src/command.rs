use serde::Serialize;
use serde::de::DeserializeOwned;

mod sealed {
    pub trait Sealed {}
}

pub trait Scope: sealed::Sealed {}

pub enum BrowserScope {}

pub enum PageProxyScope {}

pub enum TargetScope {}

impl sealed::Sealed for BrowserScope {}
impl sealed::Sealed for PageProxyScope {}
impl sealed::Sealed for TargetScope {}
impl Scope for BrowserScope {}
impl Scope for PageProxyScope {}
impl Scope for TargetScope {}

pub trait Command: Serialize {
    const METHOD: &'static str;
    type Scope: Scope;
    type Returns: DeserializeOwned;
}
