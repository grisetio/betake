#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Star,
    AnyChar,
    Literal(char),
    Class {
        negated: bool,
        items: Vec<(char, char)>,
    },
    Never,
}

impl Token {
    fn accepts(&self, character: char) -> bool {
        match self {
            Self::AnyChar => true,
            Self::Literal(literal) => *literal == character,
            Self::Class { negated, items } => {
                items
                    .iter()
                    .any(|(low, high)| (*low..=*high).contains(&character))
                    != *negated
            }
            Self::Star | Self::Never => false,
        }
    }
}

fn escaped(chunk: &[char]) -> String {
    chunk
        .iter()
        .flat_map(|character| match character {
            '\\' => vec!['\\', '\\'],
            '-' => vec!['\\', '-'],
            other => vec![*other],
        })
        .collect()
}

fn class_text(pattern: &[char], start: usize, end: usize) -> String {
    let stuff = pattern.get(start..end).unwrap_or_default();
    if !stuff.contains(&'-') {
        return stuff
            .iter()
            .flat_map(|character| match character {
                '\\' => vec!['\\', '\\'],
                other => vec![*other],
            })
            .collect();
    }
    let mut chunks: Vec<Vec<char>> = Vec::new();
    let mut from = start;
    let mut search = if pattern.get(start) == Some(&'!') {
        start + 2
    } else {
        start + 1
    };
    while let Some(hyphen) = (search..end).find(|index| pattern.get(*index) == Some(&'-')) {
        chunks.push(pattern.get(from..hyphen).unwrap_or_default().to_vec());
        from = hyphen + 1;
        search = hyphen + 3;
    }
    let last = pattern.get(from..end).unwrap_or_default().to_vec();
    if last.is_empty() {
        if let Some(previous) = chunks.last_mut() {
            previous.push('-');
        }
    } else {
        chunks.push(last);
    }
    for index in (1..chunks.len()).rev() {
        let descending = match (
            chunks.get(index - 1).and_then(|chunk| chunk.last()),
            chunks.get(index).and_then(|chunk| chunk.first()),
        ) {
            (Some(end), Some(start)) => end > start,
            (_, _) => false,
        };
        if descending {
            let following: Vec<char> = chunks.remove(index).into_iter().skip(1).collect();
            if let Some(previous) = chunks.get_mut(index - 1) {
                previous.pop();
                previous.extend(following);
            }
        }
    }
    chunks
        .iter()
        .map(|chunk| escaped(chunk))
        .collect::<Vec<_>>()
        .join("-")
}

fn class_items(text: &[char]) -> Option<Vec<(char, char)>> {
    let mut items = Vec::new();
    let mut index = 0;
    let read = |index: &mut usize| -> Option<char> {
        let character = *text.get(*index)?;
        *index += 1;
        if character == '\\' {
            let escaped = *text.get(*index)?;
            *index += 1;
            return Some(escaped);
        }
        Some(character)
    };
    while index < text.len() {
        let low = read(&mut index)?;
        if text.get(index) == Some(&'-') && index + 1 < text.len() {
            index += 1;
            let high = read(&mut index)?;
            if high < low {
                return None;
            }
            items.push((low, high));
        } else {
            items.push((low, low));
        }
    }
    Some(items)
}

fn class(pattern: &[char], start: usize, end: usize) -> Token {
    let text: Vec<char> = class_text(pattern, start, end).chars().collect();
    match text.as_slice() {
        [] => Token::Never,
        ['!'] => Token::AnyChar,
        ['!', rest @ ..] => class_items(rest).map_or(Token::Never, |items| Token::Class {
            negated: true,
            items,
        }),
        all => class_items(all).map_or(Token::Never, |items| Token::Class {
            negated: false,
            items,
        }),
    }
}

fn tokens(pattern: &str) -> Vec<Token> {
    let pattern: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    while let Some(character) = pattern.get(index).copied() {
        index += 1;
        match character {
            '*' => {
                if tokens.last() != Some(&Token::Star) {
                    tokens.push(Token::Star);
                }
            }
            '?' => tokens.push(Token::AnyChar),
            '[' => {
                let mut end = index;
                if pattern.get(end) == Some(&'!') {
                    end += 1;
                }
                if pattern.get(end) == Some(&']') {
                    end += 1;
                }
                while pattern.get(end).is_some_and(|item| *item != ']') {
                    end += 1;
                }
                if end >= pattern.len() {
                    tokens.push(Token::Literal('['));
                } else {
                    tokens.push(class(&pattern, index, end));
                    index = end + 1;
                }
            }
            other => tokens.push(Token::Literal(other)),
        }
    }
    tokens
}

pub fn fnmatchcase(name: &str, pattern: &str) -> bool {
    let tokens = tokens(pattern);
    let name: Vec<char> = name.chars().collect();
    let (mut token, mut position) = (0, 0);
    let mut resume: Option<(usize, usize)> = None;
    while position < name.len() {
        match tokens.get(token) {
            Some(Token::Star) => {
                resume = Some((token, position));
                token += 1;
            }
            Some(single) if name.get(position).is_some_and(|item| single.accepts(*item)) => {
                token += 1;
                position += 1;
            }
            Some(_) | None => {
                let Some((star, from)) = resume else {
                    return false;
                };
                resume = Some((star, from + 1));
                token = star + 1;
                position = from + 1;
            }
        }
    }
    tokens
        .get(token..)
        .unwrap_or_default()
        .iter()
        .all(|rest| *rest == Token::Star)
}
