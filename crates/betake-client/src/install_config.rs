use std::ffi::OsString;
use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const INSTALL_CONFIG_FORMAT: u32 = 1;
pub const DEFAULT_RELEASE_LINE: &str = "rapid";
const SOCKET_VARIABLE: &str = "BETAKE_SOCKET_PATH";
const DATA_DIR_VARIABLE: &str = "BETAKE_DATA_DIR";
const TAILNET_HELPER_VARIABLE: &str = "BETAKE_TAILNET_HELPER";
const HOME_VARIABLE: &str = "HOME";
const XDG_CONFIG_HOME_VARIABLE: &str = "XDG_CONFIG_HOME";
const DIRECTORY_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

#[derive(Debug, thiserror::Error)]
pub enum InstallConfigError {
    #[error("cannot read {}: {source}", .path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("invalid install config at {}: {source}", .path.display())]
    Parse {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("unsupported install config format {found} at {}", .path.display())]
    UnsupportedFormat { path: PathBuf, found: u32 },
    #[error("install config at {} has an empty socket_path", .path.display())]
    EmptySocketPath { path: PathBuf },
    #[error("cannot write {}: {source}", .path.display())]
    Write { path: PathBuf, source: io::Error },
    #[error("cannot encode install config: {0}")]
    Encode(#[from] serde_json::Error),
}

fn default_release_line() -> String {
    DEFAULT_RELEASE_LINE.to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallConfig {
    pub format: u32,
    pub version: String,
    pub installed_at: String,
    pub socket_path: String,
    pub data_dir: String,
    pub runtime_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firefox_dir: Option<String>,
    #[serde(default = "default_release_line")]
    pub firefox_release_line: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addon_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phishing_list: Option<String>,
    #[serde(default)]
    pub serve_view_on_loopback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet_helper: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_tag: Option<String>,
}

impl InstallConfig {
    pub fn read(path: &Path) -> Result<Self, InstallConfigError> {
        let bytes = fs::read(path).map_err(|source| InstallConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let config: Self =
            serde_json::from_slice(&bytes).map_err(|source| InstallConfigError::Parse {
                path: path.to_path_buf(),
                source,
            })?;
        if config.format != INSTALL_CONFIG_FORMAT {
            return Err(InstallConfigError::UnsupportedFormat {
                path: path.to_path_buf(),
                found: config.format,
            });
        }
        if config.socket_path.is_empty() {
            return Err(InstallConfigError::EmptySocketPath {
                path: path.to_path_buf(),
            });
        }
        Ok(config)
    }

    pub fn write(&self, path: &Path) -> Result<(), InstallConfigError> {
        let payload = serde_json::to_vec_pretty(self)?;
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        ensure_private_dir(parent).map_err(|source| InstallConfigError::Write {
            path: parent.to_path_buf(),
            source,
        })?;
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("install.json");
        let temporary = parent.join(format!(".{file_name}.tmp.{}", std::process::id()));
        let write_result = (|| -> io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(FILE_MODE)
                .open(&temporary)?;
            file.write_all(&payload)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            fs::set_permissions(&temporary, Permissions::from_mode(FILE_MODE))?;
            fs::rename(&temporary, path)?;
            Ok(())
        })();
        if let Err(source) = write_result {
            let _ = fs::remove_file(&temporary);
            return Err(InstallConfigError::Write {
                path: path.to_path_buf(),
                source,
            });
        }
        Ok(())
    }
}

fn ensure_private_dir(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    match DirBuilder::new().mode(DIRECTORY_MODE).create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            fs::set_permissions(path, Permissions::from_mode(DIRECTORY_MODE))
        }
        Err(error) => Err(error),
    }
}

pub fn config_path_for(home: &Path, xdg_config_home: Option<&Path>, macos: bool) -> PathBuf {
    if macos {
        return home
            .join("Library")
            .join("Application Support")
            .join("betake")
            .join("install.json");
    }
    if let Some(xdg) = xdg_config_home.filter(|path| !path.as_os_str().is_empty()) {
        return xdg.join("betake").join("install.json");
    }
    home.join(".config").join("betake").join("install.json")
}

