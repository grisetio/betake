pub(crate) fn is_space(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

fn is_line_break(character: char) -> bool {
    matches!(
        character,
        '\n' | '\r'
            | '\u{0b}'
            | '\u{0c}'
            | '\u{1c}'
            | '\u{1d}'
            | '\u{1e}'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

pub(crate) fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

pub(crate) fn split_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut open = false;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        if is_line_break(character) {
            if character == '\r' && characters.peek() == Some(&'\n') {
                characters.next();
            }
            lines.push(std::mem::take(&mut line));
            open = false;
        } else {
            line.push(character);
            open = true;
        }
    }
    if open {
        lines.push(line);
    }
    lines
}

pub(crate) fn universal_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub(crate) fn digit_run(text: &str) -> (&str, &str) {
    run_of(text, |character| character.is_ascii_digit())
}

pub(crate) fn rate_run(text: &str) -> (&str, &str) {
    run_of(text, is_rate_character)
}

fn is_rate_character(character: char) -> bool {
    character.is_ascii_digit() || character == '.'
}

fn run_of(text: &str, belongs: impl Fn(char) -> bool) -> (&str, &str) {
    text.split_at(
        text.find(|character| !belongs(character))
            .unwrap_or(text.len()),
    )
}

fn from_first(text: &str, belongs: impl Fn(char) -> bool) -> Option<&str> {
    text.find(belongs).map(|start| text.split_at(start).1)
}

pub(crate) fn digit_runs(text: &str) -> Vec<&str> {
    let mut runs = Vec::new();
    let mut rest = text;
    while let Some(from) = from_first(rest, |character| character.is_ascii_digit()) {
        let (run, after) = digit_run(from);
        runs.push(run);
        rest = after;
    }
    runs
}

pub(crate) fn size_in(text: &str) -> Option<(&str, &str)> {
    let mut rest = text;
    while let Some(from) = from_first(rest, |character| character.is_ascii_digit()) {
        let (first, after) = digit_run(from);
        let second = after
            .strip_prefix(" x ")
            .map_or("", |tail| digit_run(tail).0);
        if !second.is_empty() {
            return Some((first, second));
        }
        rest = after;
    }
    None
}

pub(crate) fn rate_between<'a>(text: &'a str, before: &str, after: &str) -> Option<&'a str> {
    let mut rest = text;
    loop {
        let from = if before.is_empty() {
            from_first(rest, is_rate_character)?
        } else {
            rest.split_once(before)?.1
        };
        let (run, tail) = rate_run(from);
        if !run.is_empty() && tail.starts_with(after) {
            return Some(run);
        }
        rest = if run.is_empty() { from } else { tail };
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::error::Error;
    use std::fs;
    use std::path::PathBuf;

    use serde_json::Value;

    use super::{is_space, rate_between, size_in, split_lines};

    fn recorded(name: &str) -> Result<BTreeSet<u32>, Box<dyn Error>> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/machine-measure/cases.json");
        let vectors: Value = serde_json::from_str(&fs::read_to_string(path)?)?;
        let codes = vectors["python_text"][name]
            .as_array()
            .ok_or("no code points")?;
        Ok(codes
            .iter()
            .filter_map(|code| code.as_u64().and_then(|code| u32::try_from(code).ok()))
            .collect())
    }

    fn characters(holds: impl Fn(char) -> bool) -> BTreeSet<u32> {
        (0..=u32::from(char::MAX))
            .filter(|code| char::from_u32(*code).is_some_and(&holds))
            .collect()
    }

    #[test]
    fn spaces_and_line_breaks_are_the_characters_python_names() -> Result<(), Box<dyn Error>> {
        assert_eq!(characters(is_space), recorded("spaces")?);
        assert_eq!(
            characters(|character| split_lines(&format!("a{character}b")).len() == 2),
            recorded("line_breaks")?
        );
        Ok(())
    }

    #[test]
    fn a_search_takes_the_leftmost_match_as_python_does() {
        assert_eq!(size_in("7 x a 12 x 34 x 56"), Some(("12", "34")));
        assert_eq!(size_in("12 x"), None);
        assert_eq!(rate_between("@ Hz @ 1.5Hz @ 2Hz", "@ ", "Hz"), Some("1.5"));
        assert_eq!(
            rate_between("60.00 +  74.97*  59.94*", "", "*"),
            Some("74.97")
        );
        assert_eq!(rate_between("60.00 + 59.94", "", "*"), None);
        assert_eq!(split_lines("a\r\nb\rc\n"), ["a", "b", "c"]);
    }
}
