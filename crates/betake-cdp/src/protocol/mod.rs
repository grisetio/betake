use serde::Deserialize;

pub mod accessibility;
pub mod browser;
pub mod dom;
pub mod input;
pub mod network;
pub mod page;
pub mod runtime;
pub mod storage;
pub mod target;
pub mod webauthn;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub struct Empty {}
