#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Class,
    Function,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    pub kind: Kind,
    pub name: String,
    pub bases: Vec<String>,
    pub body: Vec<Definition>,
}

#[derive(Default)]
struct Scanner {
    depth: i32,
    triple: Option<char>,
}

impl Scanner {
    fn open(&self) -> bool {
        self.depth > 0 || self.triple.is_some()
    }

    fn read(&mut self, line: &str) -> bool {
        let characters: Vec<char> = line.chars().collect();
        let mut index = 0;
        let mut single: Option<char> = None;
        while let Some(&character) = characters.get(index) {
            index += 1;
            if let Some(quote) = self.triple {
                if character == '\\' {
                    index += 1;
                } else if character == quote
                    && characters.get(index..index + 2) == Some(&[quote, quote])
                {
                    self.triple = None;
                    index += 2;
                }
                continue;
            }
            if let Some(quote) = single {
                if character == '\\' {
                    index += 1;
                } else if character == quote {
                    single = None;
                }
                continue;
            }
            match character {
                '#' => return false,
                '"' | '\'' => {
                    if characters.get(index..index + 2) == Some(&[character, character]) {
                        self.triple = Some(character);
                        index += 2;
                    } else {
                        single = Some(character);
                    }
                }
                '(' | '[' | '{' => self.depth += 1,
                ')' | ']' | '}' => self.depth -= 1,
                '\\' if index == characters.len() => return true,
                _ => {}
            }
        }
        false
    }
}

fn indent(line: &str) -> usize {
    let mut width = 0;
    for character in line.chars() {
        match character {
            ' ' => width += 1,
            '\t' => width = (width / 8 + 1) * 8,
            '\u{c}' => width = 0,
            _ => break,
        }
    }
    width
}

fn logical_lines(source: &str) -> Vec<(usize, String)> {
    let mut found: Vec<(usize, String)> = Vec::new();
    let mut scanner = Scanner::default();
    let mut continued = false;
    for line in source.lines() {
        if scanner.open() || continued {
            if let Some((_, text)) = found.last_mut() {
                text.push(' ');
                text.push_str(line.trim());
            }
        } else {
            let text = line.trim();
            if text.is_empty() || text.starts_with('#') {
                continue;
            }
            found.push((indent(line), text.to_owned()));
        }
        continued = scanner.read(line);
    }
    found
}

fn identifier(text: &str) -> &str {
    let end = text
        .find(|character: char| !(character.is_alphanumeric() || character == '_'))
        .unwrap_or(text.len());
    text.get(..end).unwrap_or("")
}

fn bases(text: &str) -> Vec<String> {
    let Some(inside) = text.trim_start().strip_prefix('(') else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut depth = 0;
    let mut current = String::new();
    for character in inside.chars() {
        match character {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth > 0 => depth -= 1,
            ')' => break,
            ',' if depth == 0 => {
                found.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(character);
    }
    found.push(current);
    found
        .into_iter()
        .map(|base| base.trim().to_owned())
        .filter(|base| {
            !base.is_empty()
                && identifier(base) == base
                && !base.starts_with(|c: char| c.is_ascii_digit())
        })
        .collect()
}

fn header(text: &str) -> Option<Definition> {
    let (kind, rest) = if let Some(rest) = text.strip_prefix("class ") {
        (Kind::Class, rest)
    } else {
        let rest = text.strip_prefix("async ").map_or(text, str::trim_start);
        (Kind::Function, rest.strip_prefix("def ")?)
    };
    let rest = rest.trim_start();
    let name = identifier(rest);
    if name.is_empty() {
        return None;
    }
    Some(Definition {
        kind,
        name: name.to_owned(),
        bases: match kind {
            Kind::Class => bases(rest.get(name.len()..).unwrap_or("")),
            Kind::Function => Vec::new(),
        },
        body: Vec::new(),
    })
}

enum Opened {
    Definition(Definition),
    Statement,
}

fn close(stack: &mut Vec<(usize, Opened)>, module: &mut Vec<Definition>, below: usize) {
    while stack.last().is_some_and(|(width, _)| *width >= below) {
        let Some((_, opened)) = stack.pop() else {
            return;
        };
        let Opened::Definition(definition) = opened else {
            continue;
        };
        match stack.last_mut() {
            Some((_, Opened::Definition(owner))) => owner.body.push(definition),
            Some((_, Opened::Statement)) => {}
            None => module.push(definition),
        }
    }
}

pub fn module_definitions(source: &str) -> Vec<Definition> {
    let mut module = Vec::new();
    let mut stack: Vec<(usize, Opened)> = Vec::new();
    for (width, text) in logical_lines(source) {
        close(&mut stack, &mut module, width);
        let opened = header(&text).map_or(Opened::Statement, Opened::Definition);
        stack.push((width, opened));
    }
    close(&mut stack, &mut module, 0);
    module
}

#[cfg(test)]
mod tests {
    use super::{Kind, module_definitions};

    #[test]
    fn definitions_nest_by_indentation() {
        let source = "import x\n\nTEXT = \"\"\"\nclass Hidden:\n\"\"\"\n\n@decorated\nclass Base(\n    Root, other.Name, metaclass=Meta\n):\n    def test_inherited(self): ...\n\n    if flag:\n        def test_hidden(self): ...\n\n    async def test_waits(\n        self,\n    ) -> None:\n        def inner(): ...\n\nclass Tests(Base):\n    # def test_comment(self):\n    def test_one(self): ...\nVALUE = (\n)\n";
        let found = module_definitions(source);
        let names: Vec<&str> = found
            .iter()
            .map(|definition| definition.name.as_str())
            .collect();
        assert_eq!(vec!["Base", "Tests"], names);
        assert_eq!(Kind::Class, found[0].kind);
        assert_eq!(vec!["Root".to_owned()], found[0].bases);
        let members: Vec<&str> = found[0]
            .body
            .iter()
            .map(|definition| definition.name.as_str())
            .collect();
        assert_eq!(vec!["test_inherited", "test_waits"], members);
        assert_eq!(vec!["Base".to_owned()], found[1].bases);
        assert_eq!(1, found[1].body.len());
    }
}
