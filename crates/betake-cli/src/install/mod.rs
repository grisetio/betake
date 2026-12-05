pub mod assets;
pub mod launchd;
pub mod uninstall;

use std::ffi::OsString;
use std::fs::{self, DirBuilder, Permissions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use betake_client::install_config::{
    DEFAULT_RELEASE_LINE, INSTALL_CONFIG_FORMAT, InstallConfig, InstallConfigError, config_path_for,
};
use betake_installation::ReleaseLine;

use crate::install::assets::{
    AssetError, Downloader, HttpsDownloader, discover_addons, download_firefox_from_release,
    provision_phishing_list, provision_pinned_addons, unpack_firefox_archive,
    validate_patched_firefox,
};
use crate::install::launchd::{
    BROKER_LABEL, BrokerPlistConfig, LaunchdError, SECURITY_WATCH_LABEL, SecurityWatchPlistConfig,
    bootout_agent, broker_log_path, broker_plist_path, install_and_reload, security_watch_log_path,
};
use crate::install::uninstall::{UninstallOptions, execute_uninstall};
use crate::run::{FAILURE_STATUS, USAGE_STATUS, print};
use crate::skill_cmd::NIX_STORE_PREFIX;

pub const INSTALL_COMMAND: &str = "install";
pub const MAX_SOCKET_PATH_BYTES: usize = 100;
const PRIVATE_DIR_MODE: u32 = 0o700;
pub(crate) const REQUIRED_BINARIES: [&str; 3] = [
    "betake-broker",
    "betake-firefox-adapter",
    "betake-security-watch",
];
pub(crate) const OPTIONAL_TAILNET_BINARY: &str = "betake-tailnet";
const MANAGED_ENV_VARS: [&str; 4] = [
    "BETAKE_SOCKET_PATH",
    "BETAKE_DATA_DIR",
    "BETAKE_RUNTIME_DIR",
    "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
];

pub const INSTALL_HELP: &str = "Usage:\n  betake install [--firefox-dir PATH | --firefox-archive PATH | --release TAG] [--addons-dir PATH] [--phishing-list PATH] [--socket-path PATH] [--tailnet] [--no-service]\n  betake install --uninstall [--purge] [--no-service]\n  betake help [COMMAND...]\n\nMaintenance commands:\n  betake install [OPTIONS]\n      Provision patched Firefox, add-ons, phishing list, install.json, and macOS LaunchAgents (loopback handoff by default; pass --tailnet for Tailscale handoff).\n";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallOptions {
    pub firefox_dir: Option<PathBuf>,
    pub firefox_archive: Option<PathBuf>,
    pub release_tag: Option<String>,
    pub addons_dir: Option<PathBuf>,
    pub phishing_list: Option<PathBuf>,
    pub socket_path: Option<PathBuf>,
    pub tailnet: bool,
    pub no_service: bool,
    pub uninstall: bool,
    pub purge: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InstallArgError {
    #[error("unrecognized option: {0}")]
    UnrecognizedOption(String),
    #[error("option used more than once: {0}")]
    RepeatedOption(String),
    #[error("option requires a value: {0}")]
    OptionWithoutValue(String),
    #[error("positional arguments do not match the command syntax")]
    Positionals,
    #[error("--firefox-dir, --firefox-archive, and --release cannot be combined")]
    ConflictingFirefoxSource,
    #[error("--purge requires --uninstall")]
    PurgeWithoutUninstall,
    #[error("--uninstall cannot be combined with installation source options")]
    UninstallConflict,
}

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("HOME is not set; set HOME and run betake {command} again")]
    HomeUnset { command: &'static str },
    #[error(
        "betake is already managed by environment ({vars}); unset those variables or manage this installation through your system configuration instead of betake {command}"
    )]
    ExternallyManagedEnv { vars: String, command: &'static str },
    #[error(
        "betake is managed by your Nix or Home Manager configuration ({} links into {NIX_STORE_PREFIX}); change that configuration instead of running betake {command}",
        .path.display()
    )]
    ExternallyManagedConfig {
        path: PathBuf,
        command: &'static str,
    },
    #[error(
        "another broker is already listening at {} without a betake-managed {BROKER_LABEL} LaunchAgent; stop that broker or pass --socket-path PATH",
        .socket_path.display()
    )]
    ExternalBrokerListening { socket_path: PathBuf },
    #[error(
        "another broker is already listening at {} without a betake-managed {BROKER_LABEL} LaunchAgent; stop that broker before running betake uninstall",
        .socket_path.display()
    )]
    ExternalBrokerListeningForUninstall { socket_path: PathBuf },
    #[error(
        "socket path {} is {} bytes, exceeding the {MAX_SOCKET_PATH_BYTES}-byte macOS limit; pass --socket-path PATH with a shorter path",
        .path.display(),
        .bytes
    )]
    SocketPathTooLong { path: PathBuf, bytes: usize },
    #[error("cannot resolve path {}: {source}", .path.display())]
    ResolvePath { path: PathBuf, source: io::Error },
    #[error("required binary {name} not found beside betake in {}", .bin_dir.display())]
    MissingBinary {
        name: &'static str,
        bin_dir: PathBuf,
    },
    #[error("cannot create directory {}: {source}", .path.display())]
    Directory { path: PathBuf, source: io::Error },
    #[error("cannot remove {}: {source}", .path.display())]
    Remove { path: PathBuf, source: io::Error },
    #[error(
        "cannot remove {}: {source}; run chmod -R u+rwx {quoted} && /bin/chmod -RN {quoted} and betake uninstall --purge again",
        .path.display(),
        quoted = uninstall::shell_word(.path)
    )]
    Purge { path: PathBuf, source: io::Error },
    #[error(transparent)]
    Asset(#[from] AssetError),
    #[error(transparent)]
    Config(#[from] InstallConfigError),
    #[error(transparent)]
    Launchd(#[from] LaunchdError),
}

pub struct InstallPaths {
    pub home: PathBuf,
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub socket_path: PathBuf,
    pub support_dir: PathBuf,
    pub assets_dir: PathBuf,
    pub config_path: PathBuf,
}

impl InstallPaths {
    pub fn for_home(home: &Path) -> Self {
        let data_dir = home.join(".local").join("share").join("betake");
        let runtime_dir = home
            .join("Library")
            .join("Caches")
            .join("betake")
            .join("runtime");
        let socket_path = runtime_dir.join("broker.sock");
        let config_path = config_path_for(home);
        let support_dir = config_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| {
                home.join("Library")
                    .join("Application Support")
                    .join("betake")
            });
        let assets_dir = support_dir.join("assets");
        Self {
            home: home.to_path_buf(),
            data_dir,
            runtime_dir,
            socket_path,
            support_dir,
            assets_dir,
            config_path,
        }
    }
}

pub fn parse_install_args(tokens: &[String]) -> Result<InstallOptions, InstallArgError> {
    let mut options = InstallOptions::default();
    let mut rest = tokens.iter().map(String::as_str);
    while let Some(token) = rest.next() {
        match token {
            "--firefox-dir" => {
                if options.firefox_dir.is_some() {
                    return Err(InstallArgError::RepeatedOption(token.to_owned()));
                }
                options.firefox_dir = Some(PathBuf::from(take_value(token, &mut rest)?));
            }
            "--firefox-archive" => {
                if options.firefox_archive.is_some() {
                    return Err(InstallArgError::RepeatedOption(token.to_owned()));
                }
                options.firefox_archive = Some(PathBuf::from(take_value(token, &mut rest)?));
            }
            "--release" => {
                if options.release_tag.is_some() {
                    return Err(InstallArgError::RepeatedOption(token.to_owned()));
                }
                options.release_tag = Some(take_value(token, &mut rest)?.to_owned());
            }
            "--addons-dir" => {
                if options.addons_dir.is_some() {
                    return Err(InstallArgError::RepeatedOption(token.to_owned()));
                }
                options.addons_dir = Some(PathBuf::from(take_value(token, &mut rest)?));
            }
            "--phishing-list" => {
                if options.phishing_list.is_some() {
                    return Err(InstallArgError::RepeatedOption(token.to_owned()));
                }
                options.phishing_list = Some(PathBuf::from(take_value(token, &mut rest)?));
            }
            "--socket-path" => {
                if options.socket_path.is_some() {
                    return Err(InstallArgError::RepeatedOption(token.to_owned()));
                }
                options.socket_path = Some(PathBuf::from(take_value(token, &mut rest)?));
            }
            "--tailnet" => {
                if options.tailnet {
                    return Err(InstallArgError::RepeatedOption(token.to_owned()));
                }
                options.tailnet = true;
            }
            "--no-service" => {
                if options.no_service {
                    return Err(InstallArgError::RepeatedOption(token.to_owned()));
                }
                options.no_service = true;
            }
            "--uninstall" => {
                if options.uninstall {
                    return Err(InstallArgError::RepeatedOption(token.to_owned()));
                }
                options.uninstall = true;
            }
            "--purge" => {
                if options.purge {
                    return Err(InstallArgError::RepeatedOption(token.to_owned()));
                }
                options.purge = true;
            }
            other if other.starts_with('-') => {
                return Err(InstallArgError::UnrecognizedOption(other.to_owned()));
            }
            _ => return Err(InstallArgError::Positionals),
        }
    }
    let firefox_sources = usize::from(options.firefox_dir.is_some())
        + usize::from(options.firefox_archive.is_some())
        + usize::from(options.release_tag.is_some());
    if firefox_sources > 1 {
        return Err(InstallArgError::ConflictingFirefoxSource);
    }
    if options.purge && !options.uninstall {
        return Err(InstallArgError::PurgeWithoutUninstall);
    }
    if options.uninstall
        && (firefox_sources > 0
            || options.addons_dir.is_some()
            || options.phishing_list.is_some()
            || options.socket_path.is_some()
            || options.tailnet)
    {
        return Err(InstallArgError::UninstallConflict);
    }
    Ok(options)
}

fn take_value<'a>(
    flag: &str,
    rest: &mut impl Iterator<Item = &'a str>,
) -> Result<&'a str, InstallArgError> {
    let Some(value) = rest.next() else {
        return Err(InstallArgError::OptionWithoutValue(flag.to_owned()));
    };
    if value.is_empty() || value.starts_with('-') {
        return Err(InstallArgError::OptionWithoutValue(flag.to_owned()));
    }
    Ok(value)
}

