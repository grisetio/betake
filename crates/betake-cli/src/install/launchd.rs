use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::clock;
use crate::skill_cmd::write_atomic;

pub const BROKER_LABEL: &str = "io.griset.betake-broker";
pub const SECURITY_WATCH_LABEL: &str = "io.griset.betake-security-watch";
pub const BROKER_EXIT_TIMEOUT_SECONDS: u32 = 45;
pub const SECURITY_WATCH_INTERVAL_SECONDS: u32 = 10_800;
const LAUNCHD_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";
const SOCKET_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const SOCKET_POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerPlistConfig {
    pub broker_bin: PathBuf,
    pub socket_path: PathBuf,
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub firefox_dir: PathBuf,
    pub firefox_release_line: String,
    pub addon_paths: Vec<PathBuf>,
    pub phishing_list: Option<PathBuf>,
    pub serve_view_on_loopback: bool,
    pub tailnet_helper: Option<PathBuf>,
    pub home: PathBuf,
    pub log_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityWatchPlistConfig {
    pub watch_bin: PathBuf,
    pub data_dir: PathBuf,
    pub firefox_release_line: String,
    pub home: PathBuf,
    pub log_path: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum LaunchdError {
    #[error("cannot write {}: {source}", .path.display())]
    Write { path: PathBuf, source: io::Error },
    #[error("launchctl {action} failed for {label}: {detail}")]
    Launchctl {
        action: &'static str,
        label: String,
        detail: String,
    },
    #[error(
        "broker did not start listening at {} within 10s; check {} and run betake doctor",
        .socket_path.display(),
        .log_path.display()
    )]
    BrokerDidNotStart {
        socket_path: PathBuf,
        log_path: PathBuf,
    },
}

fn xml_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            other => escaped.push(other),
        }
    }
    escaped
}

fn render_env_dict(variables: &BTreeMap<String, String>) -> String {
    let mut lines = String::new();
    for (key, value) in variables {
        lines.push_str(&format!(
            "    <key>{}</key>\n    <string>{}</string>\n",
            xml_escape(key),
            xml_escape(value)
        ));
    }
    lines
}

pub fn render_broker_plist(config: &BrokerPlistConfig) -> String {
    let mut env = BTreeMap::new();
    env.insert(
        "BETAKE_SOCKET_PATH".to_owned(),
        config.socket_path.display().to_string(),
    );
    env.insert(
        "BETAKE_DATA_DIR".to_owned(),
        config.data_dir.display().to_string(),
    );
    env.insert(
        "BETAKE_RUNTIME_DIR".to_owned(),
        config.runtime_dir.display().to_string(),
    );
    env.insert(
        "BETAKE_FIREFOX_PATCHED_BROWSER_DIR".to_owned(),
        config.firefox_dir.display().to_string(),
    );
    env.insert(
        "BETAKE_FIREFOX_RELEASE_LINE".to_owned(),
        config.firefox_release_line.clone(),
    );
    if !config.addon_paths.is_empty() {
        let joined = config
            .addon_paths
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(":");
        env.insert("BETAKE_ADDON_PATHS".to_owned(), joined);
    }
    if let Some(phishing_list) = &config.phishing_list {
        env.insert(
            "BETAKE_UBLOCK_PHISHING_LIST".to_owned(),
            phishing_list.display().to_string(),
        );
    }
    if config.serve_view_on_loopback {
        env.insert("BETAKE_SERVE_VIEW_ON_LOOPBACK".to_owned(), "1".to_owned());
    }
    if let Some(helper) = &config.tailnet_helper {
        env.insert(
            "BETAKE_TAILNET_HELPER".to_owned(),
            helper.display().to_string(),
        );
    }
    env.insert("HOME".to_owned(), config.home.display().to_string());
    env.insert("PATH".to_owned(), LAUNCHD_PATH.to_owned());

    let lines = [
        r#"<?xml version="1.0" encoding="UTF-8"?>"#.to_owned(),
        r#"<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">"#.to_owned(),
        r#"<plist version="1.0">"#.to_owned(),
        "<dict>".to_owned(),
        "  <key>Label</key>".to_owned(),
        format!("  <string>{BROKER_LABEL}</string>"),
        "  <key>ProgramArguments</key>".to_owned(),
        "  <array>".to_owned(),
        format!(
            "    <string>{}</string>",
            xml_escape(&config.broker_bin.display().to_string())
        ),
        "  </array>".to_owned(),
        "  <key>ProcessType</key>".to_owned(),
        "  <string>Interactive</string>".to_owned(),
        "  <key>ExitTimeOut</key>".to_owned(),
        format!("  <integer>{BROKER_EXIT_TIMEOUT_SECONDS}</integer>"),
        "  <key>KeepAlive</key>".to_owned(),
        "  <true/>".to_owned(),
        "  <key>RunAtLoad</key>".to_owned(),
        "  <true/>".to_owned(),
        "  <key>StandardOutPath</key>".to_owned(),
        format!(
            "  <string>{}</string>",
            xml_escape(&config.log_path.display().to_string())
        ),
        "  <key>StandardErrorPath</key>".to_owned(),
        format!(
            "  <string>{}</string>",
            xml_escape(&config.log_path.display().to_string())
        ),
        "  <key>EnvironmentVariables</key>".to_owned(),
        "  <dict>".to_owned(),
        format!("{}  </dict>", render_env_dict(&env)),
        "</dict>".to_owned(),
        "</plist>".to_owned(),
    ];
    format!("{}\n", lines.join("\n"))
}

