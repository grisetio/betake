use std::collections::HashSet;
use std::path::Path;

use super::failure::LaunchError;
use super::platform::Platform;

const APP_SECTION: &str = "App";
const DEFAULT_SECTION: &str = "DEFAULT";
const VERSION: &str = "version";
const BUILD_ID: &str = "buildid";
const COMMENT_PREFIXES: [char; 2] = ['#', ';'];
const DELIMITERS: [char; 2] = ['=', ':'];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Release {
    pub version: String,
    pub build_id: String,
}

pub fn read_release(app: &Path, platform: Platform) -> Result<Release, LaunchError> {
    let unreadable = || format!("the Firefox release at {} cannot be read", app.display());
    let content = std::fs::read(platform.application_ini(app))
        .map_err(|error| LaunchError::failed_by(unreadable(), error))?;
    String::from_utf8(content)
        .ok()
        .and_then(|text| parse_release(&text))
        .ok_or_else(|| LaunchError::failed(unreadable()))
}

fn parse_release(text: &str) -> Option<Release> {
    let ini = Ini::parse(text)?;
    Some(Release {
        version: ini.get(APP_SECTION, VERSION)?,
        build_id: ini.get(APP_SECTION, BUILD_ID)?,
    })
}

fn is_python_space(character: char) -> bool {
    character.is_whitespace() || ('\x1c'..='\x1f').contains(&character)
}

fn strip(text: &str) -> &str {
    text.trim_matches(is_python_space)
}

type Options = Vec<(String, Vec<String>)>;

#[derive(Default)]
struct Ini {
    sections: Vec<(String, Options)>,
    defaults: Options,
}

#[derive(Clone, Copy)]
enum Cursor {
    Defaults,
    Section(usize),
}

impl Ini {
    fn parse(text: &str) -> Option<Self> {
        let mut ini = Self::default();
        let mut cursor: Option<Cursor> = None;
        let mut section_name = String::new();
        let mut option: Option<usize> = None;
        let mut indent = 0;
        let mut added: HashSet<(String, Option<String>)> = HashSet::new();
        let unified = text.replace("\r\n", "\n").replace('\r', "\n");
        for line in unified.split('\n') {
            let stripped = strip(line);
            let comment = stripped.starts_with(COMMENT_PREFIXES);
            let value = if comment { "" } else { stripped };
            if value.is_empty() {
                if let (false, Some(cursor), Some(option)) = (comment, cursor, option) {
                    ini.values(cursor, option)?.push(String::new());
                }
                continue;
            }
            let line_indent = line
                .chars()
                .take_while(|character| is_python_space(*character))
                .count();
            if let (Some(cursor), Some(option), true) = (cursor, option, line_indent > indent) {
                ini.values(cursor, option)?.push(value.to_owned());
                continue;
            }
            indent = line_indent;
            if let Some(header) = section_header(value) {
                section_name = header.to_owned();
                cursor = Some(if header == DEFAULT_SECTION {
                    Cursor::Defaults
                } else if added.insert((section_name.clone(), None)) {
                    ini.sections.push((section_name.clone(), Options::new()));
                    Cursor::Section(ini.sections.len() - 1)
                } else {
                    return None;
                });
                option = None;
                continue;
            }
            let (name, assigned) = value.split_once(DELIMITERS)?;
            let name = name.trim_end_matches(is_python_space).to_lowercase();
            if name.is_empty() || !added.insert((section_name.clone(), Some(name.clone()))) {
                return None;
            }
            let options = ini.options(cursor?);
            let assigned = vec![strip(assigned).to_owned()];
            option = Some(match options.iter().position(|(known, _)| *known == name) {
                Some(position) => {
                    options.get_mut(position)?.1 = assigned;
                    position
                }
                None => {
                    options.push((name, assigned));
                    options.len() - 1
                }
            });
        }
        Some(ini)
    }

    fn options(&mut self, cursor: Cursor) -> &mut Options {
        match cursor {
            Cursor::Defaults => &mut self.defaults,
            Cursor::Section(index) => match self.sections.get_mut(index) {
                Some((_, options)) => options,
                None => &mut self.defaults,
            },
        }
    }

    fn values(&mut self, cursor: Cursor, option: usize) -> Option<&mut Vec<String>> {
        self.options(cursor)
            .get_mut(option)
            .map(|(_, values)| values)
    }

    fn get(&self, section: &str, option: &str) -> Option<String> {
        let (_, options) = self.sections.iter().find(|(name, _)| name == section)?;
        [options, &self.defaults]
            .into_iter()
            .flat_map(|options| options.iter())
            .find(|(name, _)| name == option)
            .map(|(_, values)| {
                values
                    .join("\n")
                    .trim_end_matches(is_python_space)
                    .to_owned()
            })
    }
}

fn section_header(value: &str) -> Option<&str> {
    let (header, _) = value.strip_prefix('[')?.rsplit_once(']')?;
    (!header.is_empty()).then_some(header)
}