pub fn default_config_path_with(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        let home = env(HOME_VARIABLE).filter(|value| !value.is_empty())?;
        return Some(config_path_for(Path::new(&home), None, true));
    }
    if let Some(xdg) = env(XDG_CONFIG_HOME_VARIABLE).filter(|value| !value.is_empty()) {
        return Some(config_path_for(Path::new(""), Some(Path::new(&xdg)), false));
    }
    let home = env(HOME_VARIABLE).filter(|value| !value.is_empty())?;
    Some(config_path_for(Path::new(&home), None, false))
}

pub fn default_config_path() -> Option<PathBuf> {
    default_config_path_with(|name| std::env::var_os(name))
}

pub fn load_default_with(env: impl Fn(&str) -> Option<OsString>) -> Option<InstallConfig> {
    let path = default_config_path_with(env)?;
    InstallConfig::read(&path).ok()
}

pub fn resolve_socket_path_with(env: impl Fn(&str) -> Option<OsString>) -> Option<OsString> {
    match env(SOCKET_VARIABLE) {
        Some(value) if !value.is_empty() => Some(value),
        Some(_) => None,
        None => load_default_with(env).map(|config| OsString::from(config.socket_path)),
    }
}

pub fn resolve_socket_path() -> Option<OsString> {
    resolve_socket_path_with(|name| std::env::var_os(name))
}

pub fn resolve_data_dir_with(env: impl Fn(&str) -> Option<OsString>) -> Option<OsString> {
    match env(DATA_DIR_VARIABLE) {
        Some(value) if !value.is_empty() => Some(value),
        Some(_) => None,
        None => load_default_with(env)
            .filter(|config| !config.data_dir.is_empty())
            .map(|config| OsString::from(config.data_dir)),
    }
}

pub fn resolve_data_dir() -> Option<OsString> {
    resolve_data_dir_with(|name| std::env::var_os(name))
}

pub fn resolve_tailnet_helper_with(env: impl Fn(&str) -> Option<OsString>) -> Option<OsString> {
    match env(TAILNET_HELPER_VARIABLE) {
        Some(value) if !value.is_empty() => Some(value),
        Some(_) => None,
        None => load_default_with(env)
            .and_then(|config| config.tailnet_helper)
            .filter(|helper| !helper.is_empty())
            .map(OsString::from),
    }
}

