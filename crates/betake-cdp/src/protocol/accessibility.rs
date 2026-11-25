use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::command::{PageScope, command};
use crate::protocol::dom::BackendNodeId;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AxNodeId(String);

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AxValue {
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxNode {
    pub node_id: AxNodeId,
    pub ignored: bool,
    pub role: Option<AxValue>,
    pub name: Option<AxValue>,
    pub value: Option<AxValue>,
    pub parent_id: Option<AxNodeId>,
    #[serde(default)]
    pub child_ids: Vec<AxNodeId>,
    #[serde(rename = "backendDOMNodeId")]
    pub backend_dom_node_id: Option<BackendNodeId>,
}

impl AxNode {
    pub fn role(&self) -> Option<&str> {
        text(self.role.as_ref())
    }

    pub fn name(&self) -> Option<&str> {
        text(self.name.as_ref())
    }

    pub fn value(&self) -> Option<&str> {
        text(self.value.as_ref())
    }
}

fn text(value: Option<&AxValue>) -> Option<&str> {
    value?.value.as_ref()?.as_str()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct GetFullAxTree {}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AxTree {
    pub nodes: Vec<AxNode>,
}

command!(GetFullAxTree => "Accessibility.getFullAXTree", PageScope, AxTree);
