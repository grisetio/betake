const DECIMAL_ZEROS: [u32; 68] = [
    0x30, 0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66,
    0xDE6, 0xE50, 0xED0, 0xF20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90,
    0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0, 0xFF10,
    0x104A0, 0x10D30, 0x11066, 0x110F0, 0x11136, 0x111D0, 0x112F0, 0x11450, 0x114D0, 0x11650,
    0x116C0, 0x11730, 0x118E0, 0x11950, 0x11C50, 0x11D50, 0x11DA0, 0x11F50, 0x16A60, 0x16AC0,
    0x16B50, 0x1D7CE, 0x1D7D8, 0x1D7E2, 0x1D7EC, 0x1D7F6, 0x1E140, 0x1E2F0, 0x1E4F0, 0x1E950,
    0x1FBF0,
];

const FOLDS_TO_ASCII: [(char, &str); 18] = [
    ('\u{DF}', "ss"),
    ('\u{130}', "i\u{307}"),
    ('\u{17F}', "s"),
    ('\u{1F0}', "j\u{30C}"),
    ('\u{1E96}', "h\u{331}"),
    ('\u{1E97}', "t\u{308}"),
    ('\u{1E98}', "w\u{30A}"),
    ('\u{1E99}', "y\u{30A}"),
    ('\u{1E9A}', "a\u{2BE}"),
    ('\u{1E9E}', "ss"),
    ('\u{212A}', "k"),
    ('\u{FB00}', "ff"),
    ('\u{FB01}', "fi"),
    ('\u{FB02}', "fl"),
    ('\u{FB03}', "ffi"),
    ('\u{FB04}', "ffl"),
    ('\u{FB05}', "st"),
    ('\u{FB06}', "st"),
];

pub(super) const fn is_space(character: char) -> bool {
    matches!(
        character,
        '\t'..='\r'
            | '\u{1C}'..=' '
            | '\u{85}'
            | '\u{A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
    )
}

pub(super) fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

pub(super) fn decimal_digit(character: char) -> Option<u32> {
    let code = u32::from(character);
    let zeros_at_or_below = DECIMAL_ZEROS.partition_point(|zero| *zero <= code);
    let zero = DECIMAL_ZEROS.get(zeros_at_or_below.checked_sub(1)?)?;
    Some(code - zero).filter(|digit| *digit < 10)
}

fn ascii_fold(character: char) -> Option<&'static str> {
    FOLDS_TO_ASCII
        .iter()
        .find(|(folding, _)| *folding == character)
        .map(|(_, folded)| *folded)
}

pub(super) fn folded_starts_with_ascii(text: &str, prefix: &str) -> bool {
    let mut folded = text.chars().flat_map(|character| {
        let (ascii, other) = match ascii_fold(character) {
            Some(fold) => (fold, None),
            None => ("", Some(character.to_ascii_lowercase())),
        };
        ascii.chars().chain(other)
    });
    prefix.chars().all(|wanted| folded.next() == Some(wanted))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::PathBuf;

    use serde_json::Value;

    use super::{ascii_fold, decimal_digit, is_space};

    fn section(name: &str) -> Vec<Value> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/firefox/input/keys/unicode.json");
        let document: Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        document[name].as_array().unwrap().clone()
    }

    fn code_point(value: &Value) -> char {
        char::from_u32(u32::try_from(value.as_u64().unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn spaces_are_the_characters_python_strips() {
        let spaces: BTreeSet<char> = section("spaces").iter().map(code_point).collect();
        assert!(!spaces.is_empty());
        for character in '\0'..=char::MAX {
            assert_eq!(
                spaces.contains(&character),
                is_space(character),
                "{character:?}"
            );
        }
    }

    #[test]
    fn decimal_digits_are_the_characters_python_reads_as_digits() {
        let digits: BTreeMap<char, u64> = section("decimal_digits")
            .iter()
            .flat_map(|run| {
                let zero = run.as_u64().unwrap();
                (0..10).map(move |digit| (code_point(&Value::from(zero + digit)), digit))
            })
            .collect();
        assert!(!digits.is_empty());
        for character in '\0'..=char::MAX {
            assert_eq!(
                digits.get(&character).copied(),
                decimal_digit(character).map(u64::from),
                "{character:?}"
            );
        }
    }

    #[test]
    fn folds_that_begin_with_ascii_are_the_ones_python_makes() {
        let folds: BTreeMap<char, String> = section("ascii_folds")
            .iter()
            .map(|fold| (code_point(&fold[0]), fold[1].as_str().unwrap().to_owned()))
            .collect();
        assert!(!folds.is_empty());
        for character in '\u{80}'..=char::MAX {
            assert_eq!(
                folds.get(&character).map(String::as_str),
                ascii_fold(character),
                "{character:?}"
            );
        }
    }
}
