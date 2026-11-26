use betake_protocol::Violation;

use crate::python::string_repr;

const NON_FINITE_LITERALS: [&str; 3] = ["NaN", "Infinity", "-Infinity"];

pub fn python_detail(violation: &Violation) -> String {
    let worded = match violation {
        Violation::DuplicateKey { key } => string_repr(key)
            .to_utf8()
            .map(|key| format!("duplicate object key {key}")),
        Violation::NonFiniteNumber { literal } => {
            Some(if NON_FINITE_LITERALS.contains(&literal.as_str()) {
                format!("non-finite number literal {literal}")
            } else {
                format!("number {literal} is not finite")
            })
        }
        Violation::InvalidUtf8 { .. }
        | Violation::MalformedJson { .. }
        | Violation::NestedTooDeep { .. }
        | Violation::IntegerTooLong { .. }
        | Violation::NotAnObject { .. }
        | Violation::MalformedFrame { .. }
        | Violation::FrameTooLarge { .. } => None,
    };
    worded.unwrap_or_else(|| violation.to_string())
}

#[cfg(test)]
mod tests {
    use betake_protocol::decode_payload;

    use super::python_detail;

    fn worded(payload: &[u8]) -> String {
        let violation = decode_payload(payload).unwrap_err();
        format!("{}: {}", violation.reason(), python_detail(&violation))
    }

    #[test]
    fn undecodable_bytes_are_worded_as_python_words_them() {
        for (payload, expected) in [
            (&b"\xa9"[..], "byte 0xa9 in position 0: invalid start byte"),
            (b"\xed", "byte 0xed in position 0: unexpected end of data"),
            (
                b"\xf0{",
                "byte 0xf0 in position 0: invalid continuation byte",
            ),
            (
                b"\xef\xbf{",
                "bytes in position 0-1: invalid continuation byte",
            ),
            (b"\xef\xbb", "bytes in position 0-1: unexpected end of data"),
            (
                b"{\"\xc3\xa9\xed\xa0\x80\":1}",
                "byte 0xed in position 4: invalid continuation byte",
            ),
        ] {
            assert_eq!(
                format!(
                    "invalid_utf8: payload is not valid UTF-8: 'utf-8' codec can't decode {expected}"
                ),
                worded(payload)
            );
        }
    }

    #[test]
    fn malformed_json_is_worded_as_python_words_it() {
        for (payload, expected) in [
            ("", "Expecting value: line 1 column 1 (char 0)"),
            ("\n", "Expecting value: line 2 column 1 (char 1)"),
            (r#"{"a":[1,]}"#, "Expecting value: line 1 column 9 (char 8)"),
            ("[2", "Expecting ',' delimiter: line 1 column 3 (char 2)"),
            (
                r#"{"a":1e}"#,
                "Expecting ',' delimiter: line 1 column 7 (char 6)",
            ),
            (
                r#"{"""#,
                "Expecting ':' delimiter: line 1 column 4 (char 3)",
            ),
            (
                "{\"\u{e9}\u{1f600}\":1,\n \"b\" 2}",
                "Expecting ':' delimiter: line 2 column 6 (char 14)",
            ),
            (
                "{",
                "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)",
            ),
            (
                r#"{"a":1,}"#,
                "Expecting property name enclosed in double quotes: line 1 column 8 (char 7)",
            ),
            ("1.", "Extra data: line 1 column 2 (char 1)"),
            (
                "\n\n  [1 2]",
                "Expecting ',' delimiter: line 3 column 6 (char 7)",
            ),
            (r#"{"a":-}"#, "Expecting value: line 1 column 6 (char 5)"),
            (
                "{\"\u{e9}\":\"x\\q\"}",
                "Invalid \\escape: line 1 column 8 (char 7)",
            ),
            (
                r#""\u0041"#,
                "Invalid \\uXXXX escape: line 1 column 3 (char 2)",
            ),
            (
                r#""\ud800\u0041"#,
                "Invalid \\uXXXX escape: line 1 column 9 (char 8)",
            ),
            (
                "\"\\u00e9\u{e9}\n",
                "Invalid control character at: line 1 column 9 (char 8)",
            ),
            (
                "\"\\",
                "Unterminated string starting at: line 1 column 1 (char 0)",
            ),
            (r#"{"\k"#, "Invalid \\escape: line 1 column 3 (char 2)"),
            (
                r#""j\u"#,
                "Invalid \\uXXXX escape: line 1 column 4 (char 3)",
            ),
            (
                r#"{"a":"\ud800\uZZZZ"} "#,
                "Invalid \\uXXXX escape: line 1 column 14 (char 13)",
            ),
            (
                "\"\n",
                "Invalid control character at: line 1 column 2 (char 1)",
            ),
            (
                "\u{feff}",
                "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)",
            ),
            (
                "\"",
                "Unterminated string starting at: line 1 column 1 (char 0)",
            ),
        ] {
            assert_eq!(
                format!("malformed_json: {expected}"),
                worded(payload.as_bytes()),
                "{payload:?}"
            );
        }
    }

    #[test]
    fn refused_values_are_worded_as_python_words_them() {
        for (payload, expected) in [
            (
                "{\"k\\ud800\u{e9}'\":1,\"k\\ud800\u{e9}'\":2}",
                "duplicate_key: duplicate object key \"k\\ud800\u{e9}'\"",
            ),
            (r#"{"":1,"":2}"#, "duplicate_key: duplicate object key ''"),
            ("NaN", "non_finite_number: non-finite number literal NaN"),
            (
                r#"{"":1e999"#,
                "non_finite_number: number 1e999 is not finite",
            ),
            ("1", "not_an_object: message is int, not an object"),
            (
                &format!("{{\"a\":-{}}}", "9".repeat(4301)),
                "malformed_json: Exceeds the limit (4300 digits) for integer string conversion: value has 4301 digits; use sys.set_int_max_str_digits() to increase the limit",
            ),
        ] {
            assert_eq!(expected, worded(payload.as_bytes()), "{payload:?}");
        }
    }
}
