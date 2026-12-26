use betake_adapter_protocol::types::Cover;
use betake_adapter_protocol::{AttachmentsIn, ElementTarget, Object, Value, Wire};
use betake_protocol::decode_payload;

pub const OUTSIDE_VIEW_DETAIL: &str = "the click point is outside the viewport even with the ref scrolled into view; choose a point in the part of the ref that fits on screen";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Obstacle {
    #[error("{OUTSIDE_VIEW_DETAIL}")]
    Outside,
    #[error(
        "the ref ignores the pointer, as a disabled control does, so a click would reach what is behind it; wait for the page to enable it, or act on another ref"
    )]
    Through,
    #[error(
        "the click point misses the part of the ref that shows, as beside wrapped text or past the edge of a scroll area; run look on the ref, then click it with --at X,Y on a part that shows"
    )]
    Beside,
    #[error("the ref is covered by {}", .0.role)]
    Cover(Box<Cover>),
    #[error("the ref is covered; run look to see what is in the way")]
    Undescribed,
}

impl Obstacle {
    pub fn decode(text: &str, token: impl Fn(&str, &str) -> Option<ElementTarget>) -> Self {
        let decoded =
            decode_payload(text.as_bytes())
                .ok()
                .and_then(|reply| match reply.get("by")? {
                    Value::String(by) => match by.to_utf8()?.as_str() {
                        "outside" => Some(Self::Outside),
                        "through" => Some(Self::Through),
                        "beside" => Some(Self::Beside),
                        "cover" => {
                            let cover = tokenized(reply.get("cover")?, &token)?;
                            Cover::from_wire(&cover, &mut AttachmentsIn::default())
                                .ok()
                                .map(|cover| Self::Cover(Box::new(cover)))
                        }
                        _ => None,
                    },
                    Value::Null
                    | Value::Bool(_)
                    | Value::Integer(_)
                    | Value::Float(_)
                    | Value::Array(_)
                    | Value::Object(_) => None,
                });
        decoded.unwrap_or(Self::Undescribed)
    }
}

fn tokenized(value: &Value, token: &impl Fn(&str, &str) -> Option<ElementTarget>) -> Option<Value> {
    Some(match value {
        Value::Object(object) => match marker(object) {
            Some((document, handle)) => Value::String(token(&document, &handle)?.as_str().into()),
            None => {
                let mut fields = Object::new();
                for (key, item) in object.iter() {
                    fields.insert(key.clone(), tokenized(item, token)?);
                }
                Value::Object(fields)
            }
        },
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| tokenized(item, token))
                .collect::<Option<_>>()?,
        ),
        Value::Null | Value::Bool(_) | Value::Integer(_) | Value::Float(_) | Value::String(_) => {
            value.clone()
        }
    })
}

fn marker(object: &Object) -> Option<(String, String)> {
    match (object.get("$document"), object.get("$element")) {
        (Some(Value::String(document)), Some(Value::String(handle))) => {
            Some((document.to_utf8()?, handle.to_utf8()?))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::ElementTarget;
    use betake_adapter_protocol::types::{Cover, CoverControl, CoverScroll, ScrollDirection};

    use super::Obstacle;

    fn token(document: &str, handle: &str) -> Option<ElementTarget> {
        ElementTarget::new(format!("7:{document}:{handle}"))
    }

    fn target(token: &str) -> ElementTarget {
        ElementTarget::new(token).expect("a target")
    }

    fn decoded(text: &str) -> Obstacle {
        Obstacle::decode(text, token)
    }

    #[test]
    fn a_described_cover_keeps_its_fields_and_scopes_its_elements() {
        let text = r#"{"by": "cover", "frame": 7, "cover": {
            "role": "menu", "name": "Products", "target": {"$element": "3", "$document": "doc"},
            "controls": [{"role": "button", "name": "Close", "target": {"$element": "4", "$document": "doc"}}],
            "opener": {"role": "button", "name": "Shop", "target": {"$element": "5", "$document": "doc"}},
            "escapable": true, "passing": false,
            "scroll": {"direction": "up", "pixels": 84, "nested": false}}}"#;
        assert_eq!(
            decoded(text),
            Obstacle::Cover(Box::new(Cover {
                role: "menu".to_owned(),
                name: Some("Products".to_owned()),
                target: target("7:doc:3"),
                controls: vec![CoverControl {
                    role: "button".to_owned(),
                    name: "Close".to_owned(),
                    target: target("7:doc:4"),
                }],
                opener: Some(CoverControl {
                    role: "button".to_owned(),
                    name: "Shop".to_owned(),
                    target: target("7:doc:5"),
                }),
                escapable: true,
                passing: false,
                scroll: Some(CoverScroll {
                    direction: ScrollDirection::Up,
                    pixels: 84,
                    nested: false,
                }),
            }))
        );
    }

    #[test]
    fn a_point_that_meets_no_cover_says_what_is_wrong_with_it() {
        for (by, obstacle, said) in [
            ("outside", Obstacle::Outside, "outside the viewport"),
            ("through", Obstacle::Through, "ignores the pointer"),
            (
                "beside",
                Obstacle::Beside,
                "misses the part of the ref that shows",
            ),
        ] {
            let found = decoded(&format!(r#"{{"by": "{by}"}}"#));
            assert_eq!(found, obstacle);
            assert!(found.to_string().contains(said), "{found}");
        }
    }

    #[test]
    fn a_reply_that_describes_nothing_never_names_a_cover() {
        for text in [
            "null",
            "{}",
            r#""nothing""#,
            r#"{"by": null}"#,
            r#"{"by": "nothing"}"#,
            r#"{"by": "cover"}"#,
            r#"{"by": "cover", "cover": {"role": "div"}}"#,
        ] {
            assert_eq!(
                decoded(text).to_string(),
                "the ref is covered; run look to see what is in the way",
                "{text}"
            );
        }
    }
}
