pub mod assets;
pub mod launchd;

use std::ffi::OsString;
use std::fs::{self, DirBuilder, Permissions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use betake_client::install_config::{
    DEFAULT_RELEASE_LINE, INSTALL_CONFIG_FORMAT, InstallConfig, InstallConfigError, config_path_for,
};
use betake_installation::ReleaseLine;

use crate::clock;
use crate::install::assets::{
    AssetError, Downloader, HttpsDownloader, discover_addons, download_firefox_from_release,
    provision_phishing_list, provision_pinned_addons, unpack_firefox_archive,
    validate_patched_firefox,
};
use crate::install::launchd::{
    BROKER_LABEL, BrokerPlistConfig, LaunchdError, SECURITY_WATCH_LABEL, SecurityWatchPlistConfig,
    bootout_agent, broker_log_path, broker_plist_path, install_and_reload, security_watch_log_path,
    security_watch_plist_path,
};
use crate::run::{FAILURE_STATUS, USAGE_STATUS, print};

pub const INSTALL_COMMAND: &str = "install";
pub const MAX_SOCKET_PATH_BYTES: usize = 100;
const PRIVATE_DIR_MODE: u32 = 0o700;

pub const INSTALL_HELP: &str = "Usage:\n  betake install [--firefox-dir PATH | --firefox-archive PATH | --release TAG] [--addons-dir PATH] [--phishing-list PATH] [--tailnet] [--no-service]\n  betake install --uninstall [--purge] [--no-service]\n  betake help [COMMAND...]\n\nMaintenance commands:\n  betake install [OPTIONS]\n      Provision patched Firefox, add-ons, phishing list, install.json, and macOS LaunchAgents (loopback handoff by default; pass --tailnet for Tailscale handoff).\n";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallOptions {
    pub firefox_dir: Option<PathBuf>,
    pub firefox_archive: Option<PathBuf>,
    pub release_tag: Option<String>,
    pub addons_dir: Option<PathBuf>,
    pub phishing_list: Option<PathBuf>,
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
    #[error("HOME is not set; set HOME and run betake install again")]
    HomeUnset,
    #[error(
        "socket path {} is {} bytes, exceeding the {MAX_SOCKET_PATH_BYTES}-byte macOS limit; set BETAKE_SOCKET_PATH to a shorter path",
        .path.display(),
        .bytes
    )]
    SocketPathTooLong { path: PathBuf, bytes: usize },
    #[error("required binary {name} not found beside betake in {}", .bin_dir.display())]
    MissingBinary {
        name: &'static str,
        bin_dir: PathBuf,
    },
    #[error("cannot create directory {}: {source}", .path.display())]
    Directory { path: PathBuf, source: io::Error },
    #[error("cannot remove {}: {source}", .path.display())]
    Remove { path: PathBuf, source: io::Error },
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
    pub fn for_home(home: &Path, xdg_config_home: Option<&Path>, macos: bool) -> Self {
        let data_dir = home.join(".local").join("share").join("betake");
        let runtime_dir = if macos {
            home.join("Library")
                .join("Caches")
                .join("betake")
                .join("runtime")
        } else {
            home.join(".cache").join("betake").join("runtime")
        };
        let socket_path = runtime_dir.join("broker.sock");
        let config_path = config_path_for(home, xdg_config_home, macos);
        let support_dir = config_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home.join(".config").join("betake"));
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

fn sibling_executable(bin_dir: &Path, name: &str) -> Option<PathBuf> {
    let path = bin_dir.join(name);
    let metadata = fs::metadata(&path).ok()?;
    (metadata.is_file() && metadata.permissions().mode() & 0o111 != 0).then_some(path)
}

fn remove_file_if_present(path: &Path) -> Result<bool, InstallError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(InstallError::Remove {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn remove_dir_if_present(path: &Path) -> Result<bool, InstallError> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(InstallError::Remove {
            path: path.to_path_buf(),
            source,
        }),
    }
}

pub fn execute_uninstall(
    options: &InstallOptions,
    paths: &InstallPaths,
) -> Result<String, InstallError> {
    let mut lines = Vec::new();
    if cfg!(target_os = "macos") && !options.no_service {
        bootout_agent(BROKER_LABEL);
        bootout_agent(SECURITY_WATCH_LABEL);
        lines.push("unloaded launchd agents".to_owned());
    }
    for plist in [
        broker_plist_path(&paths.home),
        security_watch_plist_path(&paths.home),
    ] {
        if remove_file_if_present(&plist)? {
            lines.push(format!("removed {}", plist.display()));
        }
    }
    if remove_file_if_present(&paths.config_path)? {
        lines.push(format!("removed {}", paths.config_path.display()));
    }
    if options.purge {
        for dir in [
            paths.data_dir.clone(),
            paths
                .runtime_dir
                .parent()
                .map_or_else(|| paths.runtime_dir.clone(), Path::to_path_buf),
            paths.support_dir.clone(),
        ] {
            if remove_dir_if_present(&dir)? {
                lines.push(format!("purged {}", dir.display()));
            }
        }
    } else {
        lines.push(format!(
            "kept profile data at {} (pass --purge to remove)",
            paths.data_dir.display()
        ));
    }
    Ok(format!("{}\n", lines.join("\n")))
}

