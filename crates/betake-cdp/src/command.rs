use serde::Serialize;
use serde::de::DeserializeOwned;

mod sealed {
    pub trait Sealed {}
}

pub trait Scope: sealed::Sealed {}

pub enum BrowserScope {}

pub enum PageScope {}

impl sealed::Sealed for BrowserScope {}
impl sealed::Sealed for PageScope {}
impl Scope for BrowserScope {}
impl Scope for PageScope {}

pub trait Command: Serialize {
    const METHOD: &'static str;
    type Scope: Scope;
    type Returns: DeserializeOwned;
}

macro_rules! command {
    ($command:ty => $method:literal, $scope:ty, $returns:ty) => {
        impl $crate::command::Command for $command {
            const METHOD: &'static str = $method;
            type Scope = $scope;
            type Returns = $returns;
        }
    };
}

pub(crate) use command;