pub fn render_security_watch_plist(config: &SecurityWatchPlistConfig) -> String {
    let mut env = BTreeMap::new();
    env.insert(
        "BETAKE_DATA_DIR".to_owned(),
        config.data_dir.display().to_string(),
    );
    env.insert(
        "BETAKE_FIREFOX_RELEASE_LINE".to_owned(),
        config.firefox_release_line.clone(),
    );
    env.insert("HOME".to_owned(), config.home.display().to_string());
    env.insert("PATH".to_owned(), LAUNCHD_PATH.to_owned());

    let lines = [
        r#"<?xml version="1.0" encoding="UTF-8"?>"#.to_owned(),
        r#"<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">"#.to_owned(),
        r#"<plist version="1.0">"#.to_owned(),
        "<dict>".to_owned(),
        "  <key>Label</key>".to_owned(),
        format!("  <string>{SECURITY_WATCH_LABEL}</string>"),
        "  <key>ProgramArguments</key>".to_owned(),
        "  <array>".to_owned(),
        format!(
            "    <string>{}</string>",
            xml_escape(&config.watch_bin.display().to_string())
        ),
        "  </array>".to_owned(),
        "  <key>ProcessType</key>".to_owned(),
        "  <string>Background</string>".to_owned(),
        "  <key>RunAtLoad</key>".to_owned(),
        "  <true/>".to_owned(),
        "  <key>StartInterval</key>".to_owned(),
        format!("  <integer>{SECURITY_WATCH_INTERVAL_SECONDS}</integer>"),
        "  <key>StandardOutPath</key>".to_owned(),
        format!(
            "  <string>{}</string>",
            xml_escape(&config.log_path.display().to_string())
        ),
        "  <key>StandardErrorPath</key>".to_owned(),
        format!(
            "  <string>{}</string>",
            xml_escape(&config.log_path.display().to_string())
        ),
        "  <key>EnvironmentVariables</key>".to_owned(),
        "  <dict>".to_owned(),
        format!("{}  </dict>", render_env_dict(&env)),
        "</dict>".to_owned(),
        "</plist>".to_owned(),
    ];
    format!("{}\n", lines.join("\n"))
}

pub fn broker_plist_path(home: &Path) -> PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{BROKER_LABEL}.plist"))
}

pub fn security_watch_plist_path(home: &Path) -> PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{SECURITY_WATCH_LABEL}.plist"))
}

pub fn broker_log_path(home: &Path) -> PathBuf {
    home.join("Library").join("Logs").join("betake-broker.log")
}

pub fn security_watch_log_path(home: &Path) -> PathBuf {
    home.join("Library")
        .join("Logs")
        .join("betake-security-watch.log")
}

fn gui_domain() -> String {
    format!("gui/{}", rustix::process::getuid().as_raw())
}

