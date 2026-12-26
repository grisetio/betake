use betake_page::Obstacle;

use super::json::Json;
use crate::page::Target;

pub fn decode(reply: &Json) -> Obstacle {
    let frame = reply
        .as_object()
        .and_then(|fields| fields.get("frame")?.as_i64());
    frame.map_or(Obstacle::Undescribed, |frame| {
        Obstacle::decode(&reply.to_text(), |document, handle| {
            Target::new(frame, document, handle).token()
        })
    })
}
