use std::collections::HashSet;
use std::path::Path;

use super::failure::{LaunchError, LaunchFailureCause};
use super::json::{array, loaded_object, python_equals_integer, string};
use super::platform::Platform;

const APP_SECTION: &str = "App";
const DEFAULT_SECTION: &str = "DEFAULT";
const VERSION: &str = "version";
const BUILD_ID: &str = "buildid";
const COMMENT_PREFIXES: [char; 2] = ['#', ';'];
const DELIMITERS: [char; 2] = ['=', ':'];
const PATCH_MANIFEST_FORMAT: i64 = 1;
const TAG_PREFIX: &str = "FIREFOX_";
const TAG_SUFFIX: &str = "_RELEASE";
const ESR_SUFFIX: &str = "esr";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReleaseLine {
    Rapid,
    Esr,
}

impl ReleaseLine {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rapid => "rapid",
            Self::Esr => "esr",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "rapid" => Some(Self::Rapid),
            "esr" => Some(Self::Esr),
            _ => None,
        }
    }
}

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

pub fn check_patched_build(
    app: &Path,
    release: &Release,
    line: ReleaseLine,
    platform: Platform,
) -> Result<(), LaunchError> {
    let manifest = loaded_object(std::fs::read(platform.patch_manifest(app))).map_err(|_| {
        LaunchError::check(
            LaunchFailureCause::PatchManifestMismatch,
            &format!(
                "the patched build at {} carries no readable patch manifest",
                app.display()
            ),
        )
    })?;
    let expected_version = parse_version(&release.version);
    let matches_manifest = manifest
        .get("format")
        .is_some_and(|format| python_equals_integer(format, PATCH_MANIFEST_FORMAT))
        && manifest.get("patches").and_then(array).is_some()
        && manifest
            .get("tag")
            .and_then(string)
            .and_then(|tag| tag.to_utf8())
            .and_then(|tag| parse_tag(&tag))
            .is_some_and(|(version, tag_line)| {
                expected_version.as_ref() == Some(&version) && tag_line == line
            });
    if matches_manifest {
        Ok(())
    } else {
        Err(LaunchError::check(
            LaunchFailureCause::PatchManifestMismatch,
            &format!(
                "the patch manifest at {} does not describe Firefox {} on the {} line",
                app.display(),
                release.version,
                line.as_str()
            ),
        ))
    }
}

fn parse_version(text: &str) -> Option<Vec<String>> {
    let stripped = strip(text);
    let numbers = stripped.strip_suffix(ESR_SUFFIX).unwrap_or(stripped);
    let mut parts: Vec<String> = numbers
        .split('.')
        .map(|part| {
            if !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()) {
                let significant = part.trim_start_matches('0');
                Some(if significant.is_empty() {
                    "0".to_owned()
                } else {
                    significant.to_owned()
                })
            } else {
                None
            }
        })
        .collect::<Option<_>>()?;
    while parts.len() > 1 && parts.last().is_some_and(|part| part == "0") {
        parts.pop();
    }
    Some(parts)
}

fn parse_tag(tag: &str) -> Option<(Vec<String>, ReleaseLine)> {
    let body = tag.strip_prefix(TAG_PREFIX)?.strip_suffix(TAG_SUFFIX)?;
    let (numbers, line) = match body.strip_suffix(ESR_SUFFIX) {
        Some(numbers) => (numbers, ReleaseLine::Esr),
        None => (body, ReleaseLine::Rapid),
    };
    if numbers.is_empty()
        || !numbers
            .split('_')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    Some((parse_version(&numbers.replace('_', "."))?, line))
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

#[cfg(test)]
mod tests {
    use super::{Release, ReleaseLine, check_patched_build, parse_tag, parse_version};
    use crate::launch::{LaunchFailureCause, Platform, classify_launch_failure};

    #[test]
    fn release_tags_and_versions_compare_with_trailing_zeros_dropped() {
        assert_eq!(
            parse_tag("FIREFOX_159_0_RELEASE"),
            Some((vec!["159".to_owned()], ReleaseLine::Rapid))
        );
        assert_eq!(
            parse_tag("FIREFOX_140_2_0esr_RELEASE"),
            Some((vec!["140".to_owned(), "2".to_owned()], ReleaseLine::Esr))
        );
        assert_eq!(parse_version("159.0.0"), Some(vec!["159".to_owned()]));
        assert_eq!(
            parse_version("140.2.0esr"),
            Some(vec!["140".to_owned(), "2".to_owned()])
        );
        assert_eq!(parse_tag("FIREFOX_160_0b1_RELEASE"), None);
    }

    #[test]
    fn patched_build_check_verifies_the_manifest_and_line() {
        let root =
            std::env::temp_dir().join(format!("betake-patched-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let release = Release {
            version: "160.0".to_owned(),
            build_id: "20261101000000".to_owned(),
        };
        let manifest = Platform::Linux.patch_manifest(&root);
        std::fs::write(
            &manifest,
            r#"{"format": 1, "tag": "FIREFOX_160_0_RELEASE", "patches": []}"#,
        )
        .unwrap();

        assert!(check_patched_build(&root, &release, ReleaseLine::Rapid, Platform::Linux).is_ok());
        let wrong_line =
            check_patched_build(&root, &release, ReleaseLine::Esr, Platform::Linux).unwrap_err();
        assert_eq!(
            LaunchFailureCause::PatchManifestMismatch,
            classify_launch_failure(&wrong_line)
        );
        std::fs::write(&manifest, "{not json").unwrap();
        let unreadable =
            check_patched_build(&root, &release, ReleaseLine::Rapid, Platform::Linux).unwrap_err();
        assert_eq!(
            LaunchFailureCause::PatchManifestMismatch,
            classify_launch_failure(&unreadable)
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
