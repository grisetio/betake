use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::extension;

use super::addons::{Addon, install_addons, installed_addons};
use super::error::{At, PrepareError, ensure_directory};
use super::install::{
    app_copy, launch_install, prepare_launch_install, remove_file_if_present, replace_with_staged,
};
use super::platform::Platform;
use super::policies::Policies;
use super::private_files::PrivateFiles;
use super::python_json::{Json, dumps};

pub const EXTENSION_ID: &str = "driver@betake.invalid";
const FORMER_EXTENSION_IDS: [&str; 1] = ["driver@live-web.invalid"];
const EXTENSIONS_DIRECTORY: &str = "extensions";
const ARCHIVE_SUFFIX: &str = ".xpi";
const HOME_DIRECTORIES: [&str; 3] = ["tmp", "Documents", "Downloads"];
const ADDONS_IN_HOME: &str = "addons";
const USER_PREFS_FILE: &str = "user.js";
const OWNER_ONLY_FILE: u32 = 0o600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pref {
    Bool(bool),
    Integer(i64),
    Text(String),
}

#[derive(Debug, Clone, Copy)]
pub struct ProfileLayout<'a> {
    pub profile: &'a Path,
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
        .join(format!("{EXTENSION_ID}{ARCHIVE_SUFFIX}"))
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
    layout: &ProfileLayout<'_>,
    launch: &LaunchFiles<'_>,
) -> Result<PathBuf, PrepareError> {
    ensure_directory(files, layout.profile)?;
    ensure_directory(files, layout.browser_home)?;
    for name in HOME_DIRECTORIES {
        ensure_directory(files, &layout.browser_home.join(name))?;
    }
    let experiment = experiment_path(layout.profile);
    let extensions = layout.profile.join(EXTENSIONS_DIRECTORY);
    ensure_directory(files, &extensions)?;
    for former in FORMER_EXTENSION_IDS {
        remove_file_if_present(&extensions.join(format!("{former}{ARCHIVE_SUFFIX}")))?;
    }
    write_if_changed(&experiment, &extension::archive())?;
    let installed = installed_addons(
        files,
        layout.addons,
        layout.phishing_list,
        &layout.browser_home.join(ADDONS_IN_HOME),
    )?;
    install_addons(files, layout.profile, &installed)?;
    write_if_changed(
        &layout.profile.join(USER_PREFS_FILE),
        user_js(launch.prefs).as_bytes(),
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

fn write_if_changed(path: &Path, payload: &[u8]) -> Result<(), PrepareError> {
    match fs::read(path) {
        Ok(found) if found == payload => return Ok(()),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).at(path),
    }
    replace_with_staged(path, payload, OWNER_ONLY_FILE)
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
