use std::fs::{self, DirBuilder, File, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;

use super::addons::remove_what_it_can;
use super::install::is_file_itself;
use super::python_json::{Json, loads};
use super::python_text::{read_text, split_lines, strip};

const PREFS_FILE: &str = "prefs.js";
const PREF_OPEN: &str = "user_pref(\"";
const PREF_SEPARATOR: &str = ", ";
const PREF_CLOSE: &str = ");";
const PLUGIN_VERSION_LENGTH: usize = 64;
const PLUGIN_PREF_SUFFIXES: [&str; 6] = [
    "version",
    "abi",
    "hashValue",
    "lastUpdate",
    "lastDownload",
    "lastInstallStart",
];
const MANAGER_PREFS: [&str; 2] = ["media.gmp-manager.lastCheck", "media.gmp-manager.buildID"];
const DIRECTORY_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

struct MediaPlugin {
    plugin_id: &'static str,
    files: [&'static str; 2],
}

impl MediaPlugin {
    fn pref(&self, suffix: &str) -> String {
        format!("media.{}.{suffix}", self.plugin_id)
    }
}

const OPENH264: MediaPlugin = MediaPlugin {
    plugin_id: "gmp-gmpopenh264",
    files: ["libgmpopenh264.dylib", "gmpopenh264.info"],
};
const MEDIA_PLUGINS: [MediaPlugin; 1] = [OPENH264];

struct PrefLine<'a> {
    name: &'a str,
    value: &'a str,
}

fn pref_line(line: &str) -> Option<PrefLine<'_>> {
    let (name, rest) = line.strip_prefix(PREF_OPEN)?.split_once('"')?;
    let value = rest
        .strip_prefix(PREF_SEPARATOR)?
        .strip_suffix(PREF_CLOSE)?;
    (!name.is_empty() && !name.contains('\\')).then_some(PrefLine { name, value })
}

fn read_pref_lines(profile: &Path) -> Vec<(String, String)> {
    let Some(text) = fs::read(profile.join(PREFS_FILE)).ok().and_then(read_text) else {
        return Vec::new();
    };
    let mut lines: Vec<(String, String)> = Vec::new();
    for line in split_lines(&text) {
        if let Some(found) = pref_line(strip(line)) {
            match lines.iter_mut().find(|(name, _)| name == found.name) {
                Some((_, kept)) => *kept = line.to_owned(),
                None => lines.push((found.name.to_owned(), line.to_owned())),
            }
        }
    }
    lines
}

fn line_of<'a>(lines: &'a [(String, String)], name: &str) -> Option<&'a str> {
    lines
        .iter()
        .find_map(|(found, line)| (found == name).then_some(line.as_str()))
}

fn recorded_version(plugin: &MediaPlugin, lines: &[(String, String)]) -> Option<String> {
    let line = line_of(lines, &plugin.pref("version"))?;
    let version = match loads(pref_line(strip(line))?.value) {
        Ok(version @ Json::Text(_)) => version.as_text()?,
        Ok(Json::Null | Json::Bool(_) | Json::Integer(_) | Json::Float(_))
        | Ok(Json::List(_) | Json::Dict(_))
        | Err(_) => return None,
    };
    let mut characters = version.bytes();
    let named = characters
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && characters
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        && version.len() <= PLUGIN_VERSION_LENGTH;
    named.then_some(version)
}

fn copy_plugin(plugin: &MediaPlugin, version: &str, source: &Path, target: &Path) -> bool {
    let installed = source.join(plugin.plugin_id).join(version);
    if !plugin
        .files
        .iter()
        .all(|name| is_file_itself(&installed.join(name)))
    {
        return false;
    }
    let plugin_dir = target.join(plugin.plugin_id);
    let copied = plugin_dir.join(version);
    let copy = || -> io::Result<()> {
        DirBuilder::new().mode(DIRECTORY_MODE).create(&plugin_dir)?;
        DirBuilder::new().mode(DIRECTORY_MODE).create(&copied)?;
        for name in plugin.files {
            let to = copied.join(name);
            io::copy(
                &mut File::open(installed.join(name))?,
                &mut File::create(&to)?,
            )?;
            fs::set_permissions(&to, Permissions::from_mode(FILE_MODE))?;
        }
        Ok(())
    };
    let carried = copy().is_ok();
    if !carried {
        remove_what_it_can(&plugin_dir);
    }
    carried
}

pub fn carry_media_plugins(source: &Path, target: &Path) -> Vec<&'static str> {
    let lines = read_pref_lines(source);
    let mut carried = Vec::new();
    let mut prefs = String::new();
    let mut keep = |name: &str| {
        if let Some(line) = line_of(&lines, name) {
            prefs.push_str(line);
            prefs.push('\n');
        }
    };
    for plugin in &MEDIA_PLUGINS {
        let copied = recorded_version(plugin, &lines)
            .is_some_and(|version| copy_plugin(plugin, &version, source, target));
        if !copied {
            continue;
        }
        carried.push(plugin.plugin_id);
        for suffix in PLUGIN_PREF_SUFFIXES {
            keep(&plugin.pref(suffix));
        }
    }
    if carried.is_empty() {
        return carried;
    }
    for name in MANAGER_PREFS {
        keep(name);
    }
    let prefs_file = target.join(PREFS_FILE);
    let written = fs::write(&prefs_file, prefs)
        .and_then(|()| fs::set_permissions(&prefs_file, Permissions::from_mode(FILE_MODE)));
    if written.is_err() {
        let _ = fs::remove_file(&prefs_file);
        for plugin_id in &carried {
            remove_what_it_can(&target.join(plugin_id));
        }
        carried.clear();
    }
    carried
}
