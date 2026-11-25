use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use betake_firefox::preparation::{
    Addon, AddonId, LaunchFiles, Platform, Pref, PrepareError, PrivateFiles, ProfileLayout, Scratch,
    carry_media_plugins, policies_document, prepare_profile,
};
use serde_json::{Value, json};

pub const ROOT: &str = "{root}";
const OWNER_ONLY_DIRECTORY: u32 = 0o700;
const OWNER_ONLY_FILE: u32 = 0o600;

#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    #[error("protected path is not a directory: {}", .0.display())]
    NotADirectory(PathBuf),
    #[error("protected directory must have mode 0700: {}", .0.display())]
    NotOwnerOnly(PathBuf),
    #[error(transparent)]
    Io(#[from] io::Error),
}

pub struct OwnerOnlyFiles;

fn make_directory(path: &Path) -> io::Result<()> {
    let make = || DirBuilder::new().mode(OWNER_ONLY_DIRECTORY).create(path);
    let made = match make() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            make()
        }
        made => made,
    };
    match made {
        Err(_) if path.is_dir() => Ok(()),
        made => made,
    }
}

impl PrivateFiles for OwnerOnlyFiles {
    type Error = Refusal;

    fn ensure_directory(&self, path: &Path) -> Result<(), Refusal> {
        make_directory(path)?;
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(Refusal::NotADirectory(path.to_path_buf()));
        }
        fs::set_permissions(path, Permissions::from_mode(OWNER_ONLY_DIRECTORY))?;
        let found = fs::symlink_metadata(path)?;
        if !found.is_dir() || found.permissions().mode() & 0o7777 != OWNER_ONLY_DIRECTORY {
            return Err(Refusal::NotOwnerOnly(path.to_path_buf()));
        }
        Ok(())
    }

    fn replace_file(&self, path: &Path, payload: &[u8]) -> Result<(), Refusal> {
        let parent = path.parent().unwrap_or(Path::new("."));
        self.ensure_directory(parent)?;
        let mut name = std::ffi::OsString::from(".");
        name.push(path.file_name().unwrap_or_default());
        name.push(".rust.tmp");
        let staged = parent.join(name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(OWNER_ONLY_FILE)
            .open(&staged)?;
        let written = file
            .set_permissions(Permissions::from_mode(OWNER_ONLY_FILE))
            .and_then(|()| file.write_all(payload))
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&staged, path));
        if written.is_err() {
            let _ = fs::remove_file(&staged);
        }
        Ok(written?)
    }
}

fn python_class(error: &io::Error) -> &'static str {
    let kind = error.kind();
    if kind == io::ErrorKind::PermissionDenied {
        "PermissionError"
    } else if kind == io::ErrorKind::NotFound {
        "FileNotFoundError"
    } else if kind == io::ErrorKind::AlreadyExists {
        "FileExistsError"
    } else if kind == io::ErrorKind::NotADirectory {
        "NotADirectoryError"
    } else if kind == io::ErrorKind::IsADirectory {
        "IsADirectoryError"
    } else {
        "OSError"
    }
}

fn rooted(root: &Path, text: &str) -> String {
    text.replace(&root.display().to_string(), ROOT)
}

fn failure(root: &Path, error: &PrepareError) -> Value {
    if error.refuses_the_launch_as_a_crash() {
        return json!({"refused": rooted(root, &error.to_string())});
    }
    if let PrepareError::Io { source, .. } = error {
        return json!({"os_error": python_class(source)});
    }
    if let PrepareError::PrivateFiles(refusal) = error {
        if let Some(Refusal::Io(source)) = refusal.downcast_ref() {
            return json!({"os_error": python_class(source)});
        }
        return json!({"unsafe": rooted(root, &refusal.to_string())});
    }
    json!({"error": rooted(root, &error.to_string())})
}

fn text<'a>(asked: &'a Value, key: &str) -> Result<&'a str, String> {
    asked[key]
        .as_str()
        .ok_or_else(|| format!("{key} is not text in {asked}"))
}