fn ensure_private_dir(path: &Path) -> Result<(), InstallError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| InstallError::Directory {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    match DirBuilder::new().mode(PRIVATE_DIR_MODE).create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            fs::set_permissions(path, Permissions::from_mode(PRIVATE_DIR_MODE)).map_err(|source| {
                InstallError::Directory {
                    path: path.to_path_buf(),
                    source,
                }
            })
        }
        Err(source) => Err(InstallError::Directory {
            path: path.to_path_buf(),
            source,
        }),
    }
}

pub(crate) fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

fn has_all_required_binaries(dir: &Path) -> bool {
    REQUIRED_BINARIES
        .iter()
        .all(|name| is_executable_file(&dir.join(name)))
}

pub(crate) fn resolve_bin_dir_from(exe: Option<&Path>) -> PathBuf {
    let Some(exe) = exe else {
        return PathBuf::from(".");
    };
    let direct_parent = exe.parent().map(Path::to_path_buf);
    if let Some(dir) = &direct_parent
        && has_all_required_binaries(dir)
    {
        return dir.clone();
    }
    let canonical_parent = fs::canonicalize(exe)
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    if let Some(dir) = &canonical_parent
        && has_all_required_binaries(dir)
    {
        return dir.clone();
    }
    if let Some(dir) = &direct_parent
        && is_executable_file(&dir.join("betake-broker"))
    {
        return dir.clone();
    }
    if let Some(dir) = &canonical_parent
        && is_executable_file(&dir.join("betake-broker"))
    {
        return dir.clone();
    }
    direct_parent.unwrap_or_else(|| PathBuf::from("."))
}

