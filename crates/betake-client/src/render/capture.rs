use betake_protocol::{JsonString, Object, Value};

use super::{Invalid, Rendered, non_empty};
use crate::python::{boolean, integer, list, mapping, string};
use crate::streams::Streams;
use crate::text::{Text, text};

const FIELDS: [&str; 6] = [
    "capture_id",
    "origin",
    "byte_len",
    "expires_at",
    "source",
    "label",
];

fn shown(value: &Value) -> Result<Text, Invalid> {
    if let Some(text) = string(value) {
        return Ok(Text::from(text));
    }
    integer(value)
        .map(|number| Text::from(number.to_string().as_str()))
        .ok_or(Invalid::Capture)
}

fn field_lines(result: &Object, streams: &mut Streams) -> Rendered {
    for field in FIELDS {
        if let Some(value) = result.get(field) {
            streams.out(&text!(field, ": ", shown(value)?, "\n"));
        }
    }
    Ok(())
}

fn flag(object: &Object, key: &str) -> Result<bool, Invalid> {
    object
        .get(key)
        .map_or(Ok(false), |value| boolean(value).ok_or(Invalid::Capture))
}

fn optional_text<'a>(object: &'a Object, key: &str) -> Result<Option<&'a JsonString>, Invalid> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => string(value).map(Some).ok_or(Invalid::Capture),
    }
}

fn candidate_line(candidate: &Object) -> Result<Text, Invalid> {
    let public_ref = candidate
        .get("ref")
        .and_then(string)
        .ok_or(Invalid::Capture)?;
    let kind = candidate
        .get("kind")
        .and_then(string)
        .ok_or(Invalid::Capture)?;
    let mut line = text!("  ", public_ref, "  ", kind);
    match candidate.get("byte_len") {
        None | Some(Value::Null) => {}
        Some(byte_len) => {
            let byte_len = integer(byte_len).ok_or(Invalid::Capture)?;
            let shape = if flag(candidate, "multiline")? {
                "multiline"
            } else {
                "single-line"
            };
            line.push(text!("  ", byte_len.to_string(), " bytes  ", shape));
        }
    }
    if flag(candidate, "masked")? {
        line.push("  masked");
    }
    if flag(candidate, "command_like")? {
        line.push("  command");
    }
    if let Some(label) = optional_text(candidate, "label")?.and_then(non_empty) {
        line.push(text!("  ", Text::from(label).json_quoted()));
    }
    line.push("\n");
    Ok(line)
}

