use serde::{Deserialize, Serialize};

use crate::command::{PageScope, command};
use crate::protocol::input::Point;
use crate::protocol::page::FrameId;
use crate::protocol::runtime::{ExecutionContextId, ObjectGroup, RemoteObject};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BackendNodeId(i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetBoxModel {
    pub backend_node_id: BackendNodeId,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(transparent)]
pub struct Quad([f64; 8]);

impl Quad {
    pub fn center(&self) -> Point {
        let [x1, y1, x2, y2, x3, y3, x4, y4] = self.0;
        Point {
            x: (x1 + x2 + x3 + x4) / 4.0,
            y: (y1 + y2 + y3 + y4) / 4.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct BoxModel {
    pub content: Quad,
    pub border: Quad,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct BoxModelResult {
    pub model: BoxModel,
}

command!(GetBoxModel => "DOM.getBoxModel", PageScope, BoxModelResult);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetFrameOwner {
    pub frame_id: FrameId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameOwner {
    pub backend_node_id: BackendNodeId,
}

command!(GetFrameOwner => "DOM.getFrameOwner", PageScope, FrameOwner);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveNode {
    pub backend_node_id: BackendNodeId,
    pub execution_context_id: ExecutionContextId,
    pub object_group: ObjectGroup,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ResolvedNode {
    pub object: RemoteObject,
}

command!(ResolveNode => "DOM.resolveNode", PageScope, ResolvedNode);

#[cfg(test)]
mod tests {
    use super::{BackendNodeId, ResolveNode};
    use crate::protocol::runtime::{CallArgument, ObjectGroup, RemoteObjectId};

    #[test]
    fn a_frame_owner_is_resolved_into_a_named_world_and_passed_by_object() {
        let node: BackendNodeId = serde_json::from_value(serde_json::json!(41)).unwrap();
        let context = serde_json::from_value(serde_json::json!(7)).unwrap();
        let request = ResolveNode {
            backend_node_id: node,
            execution_context_id: context,
            object_group: ObjectGroup::new("owners-1"),
        };
        assert_eq!(
            serde_json::json!({"backendNodeId": 41, "executionContextId": 7, "objectGroup": "owners-1"}),
            serde_json::to_value(request).unwrap()
        );
        let object: RemoteObjectId = serde_json::from_value(serde_json::json!("O1")).unwrap();
        assert_eq!(
            serde_json::json!({"objectId": "O1"}),
            serde_json::to_value(CallArgument::object(object)).unwrap()
        );
    }
}
