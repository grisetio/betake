use std::fmt::Write as _;

pub enum Json {
    Null,
    Int(i64),
    Str(String),
    List(Vec<Json>),
    Object(Vec<(&'static str, Json)>),
}

impl Json {
    pub fn text(text: &str) -> Self {
        Self::Str(text.to_owned())
    }

    pub fn texts<S: AsRef<str>>(texts: &[S]) -> Self {
        Self::List(texts.iter().map(|text| Self::text(text.as_ref())).collect())
    }
}

pub fn dumps_indented(value: &Json) -> String {
    let mut text = String::new();
    write_value(&mut text, value, 0);
    text
}

fn newline(text: &mut String, depth: usize) {
    text.push('\n');
    text.push_str(&"  ".repeat(depth));
}

fn write_value(text: &mut String, value: &Json, depth: usize) {
    match value {
        Json::Null => text.push_str("null"),
        Json::Int(number) => text.push_str(&number.to_string()),
        Json::Str(string) => write_string(text, string),
        Json::List(items) if items.is_empty() => text.push_str("[]"),
        Json::List(items) => {
            text.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    text.push(',');
                }
                newline(text, depth + 1);
                write_value(text, item, depth + 1);
            }
            newline(text, depth);
            text.push(']');
        }
        Json::Object(pairs) if pairs.is_empty() => text.push_str("{}"),
        Json::Object(pairs) => {
            text.push('{');
            for (index, (key, item)) in pairs.iter().enumerate() {
                if index > 0 {
                    text.push(',');
                }
                newline(text, depth + 1);
                write_string(text, key);
                text.push_str(": ");
                write_value(text, item, depth + 1);
            }
            newline(text, depth);
            text.push('}');
        }
    }
}

fn write_string(text: &mut String, string: &str) {
    text.push('"');
    for character in string.chars() {
        match character {
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            '\t' => text.push_str("\\t"),
            '\u{8}' => text.push_str("\\b"),
            '\u{c}' => text.push_str("\\f"),
            ' '..='~' => text.push(character),
            _ => {
                let mut units = [0_u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    let _ = write!(text, "\\u{unit:04x}");
                }
            }
        }
    }
    text.push('"');
}

#[cfg(test)]
mod tests {
    use super::{Json, dumps_indented};

    #[test]
    fn documents_indent_and_escape_like_python_json_dumps() {
        let document = Json::Object(vec![
            ("format", Json::Int(1)),
            ("gates", Json::List(vec![])),
            ("names", Json::texts(&["a\"b", "caf\u{e9} \u{1f600}\u{7f}"])),
            ("bugzilla", Json::Null),
        ]);
        assert_eq!(
            "{\n  \"format\": 1,\n  \"gates\": [],\n  \"names\": [\n    \"a\\\"b\",\n    \"caf\\u00e9 \\ud83d\\ude00\\u007f\"\n  ],\n  \"bugzilla\": null\n}",
            dumps_indented(&document)
        );
    }
}
