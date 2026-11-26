use betake_protocol::{JsonString, Object, Value, float_repr};

pub fn dumps(object: &Object) -> String {
    let mut out = String::new();
    write_object(&mut out, object);
    out
}

fn write_value(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Integer(integer) => out.push_str(integer.as_str()),
        Value::Float(float) => out.push_str(&float_repr(*float)),
        Value::String(text) => write_string(out, text),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Value::Object(object) => write_object(out, object),
    }
}

fn write_object(out: &mut String, object: &Object) {
    out.push('{');
    for (index, (key, value)) in object.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_string(out, key);
        out.push(':');
        write_value(out, value);
    }
    out.push('}');
}

fn write_string(out: &mut String, text: &JsonString) {
    out.push('"');
    for &unit in text.units() {
        match u8::try_from(unit) {
            Ok(b'"') => out.push_str("\\\""),
            Ok(b'\\') => out.push_str("\\\\"),
            Ok(b'\n') => out.push_str("\\n"),
            Ok(b'\r') => out.push_str("\\r"),
            Ok(b'\t') => out.push_str("\\t"),
            Ok(0x08) => out.push_str("\\b"),
            Ok(0x0c) => out.push_str("\\f"),
            Ok(byte @ b' '..=b'~') => out.push(char::from(byte)),
            Ok(_) | Err(_) => out.push_str(&format!("\\u{unit:04x}")),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use betake_protocol::decode_payload;

    use super::dumps;

    #[test]
    fn a_document_prints_as_python_json_dumps_does() {
        let text = r#"{"b":[1,2.50,-0,1e16,true,null],"a":{"t":"é😀\ud800\u007f\"\\\n"},"n":123456789012345678901234567890}"#;
        let object = decode_payload(text.as_bytes()).unwrap();
        assert_eq!(
            r#"{"b":[1,2.5,0,1e+16,true,null],"a":{"t":"\u00e9\ud83d\ude00\ud800\u007f\"\\\n"},"n":123456789012345678901234567890}"#,
            dumps(&object)
        );
    }
}