pub(crate) fn resolve_bin_dir() -> PathBuf {
    let exe = std::env::current_exe().ok();
    resolve_bin_dir_from(exe.as_deref())
}

fn sibling_executable(bin_dir: &Path, name: &str) -> Option<PathBuf> {
    let path = bin_dir.join(name);
    is_executable_file(&path).then_some(path)
}

fn require_sibling_binary(bin_dir: &Path, name: &'static str) -> Result<PathBuf, InstallError> {
    sibling_executable(bin_dir, name).ok_or_else(|| InstallError::MissingBinary {
        name,
        bin_dir: bin_dir.to_path_buf(),
    })
}

fn resolve_input_path(path: &Path) -> Result<PathBuf, InstallError> {
    if let Ok(canonical) = fs::canonicalize(path) {
        return Ok(canonical);
    }
    std::path::absolute(path).map_err(|source| InstallError::ResolvePath {
        path: path.to_path_buf(),
        source,
    })
}

fn resolve_socket_override(path: &Path) -> Result<PathBuf, InstallError> {
    std::path::absolute(path).map_err(|source| InstallError::ResolvePath {
        path: path.to_path_buf(),
        source,
    })
}

fn ensure_parent_dir_for_socket(
    socket_path: &Path,
    default_runtime_dir: &Path,
) -> Result<(), InstallError> {
    let Some(parent) = socket_path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() || parent == default_runtime_dir || parent.exists() {
        return Ok(());
    }
    ensure_private_dir(parent)
}

pub(crate) fn is_our_broker_plist(home: &Path) -> bool {
    let plist = broker_plist_path(home);
    let Ok(meta) = fs::symlink_metadata(&plist) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return false;
    }
    fs::read_to_string(&plist)
        .is_ok_and(|content| content.contains(&format!("<string>{BROKER_LABEL}</string>")))
}

pub(crate) fn socket_is_listening(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

fn managed_env_vars(env: &dyn Fn(&str) -> Option<OsString>) -> Vec<&'static str> {
    MANAGED_ENV_VARS
        .iter()
        .copied()
        .filter(|name| env(name).is_some_and(|value| !value.is_empty()))
        .collect()
}

pub(crate) fn links_into_nix_store(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
        && fs::canonicalize(path)
            .ok()
            .or_else(|| fs::read_link(path).ok())
            .is_some_and(|target| target.starts_with(NIX_STORE_PREFIX))
}

