#[derive(Debug, Default)]
pub struct Table {
    pub header: String,
    pub repeated: bool,
    pub keys: Vec<(String, String)>,
}

impl Table {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.keys
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.keys.iter().map(|(name, _)| name.as_str())
    }
}

fn unquoted(text: &str) -> String {
    let text = text.trim();
    text.strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            text.strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        })
        .unwrap_or(text)
        .to_owned()
}

fn depth_change(line: &str) -> i32 {
    let mut depth = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for character in line.chars() {
        match quote {
            Some(open) => {
                if escaped {
                    escaped = false;
                } else if character == '\\' && open == '"' {
                    escaped = true;
                } else if character == open {
                    quote = None;
                }
            }
            None => match character {
                '"' | '\'' => quote = Some(character),
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                '#' => break,
                _ => {}
            },
        }
    }
    depth
}

pub fn tables(text: &str) -> Vec<Table> {
    let mut found = vec![Table::default()];
    let mut depth = 0;
    for line in text.lines() {
        if depth > 0 {
            depth += depth_change(line);
            continue;
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(header) = line
            .strip_prefix("[[")
            .and_then(|rest| rest.split_once("]]"))
        {
            found.push(Table {
                header: unquoted(header.0),
                repeated: true,
                keys: Vec::new(),
            });
        } else if let Some(header) = line.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
            found.push(Table {
                header: unquoted(header.0),
                repeated: false,
                keys: Vec::new(),
            });
        } else if let Some((key, value)) = line.split_once('=') {
            depth = depth_change(value);
            if let Some(table) = found.last_mut() {
                table.keys.push((unquoted(key), unquoted(value)));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::tables;

    #[test]
    fn tables_name_their_keys() {
        let found = tables(
            "[package]\nname = \"demo\"\n\n[[bin]]\nname = \"demo-cli\"\npath = \"src/main.rs\"\n\n\
             [project.optional-dependencies]\nviewer = [\n    \"playwright==1\",\n]\n\"quoted\" = []\n",
        );
        assert_eq!(Some("demo"), found[1].get("name"));
        assert!(found[2].repeated);
        assert_eq!(Some("demo-cli"), found[2].get("name"));
        assert_eq!(
            vec!["viewer", "quoted"],
            found[3].names().collect::<Vec<_>>()
        );
    }
}