fn optional_path(root: &Path, asked: &Value, key: &str) -> Option<PathBuf> {
    asked[key].as_str().map(|name| root.join(name))
}

fn pairs<'a>(asked: &'a Value, key: &str) -> Result<Vec<(&'a str, &'a Value)>, String> {
    let malformed = || format!("{key} is not a list of pairs in {asked}");
    asked[key]
        .as_array()
        .ok_or_else(malformed)?
        .iter()
        .map(|pair| Some((pair.get(0)?.as_str()?, pair.get(1)?)))
        .collect::<Option<_>>()
        .ok_or_else(malformed)
}

fn pref(value: &Value) -> Result<Pref, String> {
    if let Some(value) = value.as_bool() {
        Ok(Pref::Bool(value))
    } else if let Some(value) = value.as_i64() {
        Ok(Pref::Integer(value))
    } else if let Some(value) = value.as_str() {
        Ok(Pref::Text(value.to_owned()))
    } else {
        Err(format!("{value} is not a pref value"))
    }
}

pub fn prefs(asked: &Value) -> Result<Vec<(String, Pref)>, String> {
    pairs(asked, "prefs")?
        .into_iter()
        .map(|(name, value)| Ok((name.to_owned(), pref(value)?)))
        .collect()
}

pub fn texts(listed: &Value) -> Result<Vec<&str>, String> {
    listed
        .as_array()
        .and_then(|listed| listed.iter().map(Value::as_str).collect())
        .ok_or_else(|| format!("{listed} is not a list of texts"))
}

fn prepare(root: &Path, asked: &Value) -> Result<Value, String> {
    let platform = match text(asked, "platform")? {
        "macos" => Platform::Macos,
        "linux" => Platform::Linux,
        other => return Err(format!("{other} is not a platform")),
    };
    let addons: Vec<Addon> = pairs(asked, "addons")?
        .into_iter()
        .map(|(id, directory)| {
            Ok(Addon {
                id: AddonId::new(id).map_err(|error| error.to_string())?,
                directory: root.join(directory.as_str().ok_or("an add-on without a directory")?),
            })
        })
        .collect::<Result<_, String>>()?;
    let policies = policies_document(&texts(&asked["policy_arguments"])?)
        .map_err(|error| error.to_string())?;
    let (profile, home, app) = (
        root.join(text(asked, "profile")?),
        root.join(text(asked, "home")?),
        root.join(text(asked, "app")?),
    );
    let app_copy_home = optional_path(root, asked, "app_copy_home");
    let phishing_list = optional_path(root, asked, "phishing_list");
    let prepared = prepare_profile(
        &OwnerOnlyFiles,
        &ProfileLayout {
            profile: &profile,
            browser_home: &home,
            app_copy_home: app_copy_home.as_deref(),
            app: &app,
            platform,
            addons: &addons,
            phishing_list: phishing_list.as_deref(),
        },
        &LaunchFiles {
            prefs: &prefs(asked)?,
            policies: &policies,
        },
    );
    Ok(match prepared {
        Ok(executable) => {
            let executable = executable.strip_prefix(root).unwrap_or(&executable);
            json!({"executable": executable.display().to_string()})
        }
        Err(error) => failure(root, &error),
    })
}

fn remove_scratch(path: PathBuf) {
    let scratch = Scratch::at(path);
    if let Some(arguments) = scratch.access_list_reset(Platform::current())
        && let Some((program, arguments)) = arguments.split_first()
    {
        let _ = Command::new(program).args(arguments).output();
    }
    scratch.remove();
}

pub fn run_step(root: &Path, step: &Value) -> Result<Value, String> {
    if let Some(asked) = step.get("prepare") {
        prepare(root, asked)
    } else if let Some(asked) = step.get("carry") {
        let carried = carry_media_plugins(
            &root.join(text(asked, "source")?),
            &root.join(text(asked, "target")?),
        );
        Ok(json!({"carried": carried}))
    } else if let Some(name) = step.get("remove_scratch").and_then(Value::as_str) {
        remove_scratch(root.join(name));
        Ok(json!({}))
    } else {
        Err(format!("{step} is not a step"))
    }
}
