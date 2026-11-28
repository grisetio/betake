const LINE_BREAKS: [char; 10] = [
    '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}', '\u{2029}',
];

pub fn lines(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(index) = rest.find(LINE_BREAKS) {
        let (line, tail) = rest.split_at(index);
        found.push(line);
        let skipped = if tail.starts_with("\r\n") {
            2
        } else {
            tail.chars().next().map_or(1, char::len_utf8)
        };
        rest = tail.get(skipped..).unwrap_or("");
    }
    if !rest.is_empty() {
        found.push(rest);
    }
    found
}

pub fn repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut shown = String::from(quote);
    for character in text.chars() {
        match character {
            '\\' => shown.push_str("\\\\"),
            '\n' => shown.push_str("\\n"),
            '\r' => shown.push_str("\\r"),
            '\t' => shown.push_str("\\t"),
            other if other == quote => {
                shown.push('\\');
                shown.push(other);
            }
            other if other.is_control() => {
                shown.push_str(&format!("\\x{:02x}", u32::from(other)));
            }
            other => shown.push(other),
        }
    }
    shown.push(quote);
    shown
}

#[cfg(test)]
mod tests {
    use super::{lines, repr};

    #[test]
    fn lines_split_like_python_splitlines() {
        assert_eq!(vec!["a", "b", "", "c"], lines("a\r\nb\n\rc\n"));
        assert_eq!(Vec::<&str>::new(), lines(""));
    }

    #[test]
    fn repr_quotes_like_python() {
        assert_eq!("'October'", repr("October"));
        assert_eq!("\"it's\"", repr("it's"));
        assert_eq!("'a\\'\"'", repr("a'\""));
        assert_eq!("''", repr(""));
    }
}