pub(crate) fn remove_file_if_present(path: &Path) -> Result<bool, InstallError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(InstallError::Remove {
            path: path.to_path_buf(),
            source,
        }),
    }
}

pub fn execute_install(
    options: &InstallOptions,
    paths: &InstallPaths,
    bin_dir: &Path,
    downloader: &mut dyn Downloader,
) -> Result<String, InstallError> {
    if options.uninstall {
        return execute_uninstall(
            UninstallOptions {
                purge: options.purge,
                no_service: options.no_service,
            },
            paths,
            bin_dir,
        );
    }

    let socket_path = match &options.socket_path {
        Some(custom) => resolve_socket_override(custom)?,
        None => paths.socket_path.clone(),
    };
    let socket_bytes = socket_path.as_os_str().as_bytes().len();
    if socket_bytes > MAX_SOCKET_PATH_BYTES {
        return Err(InstallError::SocketPathTooLong {
            path: socket_path,
            bytes: socket_bytes,
        });
    }
    if socket_is_listening(&socket_path) && !is_our_broker_plist(&paths.home) {
        return Err(InstallError::ExternalBrokerListening { socket_path });
    }

    let firefox_dir_input = options
        .firefox_dir
        .as_deref()
        .map(resolve_input_path)
        .transpose()?;
    let firefox_archive_input = options
        .firefox_archive
        .as_deref()
        .map(resolve_input_path)
        .transpose()?;
    let addons_dir_input = options
        .addons_dir
        .as_deref()
        .map(resolve_input_path)
        .transpose()?;
    let phishing_list_input = options
        .phishing_list
        .as_deref()
        .map(resolve_input_path)
        .transpose()?;

    let broker_bin = require_sibling_binary(bin_dir, "betake-broker")?;
    let _adapter_bin = require_sibling_binary(bin_dir, "betake-firefox-adapter")?;
    let watch_bin = require_sibling_binary(bin_dir, "betake-security-watch")?;
    let tailnet_helper = if options.tailnet {
        Some(require_sibling_binary(bin_dir, OPTIONAL_TAILNET_BINARY)?)
    } else {
        sibling_executable(bin_dir, OPTIONAL_TAILNET_BINARY)
    };

    ensure_private_dir(&paths.data_dir)?;
    ensure_private_dir(&paths.runtime_dir)?;
    ensure_parent_dir_for_socket(&socket_path, &paths.runtime_dir)?;
    ensure_private_dir(&paths.support_dir)?;
    fs::create_dir_all(&paths.assets_dir).map_err(|source| InstallError::Directory {
        path: paths.assets_dir.clone(),
        source,
    })?;

    if cfg!(target_os = "macos") && !options.no_service {
        bootout_agent(BROKER_LABEL);
        bootout_agent(SECURITY_WATCH_LABEL);
    }

    let release_line = ReleaseLine::Rapid;
    let (firefox_dir, patched_release) = if let Some(dir) = &firefox_dir_input {
        let release = validate_patched_firefox(dir, release_line)?;
        (dir.clone(), release)
    } else if let Some(archive) = &firefox_archive_input {
        unpack_firefox_archive(archive, &paths.assets_dir, release_line)?
    } else {
        let existing_firefox = paths.assets_dir.join("firefox");
        if options.release_tag.is_none()
            && let Ok(release) = validate_patched_firefox(&existing_firefox, release_line)
        {
            (existing_firefox, release)
        } else {
            download_firefox_from_release(
                options.release_tag.as_deref(),
                &paths.assets_dir,
                release_line,
            )?
        }
    };

    let addon_paths = match &addons_dir_input {
        Some(dir) => discover_addons(dir)?,
        None => provision_pinned_addons(&paths.assets_dir, downloader)?,
    };

    let phishing_list = provision_phishing_list(
        &paths.assets_dir,
        phishing_list_input.as_deref(),
        downloader,
    )?;

    let serve_view_on_loopback = !options.tailnet;

    let config = InstallConfig {
        format: INSTALL_CONFIG_FORMAT,
        socket_path: socket_path.display().to_string(),
        data_dir: paths.data_dir.display().to_string(),
        runtime_dir: paths.runtime_dir.display().to_string(),
        firefox_dir: Some(firefox_dir.display().to_string()),
        firefox_release_line: DEFAULT_RELEASE_LINE.to_owned(),
        addon_paths: addon_paths
            .iter()
            .map(|path| path.display().to_string())
            .collect(),
        phishing_list: Some(phishing_list.display().to_string()),
        serve_view_on_loopback,
        tailnet_helper: tailnet_helper
            .as_ref()
            .map(|path| path.display().to_string()),
    };
    config.write(&paths.config_path)?;

    let mut summary = vec![
        format!("installed betake {}", env!("CARGO_PKG_VERSION")),
        format!("config: {}", paths.config_path.display()),
        format!("socket: {}", socket_path.display()),
        format!("data: {}", paths.data_dir.display()),
        format!(
            "firefox: {} ({}) at {}",
            patched_release.version,
            patched_release.line.as_str(),
            firefox_dir.display()
        ),
        format!("addons: {} configured", addon_paths.len()),
        format!("phishing_list: {}", phishing_list.display()),
        format!(
            "handoff: {}",
            if serve_view_on_loopback {
                "loopback"
            } else {
                "tailnet"
            }
        ),
    ];

    if !options.no_service {
        if cfg!(target_os = "macos") {
            let broker_plist = BrokerPlistConfig {
                broker_bin,
                socket_path,
                data_dir: paths.data_dir.clone(),
                runtime_dir: paths.runtime_dir.clone(),
                firefox_dir,
                firefox_release_line: DEFAULT_RELEASE_LINE.to_owned(),
                addon_paths,
                phishing_list: Some(phishing_list),
                serve_view_on_loopback,
                tailnet_helper,
                home: paths.home.clone(),
                log_path: broker_log_path(&paths.home),
            };
            let watch_plist = SecurityWatchPlistConfig {
                watch_bin,
                data_dir: paths.data_dir.clone(),
                firefox_release_line: DEFAULT_RELEASE_LINE.to_owned(),
                home: paths.home.clone(),
                log_path: security_watch_log_path(&paths.home),
            };
            let (broker_path, watch_path) = install_and_reload(&broker_plist, &watch_plist)?;
            summary.push(format!("launchd: {}", broker_path.display()));
            summary.push(format!("launchd: {}", watch_path.display()));
        } else {
            summary.push("service: skipped (LaunchAgents are macOS-only)".to_owned());
        }
    } else {
        summary.push("service: skipped (--no-service)".to_owned());
    }

    summary.push("next: run betake doctor and betake skill --install".to_owned());
    if options.tailnet {
        summary.push("next: run betake setup to sign in to your tailnet".to_owned());
    }
    Ok(format!("{}\n", summary.join("\n")))
}

