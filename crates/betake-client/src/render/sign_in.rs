use betake_protocol::Object;

use super::{Invalid, Rendered};
use crate::python::{list, string};
use crate::streams::Streams;
use crate::text::{Text, text};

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
            .and_then(|items| items.iter().map(string).collect::<Option<Vec<_>>>())
            .filter(|items| !items.is_empty())
            .ok_or(Invalid::SignIn)?;
        let mut joined = Text::new();
        for candidate in candidates {
            if !joined.is_empty() {
                joined.push(" ");
            }
            joined.push(candidate);
        }
        streams.out(&text!("candidates: ", joined, "\n"));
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

    #[test]
    fn a_sign_in_shows_its_status_and_only_what_the_next_step_needs() {
        assert_eq!(
            Some("status: signed_in\n"),
            rendered(vec![("status", text("signed_in"))]).as_deref()
        );
        assert_eq!(
            Some(
                "status: ambiguous_item\ncandidates: 3f2a91c0 9b7e44d1\n\
                 next: run this command again with --item ID\n"
            ),
            rendered(vec![
                ("status", text("ambiguous_item")),
                (
                    "candidates",
                    Value::Array(vec![text("3f2a91c0"), text("9b7e44d1")])
                ),
                ("next", text("run this command again with --item ID")),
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
    fn a_sign_in_without_a_status_or_with_empty_candidates_is_invalid() {
        assert_eq!(None, rendered(vec![]));
        assert_eq!(
            None,
            rendered(vec![
                ("status", text("ambiguous_item")),
                ("candidates", Value::Array(Vec::new())),
            ])
        );
    }
}