pub fn resolve_tailnet_helper() -> Option<OsString> {
    resolve_tailnet_helper_with(|name| std::env::var_os(name))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{
        DEFAULT_RELEASE_LINE, INSTALL_CONFIG_FORMAT, InstallConfig, config_path_for,
        default_config_path_with, resolve_data_dir_with, resolve_socket_path_with,
        resolve_tailnet_helper_with,
    };

    static SCRATCHES: AtomicUsize = AtomicUsize::new(0);

    fn scratch(name: &str) -> PathBuf {
        let id = SCRATCHES.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "betake-install-config-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn sample_config(root: &Path) -> InstallConfig {
        InstallConfig {
            format: INSTALL_CONFIG_FORMAT,
            version: "0.1.0".to_owned(),
            installed_at: "2026-12-05T00:00:00Z".to_owned(),
            socket_path: root.join("runtime/broker.sock").display().to_string(),
            data_dir: root.join("data").display().to_string(),
            runtime_dir: root.join("runtime").display().to_string(),
            firefox_dir: Some(root.join("firefox").display().to_string()),
            firefox_release_line: DEFAULT_RELEASE_LINE.to_owned(),
            addon_paths: vec![root.join("addons/ublock").display().to_string()],
            phishing_list: Some(root.join("phishing-filter.txt").display().to_string()),
            serve_view_on_loopback: true,
            tailnet_helper: Some(root.join("bin/betake-tailnet").display().to_string()),
            release_tag: None,
        }
    }

    #[test]
    fn config_path_follows_platform_conventions() {
        let home = Path::new("/Users/tester");
        assert_eq!(
            PathBuf::from("/Users/tester/Library/Application Support/betake/install.json"),
            config_path_for(home, None, true)
        );
        assert_eq!(
            PathBuf::from("/Users/tester/.config/betake/install.json"),
            config_path_for(home, None, false)
        );
        assert_eq!(
            PathBuf::from("/xdg/betake/install.json"),
            config_path_for(home, Some(Path::new("/xdg")), false)
        );
    }

    #[test]
    fn install_config_round_trips_with_owner_only_permissions() {
        let root = scratch("roundtrip");
        let path = root.join("config/betake/install.json");
        let config = sample_config(&root);
        config.write(&path).unwrap();

        let file_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        let dir_mode = fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(0o600, file_mode);
        assert_eq!(0o700, dir_mode);
        assert_eq!(config, InstallConfig::read(&path).unwrap());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn explicit_env_vars_override_install_config_and_missing_config_returns_none() {
        let root = scratch("resolve");
        let mut vars: HashMap<&str, OsString> = HashMap::new();
        vars.insert("HOME", root.as_os_str().to_owned());
        let env = |name: &str| vars.get(name).cloned();

        assert_eq!(None, resolve_socket_path_with(env));
        assert_eq!(None, resolve_data_dir_with(env));
        assert_eq!(None, resolve_tailnet_helper_with(env));

        let config_path = default_config_path_with(env).unwrap();
        let config = sample_config(&root);
        config.write(&config_path).unwrap();

        assert_eq!(
            Some(OsString::from(&config.socket_path)),
            resolve_socket_path_with(env)
        );
        assert_eq!(
            Some(OsString::from(&config.data_dir)),
            resolve_data_dir_with(env)
        );
        assert_eq!(
            config.tailnet_helper.as_deref().map(OsString::from),
            resolve_tailnet_helper_with(env)
        );

        vars.insert(
            "BETAKE_SOCKET_PATH",
            OsString::from("/explicit/broker.sock"),
        );
        vars.insert("BETAKE_DATA_DIR", OsString::from("/explicit/data"));
        vars.insert(
            "BETAKE_TAILNET_HELPER",
            OsString::from("/explicit/betake-tailnet"),
        );
        let env_explicit = |name: &str| vars.get(name).cloned();
        assert_eq!(
            Some(OsString::from("/explicit/broker.sock")),
            resolve_socket_path_with(env_explicit)
        );
        assert_eq!(
            Some(OsString::from("/explicit/data")),
            resolve_data_dir_with(env_explicit)
        );
        assert_eq!(
            Some(OsString::from("/explicit/betake-tailnet")),
            resolve_tailnet_helper_with(env_explicit)
        );

        vars.insert("BETAKE_SOCKET_PATH", OsString::new());
        vars.insert("BETAKE_DATA_DIR", OsString::new());
        vars.insert("BETAKE_TAILNET_HELPER", OsString::new());
        let env_empty = |name: &str| vars.get(name).cloned();
        assert_eq!(None, resolve_socket_path_with(env_empty));
        assert_eq!(None, resolve_data_dir_with(env_empty));
        assert_eq!(None, resolve_tailnet_helper_with(env_empty));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn empty_socket_path_in_install_config_is_rejected() {
        let root = scratch("empty-socket");
        let mut vars: HashMap<&str, OsString> = HashMap::new();
        vars.insert("HOME", root.as_os_str().to_owned());
        let env = |name: &str| vars.get(name).cloned();
        let config_path = default_config_path_with(env).unwrap();
        let mut config = sample_config(&root);
        config.socket_path.clear();
        config.write(&config_path).unwrap();

        assert!(InstallConfig::read(&config_path).is_err());
        assert_eq!(None, resolve_socket_path_with(env));

        fs::remove_dir_all(&root).unwrap();
    }
}