pub fn run_install_with(
    tokens: &[String],
    env: &dyn Fn(&str) -> Option<OsString>,
    bin_dir: &Path,
    downloader: &mut dyn Downloader,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let options = match parse_install_args(tokens) {
        Ok(options) => options,
        Err(error) => {
            let _ = writeln!(err, "betake: error: {error}");
            return USAGE_STATUS;
        }
    };
    let outcome = install_paths_from_env(env, INSTALL_COMMAND)
        .and_then(|paths| execute_install(&options, &paths, bin_dir, downloader));
    report(outcome, out, err)
}

pub(crate) fn install_paths_from_env(
    env: &dyn Fn(&str) -> Option<OsString>,
    command: &'static str,
) -> Result<InstallPaths, InstallError> {
    let managed = managed_env_vars(env);
    if !managed.is_empty() {
        return Err(InstallError::ExternallyManagedEnv {
            vars: managed.join(", "),
            command,
        });
    }
    let home = env("HOME")
        .filter(|value| !value.is_empty())
        .ok_or(InstallError::HomeUnset { command })?;
    let paths = InstallPaths::for_home(Path::new(&home));
    if links_into_nix_store(&paths.config_path) {
        return Err(InstallError::ExternallyManagedConfig {
            path: paths.config_path,
            command,
        });
    }
    Ok(paths)
}

pub(crate) fn report(
    outcome: Result<String, InstallError>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    match outcome {
        Ok(summary) => print(out, &summary),
        Err(error) => {
            let _ = writeln!(err, "betake: {error}");
            FAILURE_STATUS
        }
    }
}