pub fn render(result: &Object, streams: &mut Streams) -> Rendered {
    let status = result
        .get("status")
        .and_then(string)
        .ok_or(Invalid::Capture)?;
    streams.out(&text!("status: ", status, "\n"));
    field_lines(result, streams)?;
    if flag(result, "blind")? {
        streams.out(&text!("blind: active\n"));
    }
    if flag(result, "held")? {
        streams.out(&text!("held: true\n"));
    }
    if let Some(reason) = result.get("reason") {
        let reason = string(reason).ok_or(Invalid::Capture)?;
        streams.out(&text!("reason: ", reason, "\n"));
    }
    if let Some(candidates) = result.get("candidates") {
        let candidates = list(candidates).ok_or(Invalid::Capture)?;
        if !candidates.is_empty() {
            let mut lines = text!("candidates:\n");
            for candidate in candidates {
                let candidate = mapping(candidate).ok_or(Invalid::Capture)?;
                lines.push(candidate_line(candidate)?);
            }
            streams.out(&lines);
        }
    }
    if let Some(next) = result.get("next") {
        let next = string(next).ok_or(Invalid::Capture)?;
        streams.out(&text!("next: ", next, "\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::{self, Write};
    use std::rc::Rc;

    use betake_protocol::{Object, decode_payload};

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

    fn rendered(json: &str) -> Result<String, Invalid> {
        render_result(&decode_payload(json.as_bytes()).unwrap())
    }

    #[test]
    fn a_capture_shows_its_id_and_never_a_value() {
        assert_eq!(
            Ok(
                "status: captured\ncapture_id: cap_7f3a\norigin: https://dash.cloudflare.com\n\
                byte_len: 40\nexpires_at: 2026-12-13T12:30:00Z\nsource: clipboard\n\
                label: cf-dns\nblind: active\n\
                next: run latch run --capture cap_7f3a --env NAME -- CMD\n"
                    .to_owned()
            ),
            rendered(
                r#"{
                    "status": "captured", "capture_id": "cap_7f3a",
                    "origin": "https://dash.cloudflare.com", "byte_len": 40,
                    "expires_at": "2026-12-13T12:30:00Z", "source": "clipboard",
                    "label": "cf-dns", "blind": true,
                    "next": "run latch run --capture cap_7f3a --env NAME -- CMD"
                }"#
            )
        );
        assert_eq!(
            Ok("status: captured\ncapture_id: cap_1\nexpires_at: 1797165000\n".to_owned()),
            rendered(
                r#"{"status": "captured", "capture_id": "cap_1", "expires_at": 1797165000, "blind": false}"#
            )
        );
    }

    #[test]
    fn a_reveal_lists_candidates_by_kind_size_and_shape() {
        assert_eq!(
            Ok(
                "status: revealed\norigin: https://dash.cloudflare.com\nblind: active\n\
                candidates:\n  \
                @e20  code  40 bytes  single-line  \"API token\"\n  \
                @e21  pre  142 bytes  multiline  command\n  \
                @e22  button  \"Copy\"\n  \
                @e23  button  \"Copy\"\n  \
                @e24  input  64 bytes  single-line  masked\n\
                next: run capture @REF for the secret, then capture end\n"
                    .to_owned()
            ),
            rendered(
                r#"{
                    "status": "revealed", "origin": "https://dash.cloudflare.com",
                    "blind": true,
                    "candidates": [
                        {"ref": "@e20", "kind": "code", "byte_len": 40, "multiline": false,
                         "masked": false, "command_like": false, "label": "API token"},
                        {"ref": "@e21", "kind": "pre", "byte_len": 142, "multiline": true,
                         "masked": false, "command_like": true, "label": null},
                        {"ref": "@e22", "kind": "button", "byte_len": null, "multiline": false,
                         "masked": false, "command_like": false, "label": "Copy"},
                        {"ref": "@e23", "kind": "button", "label": "Copy"},
                        {"ref": "@e24", "kind": "input", "byte_len": 64, "masked": true,
                         "label": ""}
                    ],
                    "next": "run capture @REF for the secret, then capture end"
                }"#
            )
        );
        assert_eq!(
            Ok("status: revealed\nblind: active\n".to_owned()),
            rendered(r#"{"status": "revealed", "blind": true, "candidates": []}"#)
        );
    }

    #[test]
    fn an_ended_capture_shows_only_its_status() {
        assert_eq!(
            Ok("status: ended\n".to_owned()),
            rendered(r#"{"status": "ended", "blind": false}"#)
        );
    }

    #[test]
    fn a_failed_capture_shows_why_and_what_to_do_next() {
        assert_eq!(
            Ok("status: quota_reached\nnext: run latch capture list and drop one you no longer need\n"
                .to_owned()),
            rendered(
                r#"{"status": "quota_reached",
                    "next": "run latch capture list and drop one you no longer need"}"#
            )
        );
        assert_eq!(
            Ok("status: vault_locked\nblind: active\nheld: true\n\
                next: ask the user to unlock latch, then run capture again\n"
                .to_owned()),
            rendered(
                r#"{"status": "vault_locked", "blind": true, "held": true,
                    "next": "ask the user to unlock latch, then run capture again"}"#
            )
        );
        assert_eq!(
            Ok(
                "status: capture_unknown\nheld: true\nreason: latch did not confirm the capture\n\
                next: run capture again to retry the held secret\n"
                    .to_owned()
            ),
            rendered(
                r#"{"status": "capture_unknown", "held": true,
                    "reason": "latch did not confirm the capture",
                    "next": "run capture again to retry the held secret"}"#
            )
        );
    }

    #[test]
    fn a_capture_without_a_status_or_with_malformed_fields_is_invalid() {
        for json in [
            r#"{}"#,
            r#"{"status": null}"#,
            r#"{"status": "captured", "capture_id": true}"#,
            r#"{"status": "captured", "byte_len": 1.5}"#,
            r#"{"status": "captured", "blind": "yes"}"#,
            r#"{"status": "vault_locked", "held": null}"#,
            r#"{"status": "captured", "reason": 1}"#,
            r#"{"status": "captured", "next": null}"#,
            r#"{"status": "revealed", "candidates": {}}"#,
            r#"{"status": "revealed", "candidates": ["@e1"]}"#,
            r#"{"status": "revealed", "candidates": [{"kind": "code"}]}"#,
            r#"{"status": "revealed", "candidates": [{"ref": "@e1"}]}"#,
            r#"{"status": "revealed", "candidates": [{"ref": "@e1", "kind": "code", "byte_len": "40"}]}"#,
            r#"{"status": "revealed", "candidates": [{"ref": "@e1", "kind": "code", "masked": 1}]}"#,
            r#"{"status": "revealed", "candidates": [{"ref": "@e1", "kind": "code", "label": 3}]}"#,
        ] {
            assert_eq!(Err(Invalid::Capture), rendered(json), "{json}");
        }
    }
}
