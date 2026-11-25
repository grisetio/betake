use serde::{Deserialize, Serialize};

use crate::command::{PageScope, command};
use crate::protocol::input::Point;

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