pub fn bootout_agent(label: &str) {
    let target = format!("{}/{label}", gui_domain());
    let _ = Command::new("launchctl")
        .args(["bootout", &target])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub fn bootstrap_agent(label: &str, plist: &Path) -> Result<(), LaunchdError> {
    let domain = gui_domain();
    let output = Command::new("launchctl")
        .arg("bootstrap")
        .arg(&domain)
        .arg(plist)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| LaunchdError::Launchctl {
            action: "bootstrap",
            label: label.to_owned(),
            detail: error.to_string(),
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(LaunchdError::Launchctl {
            action: "bootstrap",
            label: label.to_owned(),
            detail: if stderr.is_empty() {
                format!("exit status {}", output.status)
            } else {
                stderr
            },
        });
    }
    Ok(())
}

pub fn install_and_reload(
    broker: &BrokerPlistConfig,
    watch: &SecurityWatchPlistConfig,
) -> Result<(PathBuf, PathBuf), LaunchdError> {
    if let Some(logs_dir) = broker.log_path.parent() {
        fs::create_dir_all(logs_dir).map_err(|source| LaunchdError::Write {
            path: logs_dir.to_path_buf(),
            source,
        })?;
    }
    let broker_plist = broker_plist_path(&broker.home);
    let watch_plist = security_watch_plist_path(&watch.home);
    write_atomic(&broker_plist, render_broker_plist(broker).as_bytes()).map_err(|source| {
        LaunchdError::Write {
            path: broker_plist.clone(),
            source,
        }
    })?;
    write_atomic(&watch_plist, render_security_watch_plist(watch).as_bytes()).map_err(
        |source| LaunchdError::Write {
            path: watch_plist.clone(),
            source,
        },
    )?;

    bootout_agent(BROKER_LABEL);
    bootout_agent(SECURITY_WATCH_LABEL);
    bootstrap_agent(BROKER_LABEL, &broker_plist)?;
    bootstrap_agent(SECURITY_WATCH_LABEL, &watch_plist)?;
    wait_for_socket(&broker.socket_path, &broker.log_path, SOCKET_WAIT_TIMEOUT)?;
    Ok((broker_plist, watch_plist))
}

pub fn wait_for_socket(
    socket_path: &Path,
    log_path: &Path,
    timeout: Duration,
) -> Result<(), LaunchdError> {
    let start = clock::monotonic_now();
    loop {
        if UnixStream::connect(socket_path).is_ok() {
            return Ok(());
        }
        if start.elapsed() >= timeout {
            return Err(LaunchdError::BrokerDidNotStart {
                socket_path: socket_path.to_path_buf(),
                log_path: log_path.to_path_buf(),
            });
        }
        clock::sleep(SOCKET_POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        BrokerPlistConfig, SecurityWatchPlistConfig, render_broker_plist,
        render_security_watch_plist,
    };

    #[test]
    fn broker_plist_contains_required_launchd_keys_and_loopback_default() {
        let config = BrokerPlistConfig {
            broker_bin: PathBuf::from("/usr/local/bin/betake-broker"),
            socket_path: PathBuf::from("/Users/a&b/Library/Caches/betake/runtime/broker.sock"),
            data_dir: PathBuf::from("/Users/a&b/.local/share/betake"),
            runtime_dir: PathBuf::from("/Users/a&b/Library/Caches/betake/runtime"),
            firefox_dir: PathBuf::from("/opt/betake/firefox"),
            firefox_release_line: "rapid".to_owned(),
            addon_paths: vec![
                PathBuf::from("/opt/addons/ublock-origin"),
                PathBuf::from("/opt/addons/consent-o-matic"),
            ],
            phishing_list: Some(PathBuf::from("/opt/assets/phishing-filter.txt")),
            serve_view_on_loopback: true,
            tailnet_helper: Some(PathBuf::from("/usr/local/bin/betake-tailnet")),
            home: PathBuf::from("/Users/a&b"),
            log_path: PathBuf::from("/Users/a&b/Library/Logs/betake-broker.log"),
        };

        let xml = render_broker_plist(&config);
        assert!(xml.contains("<string>io.griset.betake-broker</string>"));
        assert!(xml.contains("<key>ProcessType</key>\n  <string>Interactive</string>"));
        assert!(xml.contains("<key>ExitTimeOut</key>\n  <integer>45</integer>"));
        assert!(xml.contains("<key>KeepAlive</key>\n  <true/>"));
        assert!(xml.contains("<key>RunAtLoad</key>\n  <true/>"));
        assert!(xml.contains("<key>BETAKE_SERVE_VIEW_ON_LOOPBACK</key>\n    <string>1</string>"));
        assert!(xml.contains("<key>BETAKE_ADDON_PATHS</key>\n    <string>/opt/addons/ublock-origin:/opt/addons/consent-o-matic</string>"));
        assert!(xml.contains(
            "<key>BETAKE_TAILNET_HELPER</key>\n    <string>/usr/local/bin/betake-tailnet</string>"
        ));
        assert!(xml.contains("/Users/a&amp;b/Library/Caches/betake/runtime/broker.sock"));
        assert!(
            xml.contains("<key>PATH</key>\n    <string>/usr/bin:/bin:/usr/sbin:/sbin</string>")
        );

        let mut tailnet_config = config;
        tailnet_config.serve_view_on_loopback = false;
        let tailnet_xml = render_broker_plist(&tailnet_config);
        assert!(!tailnet_xml.contains("BETAKE_SERVE_VIEW_ON_LOOPBACK"));
    }

    #[test]
    fn security_watch_plist_runs_every_three_hours_in_background() {
        let config = SecurityWatchPlistConfig {
            watch_bin: PathBuf::from("/usr/local/bin/betake-security-watch"),
            data_dir: PathBuf::from("/Users/tester/.local/share/betake"),
            firefox_release_line: "rapid".to_owned(),
            home: PathBuf::from("/Users/tester"),
            log_path: PathBuf::from("/Users/tester/Library/Logs/betake-security-watch.log"),
        };

        let xml = render_security_watch_plist(&config);
        assert!(xml.contains("<string>io.griset.betake-security-watch</string>"));
        assert!(xml.contains("<key>ProcessType</key>\n  <string>Background</string>"));
        assert!(xml.contains("<key>RunAtLoad</key>\n  <true/>"));
        assert!(xml.contains("<key>StartInterval</key>\n  <integer>10800</integer>"));
        assert!(xml.contains("<key>BETAKE_FIREFOX_RELEASE_LINE</key>\n    <string>rapid</string>"));
        assert!(xml.contains("/Users/tester/Library/Logs/betake-security-watch.log"));
    }
}