pub fn run_install(tokens: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let bin_dir = resolve_bin_dir();
    let mut downloader = HttpsDownloader::from_environment();
    run_install_with(
        tokens,
        &|name| std::env::var_os(name),
        &bin_dir,
        &mut downloader,
        out,
        err,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use betake_client::install_config::InstallConfig;
    use betake_firefox::launch::Platform;

    use super::{
        INSTALL_COMMAND, InstallArgError, InstallError, InstallOptions, InstallPaths,
        OPTIONAL_TAILNET_BINARY, REQUIRED_BINARIES, execute_install, install_paths_from_env,
        parse_install_args, resolve_bin_dir_from, run_install_with,
    };
    use crate::install::assets::{AssetError, Downloader};

    static SCRATCHES: AtomicUsize = AtomicUsize::new(0);

    fn scratch(name: &str) -> PathBuf {
        let id = SCRATCHES.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("betake-install-{name}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    struct UnusedDownloader;

    impl Downloader for UnusedDownloader {
        fn download(&mut self, url: &str) -> Result<Vec<u8>, AssetError> {
            Err(AssetError::Transport {
                url: url.to_owned(),
                detail: "network disabled in unit test".to_owned(),
            })
        }
    }

    fn make_executable(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(path, Permissions::from_mode(0o755)).unwrap();
    }

    fn populate_required_binaries(bin_dir: &Path) {
        for name in REQUIRED_BINARIES {
            make_executable(&bin_dir.join(name));
        }
    }

    fn create_fake_patched_firefox(root: &Path) -> PathBuf {
        let platform = Platform::current();
        let browser_dir = root.join("firefox-build");
        let app = match platform {
            Platform::MacOs => browser_dir.join("Firefox.app"),
            Platform::Linux => browser_dir.clone(),
        };
        let exe = platform.executable(&app);
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&exe, Permissions::from_mode(0o755)).unwrap();
        let resources = platform.resources(&app);
        fs::create_dir_all(&resources).unwrap();
        fs::write(
            platform.application_ini(&app),
            "[App]\nVersion=145.0\nBuildID=20261201000000\n",
        )
        .unwrap();
        fs::write(
            platform.patch_manifest(&app),
            r#"{"format": 1, "tag": "FIREFOX_145_0_RELEASE", "patches": ["01.patch"]}"#,
        )
        .unwrap();
        browser_dir
    }

    fn create_fake_addons(root: &Path) -> PathBuf {
        let addons = root.join("addons-src");
        fs::create_dir_all(addons.join("ublock")).unwrap();
        fs::write(
            addons.join("ublock/manifest.json"),
            r#"{"browser_specific_settings":{"gecko":{"id":"uBlock0@raymondhill.net"}}}"#,
        )
        .unwrap();
        addons
    }

    #[test]
    fn install_args_validate_conflicts_and_flags() {
        assert_eq!(Ok(InstallOptions::default()), parse_install_args(&[]));
        assert_eq!(
            Ok(InstallOptions {
                socket_path: Some(PathBuf::from("/tmp/b.sock")),
                ..InstallOptions::default()
            }),
            parse_install_args(&["--socket-path".to_owned(), "/tmp/b.sock".to_owned()])
        );
        assert_eq!(
            Err(InstallArgError::ConflictingFirefoxSource),
            parse_install_args(&[
                "--firefox-dir".to_owned(),
                "/a".to_owned(),
                "--release".to_owned(),
                "v0.1.0".to_owned()
            ])
        );
        assert_eq!(
            Err(InstallArgError::PurgeWithoutUninstall),
            parse_install_args(&["--purge".to_owned()])
        );
        assert_eq!(
            Err(InstallArgError::UninstallConflict),
            parse_install_args(&["--uninstall".to_owned(), "--tailnet".to_owned()])
        );
        assert_eq!(
            Err(InstallArgError::UninstallConflict),
            parse_install_args(&[
                "--uninstall".to_owned(),
                "--socket-path".to_owned(),
                "/tmp/b.sock".to_owned()
            ])
        );
    }

    #[test]
    fn install_with_no_service_writes_config_and_uninstall_cleans_up() {
        let root = scratch("e2e");
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let bin_dir = root.join("bin");
        populate_required_binaries(&bin_dir);
        let helper = bin_dir.join(OPTIONAL_TAILNET_BINARY);
        make_executable(&helper);

        let firefox_dir = create_fake_patched_firefox(&root);
        let addons_dir = create_fake_addons(&root);
        let phishing = root.join("phishing.txt");
        fs::write(&phishing, b"bad.invalid\n").unwrap();

        let mut vars: HashMap<&str, OsString> = HashMap::new();
        vars.insert("HOME", OsString::from(&home));
        let env = |name: &str| vars.get(name).cloned();

        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut downloader = UnusedDownloader;
        let status = run_install_with(
            &[
                "--firefox-dir".to_owned(),
                firefox_dir.join("../firefox-build").display().to_string(),
                "--addons-dir".to_owned(),
                addons_dir.join("../addons-src").display().to_string(),
                "--phishing-list".to_owned(),
                phishing.display().to_string(),
                "--no-service".to_owned(),
            ],
            &env,
            &bin_dir,
            &mut downloader,
            &mut out,
            &mut err,
        );
        assert_eq!(0, status, "stderr: {}", String::from_utf8_lossy(&err));
        let summary = String::from_utf8(out).unwrap();
        assert!(summary.contains("handoff: loopback"));
        assert!(summary.contains("service: skipped (--no-service)"));

        let paths = InstallPaths::for_home(&home);
        let config = InstallConfig::read(&paths.config_path).unwrap();
        assert!(config.serve_view_on_loopback);
        assert_eq!(
            Some(
                fs::canonicalize(&firefox_dir)
                    .unwrap()
                    .display()
                    .to_string()
            ),
            config.firefox_dir
        );
        assert_eq!(
            vec![
                fs::canonicalize(addons_dir.join("ublock"))
                    .unwrap()
                    .display()
                    .to_string()
            ],
            config.addon_paths
        );
        assert_eq!(Some(helper.display().to_string()), config.tailnet_helper);
        assert_eq!(
            0o700,
            fs::metadata(&paths.data_dir).unwrap().permissions().mode() & 0o777
        );
        assert_eq!(
            0o700,
            fs::metadata(&paths.runtime_dir)
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        );

        let mut out_uninstall = Vec::new();
        let mut err_uninstall = Vec::new();
        let status = run_install_with(
            &["--uninstall".to_owned(), "--no-service".to_owned()],
            &env,
            &bin_dir,
            &mut downloader,
            &mut out_uninstall,
            &mut err_uninstall,
        );
        assert_eq!(0, status);
        assert!(!paths.config_path.exists());
        assert!(paths.data_dir.exists());

        let mut out_purge = Vec::new();
        let mut err_purge = Vec::new();
        let status = run_install_with(
            &[
                "--uninstall".to_owned(),
                "--purge".to_owned(),
                "--no-service".to_owned(),
            ],
            &env,
            &bin_dir,
            &mut downloader,
            &mut out_purge,
            &mut err_purge,
        );
        assert_eq!(0, status);
        assert!(!paths.data_dir.exists());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn install_rejects_long_socket_path_and_accepts_socket_path_override() {
        let root = scratch("long-socket");
        let deep_home = root.join("a".repeat(80));
        let paths = InstallPaths::for_home(&deep_home);
        let bin_dir = root.join("bin");
        populate_required_binaries(&bin_dir);
        let firefox_dir = create_fake_patched_firefox(&root);
        let addons_dir = create_fake_addons(&root);
        let phishing = root.join("phishing.txt");
        fs::write(&phishing, b"bad.invalid\n").unwrap();

        let mut downloader = UnusedDownloader;
        let err = execute_install(
            &InstallOptions {
                no_service: true,
                ..InstallOptions::default()
            },
            &paths,
            &bin_dir,
            &mut downloader,
        )
        .unwrap_err();
        assert!(err.to_string().contains("exceeding the 100-byte"));
        assert!(err.to_string().contains("--socket-path PATH"));

        let short_socket = root.join("s/b.sock");
        let summary = execute_install(
            &InstallOptions {
                firefox_dir: Some(firefox_dir),
                addons_dir: Some(addons_dir),
                phishing_list: Some(phishing),
                socket_path: Some(short_socket.clone()),
                no_service: true,
                ..InstallOptions::default()
            },
            &paths,
            &bin_dir,
            &mut downloader,
        )
        .unwrap();
        assert!(summary.contains(&short_socket.display().to_string()));
        let config = InstallConfig::read(&paths.config_path).unwrap();
        assert_eq!(short_socket.display().to_string(), config.socket_path);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn install_requires_binaries_before_downloading_or_writing_config() {
        let root = scratch("missing-bins");
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let paths = InstallPaths::for_home(&home);
        let bin_dir = root.join("bin");
        make_executable(&bin_dir.join("betake-broker"));
        make_executable(&bin_dir.join("betake-security-watch"));

        let mut downloader = UnusedDownloader;
        let err = execute_install(
            &InstallOptions {
                no_service: true,
                ..InstallOptions::default()
            },
            &paths,
            &bin_dir,
            &mut downloader,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            InstallError::MissingBinary {
                name: "betake-firefox-adapter",
                ..
            }
        ));
        assert!(!paths.config_path.exists());

        make_executable(&bin_dir.join("betake-firefox-adapter"));
        let err = execute_install(
            &InstallOptions {
                tailnet: true,
                no_service: true,
                ..InstallOptions::default()
            },
            &paths,
            &bin_dir,
            &mut downloader,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            InstallError::MissingBinary {
                name: "betake-tailnet",
                ..
            }
        ));
        assert!(!paths.config_path.exists());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn install_and_uninstall_refuse_externally_managed_env_or_foreign_broker() {
        let root = scratch("refuse-external");
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let bin_dir = root.join("bin");
        populate_required_binaries(&bin_dir);
        let mut downloader = UnusedDownloader;

        let mut vars: HashMap<&str, OsString> = HashMap::new();
        vars.insert("HOME", OsString::from(&home));
        vars.insert("BETAKE_SOCKET_PATH", OsString::from("/tmp/hm.sock"));
        let env = |name: &str| vars.get(name).cloned();

        for args in [
            vec!["--no-service".to_owned()],
            vec![
                "--uninstall".to_owned(),
                "--purge".to_owned(),
                "--no-service".to_owned(),
            ],
        ] {
            let mut out = Vec::new();
            let mut err = Vec::new();
            let status =
                run_install_with(&args, &env, &bin_dir, &mut downloader, &mut out, &mut err);
            assert_eq!(1, status);
            let stderr = String::from_utf8(err).unwrap();
            assert!(stderr.contains("already managed by environment"));
            assert!(stderr.contains("BETAKE_SOCKET_PATH"));
        }

        let paths = InstallPaths::for_home(&home);
        fs::create_dir_all(paths.socket_path.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(&paths.socket_path).unwrap();

        let err = execute_install(
            &InstallOptions {
                no_service: true,
                ..InstallOptions::default()
            },
            &paths,
            &bin_dir,
            &mut downloader,
        )
        .unwrap_err();
        assert!(matches!(err, InstallError::ExternalBrokerListening { .. }));

        let err = execute_install(
            &InstallOptions {
                uninstall: true,
                purge: true,
                no_service: true,
                ..InstallOptions::default()
            },
            &paths,
            &bin_dir,
            &mut downloader,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            InstallError::ExternalBrokerListeningForUninstall { .. }
        ));

        drop(listener);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn install_refuses_install_config_linked_into_nix_store_but_accepts_regular_file() {
        let root = scratch("nix-store-config");
        let home = root.join("home");
        let paths = InstallPaths::for_home(&home);
        fs::create_dir_all(paths.config_path.parent().unwrap()).unwrap();
        symlink(
            "/nix/store/00000000000000000000000000000000-home-manager-files/Library/Application Support/betake/install.json",
            &paths.config_path,
        )
        .unwrap();
        let bin_dir = root.join("bin");
        populate_required_binaries(&bin_dir);
        let mut downloader = UnusedDownloader;
        let mut vars: HashMap<&str, OsString> = HashMap::new();
        vars.insert("HOME", OsString::from(&home));
        let env = |name: &str| vars.get(name).cloned();

        for args in [
            vec!["--no-service".to_owned()],
            vec![
                "--uninstall".to_owned(),
                "--purge".to_owned(),
                "--no-service".to_owned(),
            ],
        ] {
            let mut out = Vec::new();
            let mut err = Vec::new();
            let status =
                run_install_with(&args, &env, &bin_dir, &mut downloader, &mut out, &mut err);
            assert_eq!(1, status);
            assert!(out.is_empty());
            assert_eq!(
                format!(
                    "betake: betake is managed by your Nix or Home Manager configuration ({} links into /nix/store); change that configuration instead of running betake install\n",
                    paths.config_path.display()
                ),
                String::from_utf8(err).unwrap()
            );
            assert!(fs::symlink_metadata(&paths.config_path).is_ok());
        }

        fs::remove_file(&paths.config_path).unwrap();
        let elsewhere = root.join("install.json");
        fs::write(&elsewhere, "{}").unwrap();
        symlink(&elsewhere, &paths.config_path).unwrap();
        assert!(install_paths_from_env(&env, INSTALL_COMMAND).is_ok());

        fs::remove_file(&paths.config_path).unwrap();
        fs::write(&paths.config_path, "{}").unwrap();
        let resolved = install_paths_from_env(&env, INSTALL_COMMAND).unwrap();
        assert_eq!(paths.config_path, resolved.config_path);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn resolve_bin_dir_handles_nix_profile_symlinks_and_tarball_symlinks() {
        let root = scratch("bin-dir");

        let nix_store_bin = root.join("store-betake/bin");
        populate_required_binaries(&nix_store_bin);
        make_executable(&nix_store_bin.join("betake"));
        let nix_tailnet_bin = root.join("store-tailnet/bin");
        make_executable(&nix_tailnet_bin.join(OPTIONAL_TAILNET_BINARY));

        let profile_bin = root.join("profile/bin");
        fs::create_dir_all(&profile_bin).unwrap();
        for name in [
            "betake",
            "betake-broker",
            "betake-firefox-adapter",
            "betake-security-watch",
        ] {
            symlink(nix_store_bin.join(name), profile_bin.join(name)).unwrap();
        }
        symlink(
            nix_tailnet_bin.join(OPTIONAL_TAILNET_BINARY),
            profile_bin.join(OPTIONAL_TAILNET_BINARY),
        )
        .unwrap();
        assert_eq!(
            profile_bin,
            resolve_bin_dir_from(Some(&profile_bin.join("betake")))
        );

        let tarball_bin = root.join("opt/betake/bin");
        populate_required_binaries(&tarball_bin);
        make_executable(&tarball_bin.join("betake"));
        let path_bin = root.join("usr-local/bin");
        fs::create_dir_all(&path_bin).unwrap();
        let symlinked_betake = path_bin.join("betake");
        symlink(tarball_bin.join("betake"), &symlinked_betake).unwrap();
        assert_eq!(
            fs::canonicalize(&tarball_bin).unwrap(),
            resolve_bin_dir_from(Some(&symlinked_betake))
        );

        fs::remove_dir_all(&root).unwrap();
    }
}
