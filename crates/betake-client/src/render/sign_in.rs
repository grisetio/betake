use betake_protocol::Object;

use super::{Invalid, Rendered};
use crate::python::{list, mapping, string};
use crate::streams::Streams;
use crate::text::text;

pub fn render(result: &Object, streams: &mut Streams) -> Rendered {
    let status = result
        .get("status")
        .and_then(string)
        .ok_or(Invalid::SignIn)?;
    streams.out(&text!("status: ", status, "\n"));
    if let Some(request_id) = result.get("request_id") {
        let request_id = string(request_id).ok_or(Invalid::SignIn)?;
        streams.out(&text!("request_id: ", request_id, "\n"));
    }
    if let Some(candidates) = result.get("candidates") {
        let candidates = list(candidates)
            .filter(|items| !items.is_empty())
            .ok_or(Invalid::SignIn)?;
        let mut lines = text!("candidates:\n");
        for candidate in candidates {
            let candidate = mapping(candidate).ok_or(Invalid::SignIn)?;
            let item = candidate
                .get("item")
                .and_then(string)
                .ok_or(Invalid::SignIn)?;
            lines.push(text!("  ", item));
            if let Some(name) = candidate.get("name") {
                let name = string(name).ok_or(Invalid::SignIn)?;
                lines.push(text!("\t", name));
            }
            lines.push("\n");
        }
        streams.out(&lines);
    }
    if let Some(reason) = result.get("reason") {
        let reason = string(reason).ok_or(Invalid::SignIn)?;
        streams.out(&text!("reason: ", reason, "\n"));
    }
    if let Some(next) = result.get("next") {
        let next = string(next).ok_or(Invalid::SignIn)?;
        streams.out(&text!("next: ", next, "\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::{self, Write};
    use std::rc::Rc;

    use betake_protocol::{JsonString, Object, Value};

    use super::render;
    use crate::streams::Streams;

    struct Captured(Rc<RefCell<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn text(value: &str) -> Value {
        Value::String(JsonString::from(value))
    }

    fn rendered(fields: Vec<(&str, Value)>) -> Option<String> {
        let mut result = Object::new();
        for (name, value) in fields {
            result.insert(name, value);
        }
        let written = Rc::new(RefCell::new(Vec::new()));
        let mut streams = Streams::over(
            Box::new(Captured(Rc::clone(&written))),
            16,
            false,
            Box::new(io::sink()),
            16,
        );
        let valid = render(&result, &mut streams).is_ok();
        assert!(streams.finish());
        valid.then(|| String::from_utf8(written.borrow().clone()).expect("UTF-8"))
    }

    fn candidate(item: &str, name: Option<&str>) -> Value {
        let mut shown = Object::new();
        shown.insert("item", text(item));
        if let Some(name) = name {
            shown.insert("name", text(name));
        }
        Value::Object(shown)
    }

    #[test]
    fn a_sign_in_shows_its_status_and_only_what_the_next_step_needs() {
        assert_eq!(
            Some("status: filled\n"),
            rendered(vec![("status", text("filled"))]).as_deref()
        );
        assert_eq!(
            Some(
                "status: ambiguous_item\ncandidates:\n  b31345a3\tdash.cloudflare.com\n  \
                 dd9a8321\tlatch: betake.cloudflare\n  9b7e44d1\n\
                 next: run this command again with --item and one of the candidates\n"
            ),
            rendered(vec![
                ("status", text("ambiguous_item")),
                (
                    "candidates",
                    Value::Array(vec![
                        candidate("b31345a3", Some("dash.cloudflare.com")),
                        candidate("dd9a8321", Some("latch: betake.cloudflare")),
                        candidate("9b7e44d1", None),
                    ])
                ),
                (
                    "next",
                    text("run this command again with --item and one of the candidates")
                ),
            ])
            .as_deref()
        );
        assert_eq!(
            Some("status: origin_mismatch\nreason: the form submits with GET\n"),
            rendered(vec![
                ("status", text("origin_mismatch")),
                ("reason", text("the form submits with GET")),
            ])
            .as_deref()
        );
        assert_eq!(
            Some("status: needs_approval\nrequest_id: r_1\n"),
            rendered(vec![
                ("status", text("needs_approval")),
                ("request_id", text("r_1")),
            ])
            .as_deref()
        );
    }

    #[test]
    fn a_sign_in_without_a_status_or_with_malformed_candidates_is_invalid() {
        assert_eq!(None, rendered(vec![]));
        let ambiguous = |candidates: Value| {
            rendered(vec![
                ("status", text("ambiguous_item")),
                ("candidates", candidates),
            ])
        };
        assert_eq!(None, ambiguous(Value::Array(Vec::new())));
        assert_eq!(None, ambiguous(Value::Array(vec![text("b31345a3")])));
        let mut nameless = Object::new();
        nameless.insert("name", text("Mail"));
        assert_eq!(None, ambiguous(Value::Array(vec![Value::Object(nameless)])));
        let mut numbered = Object::new();
        numbered.insert("item", text("b31345a3"));
        numbered.insert("name", Value::Bool(true));
        assert_eq!(None, ambiguous(Value::Array(vec![Value::Object(numbered)])));
    }
}
