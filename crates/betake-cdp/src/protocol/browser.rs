use serde::{Deserialize, Serialize};

use crate::command::{BrowserScope, command};
use crate::protocol::Empty;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct GetVersion {}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub protocol_version: String,
    pub product: String,
    pub revision: String,
    pub user_agent: String,
    pub js_version: String,
}

command!(GetVersion => "Browser.getVersion", BrowserScope, Version);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Close {}

command!(Close => "Browser.close", BrowserScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Crash {}

command!(Crash => "Browser.crash", BrowserScope, Empty);
