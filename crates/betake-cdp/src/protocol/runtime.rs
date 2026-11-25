use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::command::{PageScope, command};
use crate::event::events;
use crate::protocol::Empty;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Enable {}

command!(Enable => "Runtime.enable", PageScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConsoleType {
    Log,
    Debug,
    Info,
    Error,
    Warning,
    Assert,
    Trace,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoteObjectType {
    Object,
    Function,
    Undefined,
    String,
    Number,
    Boolean,
    Symbol,
    Bigint,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteObject {
    #[serde(rename = "type")]
    pub kind: RemoteObjectType,
    pub value: Option<Value>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleApiCalled {
    #[serde(rename = "type")]
    pub kind: ConsoleType,
    pub args: Vec<RemoteObject>,
    pub timestamp: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExceptionDetails {
    pub text: String,
    pub line_number: i64,
    pub column_number: i64,
    pub url: Option<String>,
    pub exception: Option<RemoteObject>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExceptionThrown {
    pub timestamp: f64,
    pub exception_details: ExceptionDetails,
}

events! {
    "Runtime.consoleAPICalled" => ConsoleApiCalled,
    "Runtime.exceptionThrown" => ExceptionThrown,
}
