mod adapter;
mod admission;
mod commands;
mod handlers;
mod kind;
mod table;

pub use adapter::{Adapter, AttachError, Opened};
pub use admission::{Admitted, Misaimed, Refusal, Unequipped, admission};
pub use commands::{
    Aimed, LabOpen, OpensTab, PageGetTitle, PageGetUrl, TabCommand, TabHandoff, TabNew, aimed,
};
pub use handlers::{get_title, get_url};
pub use kind::{Aim, AnyTab, EitherKind, Kind, Lab, OnEngine, SignedIn, Tab};
pub use table::{Gated, Minted, TabTable};
