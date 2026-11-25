use std::ffi::OsStr;
use std::io;

use rustix::fs::Mode;

use super::directory::{Directory, PrivateDirectory};
use super::error::{At, PrepareError, create_directory_in};
use super::private_files::PrivateFiles;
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
const OWNER_ONLY_FILE: Mode = Mode::RUSR.union(Mode::WUSR);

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

fn read_pref_lines(profile: &Directory) -> Vec<(String, String)> {
    let found = profile.read_file(OsStr::new(PREFS_FILE)).ok().flatten();
    let Some(text) = found.and_then(read_text) else {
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

fn copy_plugin<F: PrivateFiles>(
    files: &F,
    plugin: &MediaPlugin,
    version: &str,
    source: &Directory,
    target: &PrivateDirectory,
) -> bool {
    let Some(payloads) = plugin_files(plugin, version, source) else {
        return false;
    };
    let plugin_name = OsStr::new(plugin.plugin_id);
    let copy = || -> Result<(), PrepareError> {
        let taken = || io::Error::from(io::ErrorKind::AlreadyExists);
        let plugin_dir = create_directory_in(files, target, plugin_name)?
            .ok_or_else(taken)
            .at(&target.join(plugin_name))?;
        let copied = create_directory_in(files, &plugin_dir, OsStr::new(version))?
            .ok_or_else(taken)
            .at(&plugin_dir.join(version))?;
        for (name, payload) in plugin.files.iter().zip(&payloads) {
            copied
                .write_new(OsStr::new(name), payload, OWNER_ONLY_FILE)
                .at(&copied.join(name))?;
        }
        Ok(())
    };
    let carried = copy().is_ok();
    if !carried {
        target.remove_what_it_can(plugin_name);
    }
    carried
}

fn plugin_files(plugin: &MediaPlugin, version: &str, source: &Directory) -> Option<Vec<Vec<u8>>> {
    let installed = source
        .open_in(OsStr::new(plugin.plugin_id))
        .and_then(|plugin_dir| plugin_dir.open_in(OsStr::new(version)))
        .ok()?;
    plugin
        .files
        .iter()
        .map(|name| installed.read_file(OsStr::new(name)).ok().flatten())
        .collect()
}

pub fn carry_media_plugins<F: PrivateFiles>(
    files: &F,
    source: &Directory,
    target: &PrivateDirectory,
) -> Vec<&'static str> {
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
            .is_some_and(|version| copy_plugin(files, plugin, &version, source, target));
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
    let prefs_file = OsStr::new(PREFS_FILE);
    if target
        .replace(prefs_file, prefs.as_bytes(), OWNER_ONLY_FILE)
        .is_err()
    {
        let _ = target.remove_file(prefs_file);
        for plugin_id in &carried {
            target.remove_what_it_can(OsStr::new(plugin_id));
        }
        carried.clear();
    }
    carried
}
