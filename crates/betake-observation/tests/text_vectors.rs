#[cfg(test)]
mod support;

#[cfg(test)]
mod text {
    use betake_observation::{
        AriaRole, ChildFrame, ControlMark, ElementTarget, FIND_TEXT_CONTEXT_CHARS, Lines,
        RenderedPart, RenderedText, Role, TextChunk, bound_items, bound_text, casefold, is_space,
        normalize_rendered_text, render_page_text, rendered_controls, similarity, split_join,
        text_excerpt,
    };
    use serde_json::{Value, json};

    use crate::support::{count, flag, optional, target, text, texts, vectors};

    fn rendered(value: &Value) -> RenderedText {
        RenderedText {
            parts: value["parts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|part| match part["kind"].as_str().unwrap() {
                    "text" => RenderedPart::Text(TextChunk {
                        text: text(&part["text"]),
                    }),
                    "control" => RenderedPart::Control(ControlMark {
                        target: target(&part["target"]).unwrap(),
                        value: optional(&part["value"]),
                        placeholder: optional(&part["placeholder"]),
                        shown_text: optional(&part["shown_text"]),
                    }),
                    _ => RenderedPart::Frame(ChildFrame {
                        document: (!part["document"].is_null())
                            .then(|| rendered(&part["document"])),
                    }),
                })
                .collect(),
        }
    }

    fn items_bytes(items: &[Value]) -> usize {
        fn convert(value: &Value) -> betake_protocol::Value {
            if let Some(number) = value.as_i64() {
                return betake_protocol::Value::Integer(number.into());
            }
            if let Some(number) = value.as_f64() {
                return betake_protocol::Value::Float(
                    betake_protocol::FiniteF64::new(number).unwrap(),
                );
            }
            if let Some(text) = value.as_str() {
                return betake_protocol::Value::String(text.into());
            }
            if let Some(flag) = value.as_bool() {
                return betake_protocol::Value::Bool(flag);
            }
            if let Some(items) = value.as_array() {
                return betake_protocol::Value::Array(items.iter().map(convert).collect());
            }
            if let Some(fields) = value.as_object() {
                let mut object = betake_protocol::Object::new();
                for (key, each) in fields {
                    object.insert(key.as_str(), convert(each));
                }
                return betake_protocol::Value::Object(object);
            }
            betake_protocol::Value::Null
        }
        let mut wrapper = betake_protocol::Object::new();
        wrapper.insert(
            "i",
            betake_protocol::Value::Array(items.iter().map(convert).collect()),
        );
        betake_protocol::encode_frame(&wrapper).unwrap().len() - 4 - "{\"i\":}".len()
    }

    #[test]
    fn text_helpers_agree_with_python() {
        let vectors = vectors("text.json");
        assert_eq!(json!(FIND_TEXT_CONTEXT_CHARS), vectors["context_chars"]);
        for case in vectors["rendered"].as_array().unwrap() {
            let document = rendered(&case["document"]);
            let markers = case["markers"].as_object();
            let mut contexts = Vec::new();
            let output = render_page_text(&document, |control, before, after| {
                let markers = markers?;
                contexts.push(json!([control.target.as_str(), before, after]));
                markers.get(control.target.as_str()).and_then(optional)
            });
            let controls: Vec<&str> = rendered_controls(&document)
                .into_iter()
                .map(ElementTarget::as_str)
                .collect();
            assert_eq!(
                json!([
                    case["rendered"],
                    case["contexts"],
                    case["normalized"],
                    case["controls"]
                ]),
                json!([output, contexts, normalize_rendered_text(&output), controls]),
                "{}",
                case["name"]
            );
        }
        for case in vectors["bound_text"].as_array().unwrap() {
            let lines = if flag(&case["complete_lines"]) {
                Lines::Complete
            } else {
                Lines::Preferred
            };
            let bounded = bound_text(case["text"].as_str().unwrap(), count(&case["limit"]), lines);
            assert_eq!(
                json!([
                    case["content"],
                    case["returned_bytes"],
                    case["total_bytes"],
                    case["truncated"]
                ]),
                json!([
                    bounded.content,
                    bounded.returned_bytes,
                    bounded.total_bytes,
                    bounded.truncated()
                ]),
                "{case}"
            );
        }
        for case in vectors["bound_items"].as_array().unwrap() {
            let bounded = bound_items(
                case["items"].as_array().unwrap(),
                count(&case["limit"]),
                items_bytes,
            );
            assert_eq!(
                json!([
                    case["returned_items"],
                    case["returned_bytes"],
                    case["total_bytes"],
                    case["total_items"],
                    case["truncated"]
                ]),
                json!([
                    bounded.returned_items,
                    bounded.returned_bytes,
                    bounded.total_bytes,
                    bounded.total_items,
                    bounded.truncated()
                ]),
                "{case}"
            );
        }
        for case in vectors["excerpts"].as_array().unwrap() {
            let excerpt = text_excerpt(
                case["text"].as_str().unwrap(),
                case["query"].as_str().unwrap(),
                FIND_TEXT_CONTEXT_CHARS,
            );
            assert_eq!(case["excerpt"], excerpt, "{case}");
        }
        for case in vectors["ratios"].as_array().unwrap() {
            let (first, second): (Vec<char>, Vec<char>) = (
                case["a"].as_str().unwrap().chars().collect(),
                case["b"].as_str().unwrap().chars().collect(),
            );
            let ratio = similarity(&first, &second);
            let halved = (first.len() + second.len()) as f64 / 2.0;
            let expected = case["ratio"].as_f64().unwrap();
            assert_eq!(
                (expected * halved).round(),
                (ratio * halved).round(),
                "{case}"
            );
            assert!((expected - ratio).abs() <= f64::EPSILON, "{case}");
        }
        let whitespace: Vec<u32> = (0..=0x10_ffff)
            .filter(|&point| char::from_u32(point).is_some_and(is_space))
            .collect();
        assert_eq!(vectors["whitespace"], json!(whitespace));
        for case in vectors["split"].as_array().unwrap() {
            assert_eq!(
                case["joined"],
                split_join(case["text"].as_str().unwrap()),
                "{case}"
            );
        }
        for case in vectors["casefold"].as_array().unwrap() {
            assert_eq!(
                case["folded"],
                casefold(case["text"].as_str().unwrap()),
                "{case}"
            );
        }
    }

    #[test]
    fn role_sets_agree_with_python() {
        let vectors = vectors("text.json");
        let roles = &vectors["roles"];
        let names = |test: fn(AriaRole) -> bool| -> Value {
            let mut names: Vec<&str> = AriaRole::ALL
                .iter()
                .copied()
                .filter(|&role| test(role))
                .map(AriaRole::as_str)
                .collect();
            names.sort_unstable();
            json!(names)
        };
        assert_eq!(roles["aria"], names(|_| true));
        assert_eq!(roles["interactive"], names(AriaRole::is_interactive));
        assert_eq!(roles["named_ref"], names(AriaRole::takes_named_ref));
        assert_eq!(roles["dialog"], names(AriaRole::is_dialog));
        assert_eq!(roles["media"], names(AriaRole::is_media));
        assert_eq!(roles["label_control"], names(AriaRole::labels_a_control));
        assert_eq!(roles["value_carrying"], names(AriaRole::carries_a_value));
        for role in texts(&roles["aria"]) {
            assert_eq!(
                Some(role.as_str()),
                Role::new(role.as_str())
                    .and_then(|role| role.aria())
                    .map(AriaRole::as_str)
            );
        }
        for invalid in ["", "a\nb", "a\rb", "a\0b"] {
            assert_eq!(None, Role::new(invalid));
        }
    }
}
