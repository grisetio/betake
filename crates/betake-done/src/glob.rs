#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Literal(char),
    One,
    Any,
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

impl Token {
    fn accepts(&self, character: char) -> bool {
        match self {
            Self::Literal(literal) => *literal == character,
            Self::One => true,
            Self::Any => false,
            Self::Class { negated, ranges } => {
                ranges
                    .iter()
                    .any(|(low, high)| (*low..=*high).contains(&character))
                    != *negated
            }
        }
    }
}

fn class(characters: &[char]) -> Option<(Token, usize)> {
    let mut end = 0;
    if characters.first() == Some(&'!') {
        end += 1;
    }
    if characters.get(end) == Some(&']') {
        end += 1;
    }
    while characters
        .get(end)
        .is_some_and(|character| *character != ']')
    {
        end += 1;
    }
    let inside = characters.get(..end).filter(|_| end < characters.len())?;
    let (negated, items) = match inside.split_first() {
        Some(('!', rest)) => (true, rest),
        _ => (false, inside),
    };
    let mut ranges = Vec::new();
    let mut index = 0;
    while let Some(low) = items.get(index) {
        match (items.get(index + 1), items.get(index + 2)) {
            (Some('-'), Some(high)) => {
                ranges.push((*low, *high));
                index += 3;
            }
            _ => {
                ranges.push((*low, *low));
                index += 1;
            }
        }
    }
    Some((Token::Class { negated, ranges }, end + 1))
}

fn tokens(pattern: &str) -> Vec<Token> {
    let characters: Vec<char> = pattern.chars().collect();
    let mut found = Vec::new();
    let mut index = 0;
    while let Some(character) = characters.get(index) {
        index += 1;
        match character {
            '*' => {
                if found.last() != Some(&Token::Any) {
                    found.push(Token::Any);
                }
            }
            '?' => found.push(Token::One),
            '[' => match class(characters.get(index..).unwrap_or_default()) {
                Some((token, used)) => {
                    found.push(token);
                    index += used;
                }
                None => found.push(Token::Literal('[')),
            },
            other => found.push(Token::Literal(*other)),
        }
    }
    found
}

pub fn matches(name: &str, pattern: &str) -> bool {
    let pattern = tokens(pattern);
    let name: Vec<char> = name.chars().collect();
    let (mut at, mut next) = (0, 0);
    let mut resume: Option<(usize, usize)> = None;
    while at < name.len() {
        match pattern.get(next) {
            Some(Token::Any) => {
                resume = Some((next, at));
                next += 1;
            }
            Some(token)
                if name
                    .get(at)
                    .is_some_and(|character| token.accepts(*character)) =>
            {
                at += 1;
                next += 1;
            }
            _ => match resume {
                Some((star, from)) => {
                    next = star + 1;
                    at = from + 1;
                    resume = Some((star, from + 1));
                }
                None => return false,
            },
        }
    }
    pattern
        .get(next..)
        .unwrap_or_default()
        .iter()
        .all(|token| *token == Token::Any)
}

pub fn is_pattern(text: &str) -> bool {
    text.contains(['*', '?', '['])
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn patterns_match_like_python_fnmatchcase() {
        for (name, pattern) in [
            ("crates/a/src/lib.rs", "crates/*"),
            ("tests/live_support.py", "tests/live_*.py"),
            ("runtime.db", "*.db"),
            (".db", "*.db"),
            ("a", "?"),
            ("b", "[abc]"),
            ("d", "[!abc]"),
            ("]", "[]]"),
            ("m", "[a-z]"),
            ("[", "["),
            ("x[y", "x[y"),
            ("tests/test_al1.py", "tests/test_al*.py"),
        ] {
            assert!(matches(name, pattern), "{name} {pattern}");
        }
        for (name, pattern) in [
            ("crates", "crates/*"),
            ("Runtime.DB", "*.db"),
            ("ab", "?"),
            ("a", "[!abc]"),
            ("tests/test_beta.py", "tests/test_al*.py"),
            ("A", "[a-z]"),
        ] {
            assert!(!matches(name, pattern), "{name} {pattern}");
        }
    }
}