pub fn execute_install(
    options: &InstallOptions,
    paths: &InstallPaths,
    bin_dir: &Path,
    downloader: &mut dyn Downloader,
) -> Result<String, InstallError> {
    if options.uninstall {
        return execute_uninstall(options, paths);
    }

    let socket_bytes = paths.socket_path.as_os_str().as_bytes().len();
    if socket_bytes > MAX_SOCKET_PATH_BYTES {
        return Err(InstallError::SocketPathTooLong {
            path: paths.socket_path.clone(),
            bytes: socket_bytes,
        });
    }

    ensure_private_dir(&paths.data_dir)?;
    ensure_private_dir(&paths.runtime_dir)?;
    ensure_private_dir(&paths.support_dir)?;
    fs::create_dir_all(&paths.assets_dir).map_err(|source| InstallError::Directory {
        path: paths.assets_dir.clone(),
        source,
    })?;

    let release_line = ReleaseLine::Rapid;
    let (firefox_dir, patched_release) = if let Some(dir) = &options.firefox_dir {
        let release = validate_patched_firefox(dir, release_line)?;
        (dir.clone(), release)
    } else if let Some(archive) = &options.firefox_archive {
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

    let addon_paths = match &options.addons_dir {
        Some(dir) => discover_addons(dir)?,
        None => provision_pinned_addons(&paths.assets_dir, downloader)?,
    };

    let phishing_list = provision_phishing_list(
        &paths.assets_dir,
        options.phishing_list.as_deref(),
        downloader,
    )?;

    let tailnet_helper = sibling_executable(bin_dir, "betake-tailnet");
    let serve_view_on_loopback = !options.tailnet;

    let config = InstallConfig {
        format: INSTALL_CONFIG_FORMAT,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        installed_at: clock::wall_isoformat(),
        socket_path: paths.socket_path.display().to_string(),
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
        release_tag: options.release_tag.clone(),
    };
    config.write(&paths.config_path)?;

    let mut summary = vec![
        format!("installed betake {}", env!("CARGO_PKG_VERSION")),
        format!("config: {}", paths.config_path.display()),
        format!("socket: {}", paths.socket_path.display()),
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
        let broker_bin = sibling_executable(bin_dir, "betake-broker").ok_or_else(|| {
            InstallError::MissingBinary {
                name: "betake-broker",
                bin_dir: bin_dir.to_path_buf(),
            }
        })?;
        let watch_bin = sibling_executable(bin_dir, "betake-security-watch").ok_or_else(|| {
            InstallError::MissingBinary {
                name: "betake-security-watch",
                bin_dir: bin_dir.to_path_buf(),
            }
        })?;
        if cfg!(target_os = "macos") {
            let broker_plist = BrokerPlistConfig {
                broker_bin,
                socket_path: paths.socket_path.clone(),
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
    home: Option<OsString>,
    xdg_config_home: Option<OsString>,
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
    let Some(home) = home.filter(|value| !value.is_empty()) else {
        let _ = writeln!(err, "betake: {}", InstallError::HomeUnset);
        return FAILURE_STATUS;
    };
    let xdg = xdg_config_home
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let paths = InstallPaths::for_home(Path::new(&home), xdg.as_deref(), cfg!(target_os = "macos"));
    match execute_install(&options, &paths, bin_dir, downloader) {
        Ok(summary) => print(out, &summary),
        Err(error) => {
            let _ = writeln!(err, "betake: {error}");
            FAILURE_STATUS
        }
    }
}

pub fn run_install(tokens: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let bin_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let mut downloader = HttpsDownloader::from_environment();
    run_install_with(
        tokens,
        std::env::var_os("HOME"),
        std::env::var_os("XDG_CONFIG_HOME"),
        &bin_dir,
        &mut downloader,
        out,
        err,
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use betake_client::install_config::InstallConfig;
    use betake_firefox::launch::Platform;

    use super::{
        InstallArgError, InstallOptions, InstallPaths, execute_install, parse_install_args,
        run_install_with,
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
    }

    #[test]
    fn install_with_no_service_writes_config_and_uninstall_cleans_up() {
        let root = scratch("e2e");
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let bin_dir = root.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let helper = bin_dir.join("betake-tailnet");
        fs::write(&helper, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&helper, Permissions::from_mode(0o755)).unwrap();

        let firefox_dir = create_fake_patched_firefox(&root);
        let addons_dir = create_fake_addons(&root);
        let phishing = root.join("phishing.txt");
        fs::write(&phishing, b"bad.invalid\n").unwrap();

        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut downloader = UnusedDownloader;
        let status = run_install_with(
            &[
                "--firefox-dir".to_owned(),
                firefox_dir.display().to_string(),
                "--addons-dir".to_owned(),
                addons_dir.display().to_string(),
                "--phishing-list".to_owned(),
                phishing.display().to_string(),
                "--no-service".to_owned(),
            ],
            Some(OsString::from(&home)),
            None,
            &bin_dir,
            &mut downloader,
            &mut out,
            &mut err,
        );
        assert_eq!(0, status, "stderr: {}", String::from_utf8_lossy(&err));
        let summary = String::from_utf8(out).unwrap();
        assert!(summary.contains("handoff: loopback"));
        assert!(summary.contains("service: skipped (--no-service)"));

        let paths = InstallPaths::for_home(&home, None, cfg!(target_os = "macos"));
        let config = InstallConfig::read(&paths.config_path).unwrap();
        assert!(config.serve_view_on_loopback);
        assert_eq!(Some(firefox_dir.display().to_string()), config.firefox_dir);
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
            Some(OsString::from(&home)),
            None,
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
            Some(OsString::from(&home)),
            None,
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
    fn install_rejects_socket_path_longer_than_hundred_bytes() {
        let root = scratch("long-socket");
        let deep_home = root.join("a".repeat(80));
        let paths = InstallPaths::for_home(&deep_home, None, true);
        let mut downloader = UnusedDownloader;
        let err = execute_install(
            &InstallOptions {
                no_service: true,
                ..InstallOptions::default()
            },
            &paths,
            &root,
            &mut downloader,
        )
        .unwrap_err();
        assert!(err.to_string().contains("exceeding the 100-byte"));
        fs::remove_dir_all(&root).unwrap();
    }
}
