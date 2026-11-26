use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use rustix::fs::Mode;

use crate::extension;

use super::addons::{Addon, install_addons, installed_addons};
use super::error::{At, PrepareError, ensure_directory, ensure_directory_in};
use super::install::{app_copy, launch_install, prepare_launch_install, write_if_changed};
use super::installation::PreparedInstallation;
use super::platform::Platform;
use super::policies::Policies;
use super::private_files::PrivateFiles;
use super::python_json::{Json, dumps};

pub const EXTENSION_ID: &str = "driver@betake.invalid";
const FORMER_EXTENSION_IDS: [&str; 1] = ["driver@live-web.invalid"];
const EXTENSIONS_DIRECTORY: &str = "extensions";
const ARCHIVE_SUFFIX: &str = ".xpi";
const HOME_DIRECTORIES: [&str; 3] = ["tmp", "Documents", "Downloads"];
const USER_PREFS_FILE: &str = "user.js";
const OWNER_ONLY_FILE: Mode = Mode::RUSR.union(Mode::WUSR);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pref {
    Bool(bool),
    Integer(i64),
    Text(String),
}

#[derive(Debug, Clone, Copy)]
pub struct ProfileLayout<'a> {
    pub browser_home: &'a Path,
    pub app_copy_home: Option<&'a Path>,
    pub app: &'a Path,
    pub platform: Platform,
    pub addons: &'a [Addon],
    pub phishing_list: Option<&'a Path>,
}

#[derive(Debug, Clone, Copy)]
pub struct LaunchFiles<'a> {
    pub prefs: &'a [(String, Pref)],
    pub policies: &'a Policies,
}

pub fn experiment_path(profile: &Path) -> PathBuf {
    profile
        .join(EXTENSIONS_DIRECTORY)
        .join(archive_name(EXTENSION_ID))
}

pub fn user_js(prefs: &[(String, Pref)]) -> String {
    prefs
        .iter()
        .map(|(name, value)| {
            let value = match value {
                Pref::Bool(value) => Json::Bool(*value),
                Pref::Integer(value) => Json::Integer(value.to_string()),
                Pref::Text(value) => Json::text(value),
            };
            format!(
                "user_pref({}, {});\n",
                dumps(&Json::text(name)),
                dumps(&value)
            )
        })
        .collect()
}

pub fn prepare_profile<F: PrivateFiles>(
    files: &F,
    installation: PreparedInstallation,
    layout: &ProfileLayout<'_>,
    launch: &LaunchFiles<'_>,
) -> Result<PathBuf, PrepareError> {
    let profile = installation.into_profile();
    let home = ensure_directory(files, layout.browser_home)?;
    for name in HOME_DIRECTORIES {
        ensure_directory_in(files, &home, OsStr::new(name))?;
    }
    let extensions = ensure_directory_in(files, &profile, OsStr::new(EXTENSIONS_DIRECTORY))?;
    for former in FORMER_EXTENSION_IDS {
        let name = archive_name(former);
        extensions.remove_file(&name).at(&extensions.join(&name))?;
    }
    write_if_changed(
        &extensions,
        &archive_name(EXTENSION_ID),
        &extension::archive(),
        OWNER_ONLY_FILE,
    )?;
    let installed = installed_addons(files, layout.addons, layout.phishing_list, &home)?;
    install_addons(files, &profile, &installed)?;
    write_if_changed(
        &profile,
        OsStr::new(USER_PREFS_FILE),
        user_js(launch.prefs).as_bytes(),
        OWNER_ONLY_FILE,
    )?;
    prepare_launch_install(
        files,
        layout.app,
        &launch_install(layout.browser_home),
        launch.policies,
        layout.platform,
        Some(&app_copy(
            layout.app_copy_home.unwrap_or(layout.browser_home),
        )),
    )
}

fn archive_name(id: &str) -> OsString {
    OsString::from(format!("{id}{ARCHIVE_SUFFIX}"))
}

#[cfg(test)]
mod tests {
    use super::{Pref, user_js};

    #[test]
    fn each_pref_is_a_line_firefox_reads() {
        let prefs = [
            ("a.b".to_owned(), Pref::Bool(false)),
            ("c".to_owned(), Pref::Integer(-1)),
            ("d\"é".to_owned(), Pref::Text("x\\😀".to_owned())),
        ];
        assert_eq!(
            "user_pref(\"a.b\", false);\nuser_pref(\"c\", -1);\n\
             user_pref(\"d\\\"\\u00e9\", \"x\\\\\\ud83d\\ude00\");\n",
            user_js(&prefs)
        );
    }
}
