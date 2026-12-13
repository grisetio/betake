use betake_protocol::Object;

use super::{Invalid, Rendered, non_empty};
use crate::python::{boolean, list, mapping, string};
use crate::streams::Streams;
use crate::text::{Text, text};

fn candidate_line(candidate: &Object) -> Result<Text, Invalid> {
    let label = |key| {
        candidate
            .get(key)
            .map(|value| string(value).ok_or(Invalid::SignIn))
            .transpose()
    };
    let flag = |key| {
        candidate
            .get(key)
            .map_or(Ok(false), |value| boolean(value).ok_or(Invalid::SignIn))
    };
    let item = label("item")?.ok_or(Invalid::SignIn)?;
    let name = label("name")?;
    let mut line = text!("  ", item);
    if let Some(name) = name {
        line.push(text!("\t", name));
    }

    let mut details = Vec::new();
    if let Some(kind) = label("match_kind")?.and_then(non_empty) {
        details.push(kind.to_string());
    }
    if let Some(host) = label("saved_host")?.and_then(non_empty) {
        let host = host.to_string();
        if !name.is_some_and(|name| name.to_string().to_lowercase() == host.to_lowercase()) {
            details.push(format!("host: {host}"));
        }
    }
    if let Some(fields) = candidate.get("fields") {
        let fields = list(fields)
            .ok_or(Invalid::SignIn)?
            .iter()
            .map(|field| string(field).map(ToString::to_string))
            .collect::<Option<Vec<_>>>()
            .ok_or(Invalid::SignIn)?;
        if !fields.is_empty() {
            details.push(format!("fields: {}", fields.join(",")));
        }
    }
    if flag("has_passkey")? {
        details.push("passkey".to_owned());
    }
    if flag("requires_approval")? {
        details.push("approval".to_owned());
    }
    if let Some(revision) = label("revision_date")?.and_then(non_empty) {
        let revision = revision.to_string();
        let date = revision.get(..10).unwrap_or(&revision);
        details.push(format!("updated: {date}"));
    }
    if !details.is_empty() {
        line.push(text!("\t[", details.join(", "), "]"));
    }
    line.push("\n");
    Ok(line)
}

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
            lines.push(candidate_line(candidate)?);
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

    use betake_protocol::{JsonString, Object, Value, decode_payload};

    use super::{Invalid, render};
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
        render_result(&result).ok()
    }

    fn render_result(result: &Object) -> Result<String, Invalid> {
        let written = Rc::new(RefCell::new(Vec::new()));
        let mut streams = Streams::over(
            Box::new(Captured(Rc::clone(&written))),
            16,
            false,
            Box::new(io::sink()),
            16,
        );
        render(result, &mut streams)?;
        assert!(streams.finish());
        Ok(String::from_utf8(written.borrow().clone()).expect("UTF-8"))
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

    #[test]
    fn candidates_show_distinguishing_metadata_in_a_fixed_order() {
        let result = decode_payload(
            br#"{
                "status": "ambiguous_item",
                "candidates": [
                    {
                        "item": "b31345a3", "name": "dash.cloudflare.com",
                        "saved_host": "DASH.Cloudflare.com", "match_kind": "exact",
                        "revision_date": "2026-11-02T14:30:00Z",
                        "fields": ["username", "password", "totp"]
                    },
                    {
                        "item": "dd9a8321", "name": "Work", "requires_approval": true,
                        "revision_date": "2026-12-13T00:00:00Z", "has_passkey": true,
                        "fields": ["password"], "saved_host": "login.example.org",
                        "match_kind": "domain"
                    },
                    {
                        "item": "9b7e44d1", "name": "Mail", "match_kind": "",
                        "saved_host": "", "fields": [], "revision_date": "",
                        "has_passkey": false, "requires_approval": false
                    },
                    {"item": "0452beef", "saved_host": "example.org", "revision_date": "2026"},
                    {"item": "f10eca11", "revision_date": "123456789\u00e9x"}
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(
            "status: ambiguous_item\ncandidates:\n  \
             b31345a3\tdash.cloudflare.com\t[exact, fields: username,password,totp, updated: 2026-11-02]\n  \
             dd9a8321\tWork\t[domain, host: login.example.org, fields: password, passkey, approval, updated: 2026-12-13]\n  \
             9b7e44d1\tMail\n  \
             0452beef\t[host: example.org, updated: 2026]\n  \
             f10eca11\t[updated: 123456789éx]\n",
            render_result(&result).unwrap()
        );
    }

    #[test]
    fn malformed_candidate_metadata_is_an_invalid_sign_in() {
        for (key, value) in [
            ("fields", text("username")),
            ("fields", Value::Array(vec![text("username"), Value::Null])),
            ("match_kind", Value::Bool(false)),
            ("saved_host", Value::Null),
            ("revision_date", Value::Array(vec![])),
            ("has_passkey", text("true")),
            ("requires_approval", Value::Null),
        ] {
            let mut item = Object::new();
            item.insert("item", text("b31345a3"));
            item.insert(key, value);
            let mut result = Object::new();
            result.insert("status", text("ambiguous_item"));
            result.insert("candidates", Value::Array(vec![Value::Object(item)]));
            assert_eq!(Err(Invalid::SignIn), render_result(&result), "{key}");
        }
    }
}
