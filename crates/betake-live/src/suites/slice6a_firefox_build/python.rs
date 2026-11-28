use serde_json::Value;

pub fn python_float(number: f64) -> String {
    if number.is_nan() {
        return "nan".into();
    }
    if number.is_infinite() {
        return if number > 0.0 { "inf" } else { "-inf" }.into();
    }
    let sign = if number.is_sign_negative() { "-" } else { "" };
    if number == 0.0 {
        return format!("{sign}0.0");
    }
    let scientific = format!("{:e}", number.abs());
    let Some((mantissa, exponent)) = scientific.split_once('e') else {
        return format!("{sign}{scientific}");
    };
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let point = exponent + 1;
    let length = i32::try_from(digits.len()).unwrap_or(i32::MAX);
    let body = if -4 < point && point <= 16 {
        if point <= 0 {
            let zeros = "0".repeat(usize::try_from(-point).unwrap_or(0));
            format!("0.{zeros}{digits}")
        } else if length <= point {
            let zeros = "0".repeat(usize::try_from(point - length).unwrap_or(0));
            format!("{digits}{zeros}.0")
        } else {
            let (whole, fraction) = digits
                .split_at_checked(usize::try_from(point).unwrap_or(0))
                .unwrap_or((digits.as_str(), ""));
            format!("{whole}.{fraction}")
        }
    } else {
        let (first, rest) = digits.split_at_checked(1).unwrap_or((digits.as_str(), ""));
        let fraction = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let power = point - 1;
        let power_sign = if power < 0 { '-' } else { '+' };
        format!("{first}{fraction}e{power_sign}{:02}", power.abs())
    };
    format!("{sign}{body}")
}

pub fn python_text_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut encoded = String::with_capacity(text.len() + 2);
    encoded.push(quote);
    for character in text.chars() {
        match character {
            '\\' => encoded.push_str("\\\\"),
            '\n' => encoded.push_str("\\n"),
            '\r' => encoded.push_str("\\r"),
            '\t' => encoded.push_str("\\t"),
            other if other == quote => {
                encoded.push('\\');
                encoded.push(other);
            }
            other if other.is_control() && u32::from(other) < 0x100 => {
                encoded.push_str(&format!("\\x{:02x}", u32::from(other)));
            }
            other => encoded.push(other),
        }
    }
    encoded.push(quote);
    encoded
}

pub fn python_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(flag) => if *flag { "True" } else { "False" }.into(),
        Value::Number(number) => match (number.as_i64(), number.as_u64(), number.as_f64()) {
            (Some(integer), _, _) => integer.to_string(),
            (None, Some(integer), _) => integer.to_string(),
            (None, None, Some(float)) => python_float(float),
            (None, None, None) => number.to_string(),
        },
        Value::String(text) => python_text_repr(text),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(python_repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(fields) => format!(
            "{{{}}}",
            fields
                .iter()
                .map(|(key, value)| format!("{}: {}", python_text_repr(key), python_repr(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub fn python_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
            python_repr(value)
        }
    }
}

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

pub fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub fn numbers(value: &Value) -> Vec<f64> {
    items(value)
        .iter()
        .map(|item| item.as_f64().unwrap_or(f64::NAN))
        .collect()
}

pub fn median(values: &[f64]) -> Option<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let middle = sorted.len() / 2;
    if sorted.is_empty() {
        None
    } else if sorted.len() % 2 == 1 {
        sorted.get(middle).copied()
    } else {
        let low = sorted.get(middle - 1)?;
        let high = sorted.get(middle)?;
        Some((low + high) / 2.0)
    }
}

pub fn is_number(value: &Value, expected: f64) -> bool {
    value.as_f64().is_some_and(|number| number == expected)
}

pub fn is_text(value: &Value, expected: &str) -> bool {
    value.as_str().is_some_and(|text| text == expected)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{median, python_float, python_repr, python_str};

    #[test]
    fn floats_print_like_python() {
        for (number, text) in [
            (0.5, "0.5"),
            (1.0, "1.0"),
            (8.34, "8.34"),
            (100.0, "100.0"),
            (1e16, "1e+16"),
            (1.5e-5, "1.5e-05"),
            (0.0001, "0.0001"),
            (123_456_789.125, "123456789.125"),
            (-2.0, "-2.0"),
        ] {
            assert_eq!(text, python_float(number));
        }
    }

    #[test]
    fn reprs_print_like_python() {
        assert_eq!(
            "{'a': [1, 2.0, None, True], 'b': \"it's\"}",
            python_repr(&json!({"a": [1, 2.0, null, true], "b": "it's"}))
        );
        assert_eq!("text", python_str(&json!("text")));
        assert_eq!(Some(2.5), median(&[1.0, 4.0, 3.0, 2.0]));
    }
}
