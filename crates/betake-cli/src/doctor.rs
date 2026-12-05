use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use betake_client::install_config::{
    DEFAULT_RELEASE_LINE, InstallConfig, default_config_path_with,
};
use betake_client::{DispatchError, ParsedCommand as ClientCommand, Usage, dispatch_to};
use betake_installation::ReleaseLine;
use betake_protocol::{Object, Value};
use betake_registry::{Installed, Operation};
use betake_security_watch::clock as watch_clock;
use betake_security_watch::hold::{
    UnknownSource, WarningReason, evaluate, parse_watch_state, watch_state_path,
};
use betake_security_watch::pydate::{Instant, Span};
use betake_security_watch::version::{
    FirefoxVersion as WatchFirefoxVersion, ReleaseLine as WatchReleaseLine,
};

use crate::install::MAX_SOCKET_PATH_BYTES;
use crate::install::assets::{ValidatedFirefox, validate_addon_dir, validate_patched_firefox};
use crate::run::{FAILURE_STATUS, USAGE_STATUS, print, skill_usage};
use crate::skill::render_skill;
use crate::skill_cmd::{AGENT_SKILL_ROOTS, skill_file_in};

pub const DOCTOR_COMMAND: &str = "doctor";
const REQUIRED_BINARIES: [&str; 3] = [
    "betake-broker",
    "betake-firefox-adapter",
    "betake-security-watch",
];
const OPTIONAL_TAILNET_BINARY: &str = "betake-tailnet";
const STALE_WATCH_SPAN: Span = Span::hours(24);

pub const DOCTOR_HELP: &str = "Usage:\n  betake doctor\n  betake help [COMMAND...]\n\nMaintenance commands:\n  betake doctor\n      Check betake binaries, configuration, patched Firefox manifest, add-ons, broker liveness, security watch state, and agent skill installation.\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

impl CheckStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub name: &'static str,
    pub status: CheckStatus,
    pub detail: String,
    pub fix: Option<String>,
}

impl CheckResult {
    fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: CheckStatus::Ok,
            detail: detail.into(),
            fix: None,
        }
    }

    fn warn(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            name,
            status: CheckStatus::Warn,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }

    fn fail(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            name,
            status: CheckStatus::Fail,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }

    pub fn format_line(&self) -> String {
        match &self.fix {
            Some(fix) => format!(
                "{:<4} {}: {} (fix: {fix})",
                self.status.label(),
                self.name,
                self.detail
            ),
            None => format!("{:<4} {}: {}", self.status.label(), self.name, self.detail),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    pub checks: Vec<CheckResult>,
}

impl DoctorReport {
    pub fn healthy(&self) -> bool {
        self.checks
            .iter()
            .all(|check| check.status != CheckStatus::Fail)
    }

    pub fn render(&self) -> String {
        let mut text = String::new();
        for check in &self.checks {
            text.push_str(&check.format_line());
            text.push('\n');
        }
        text
    }
}

struct ResolvedConfig {
    socket_path: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    runtime_dir: Option<PathBuf>,
    firefox_dir: Option<PathBuf>,
    firefox_release_line: String,
    addon_paths: Vec<PathBuf>,
    disable_addons: bool,
    phishing_list: Option<PathBuf>,
    loopback: bool,
    config_file: Option<PathBuf>,
    config_error: Option<String>,
    loaded_from_file: bool,
}

fn non_empty_env(env: &dyn Fn(&str) -> Option<OsString>, name: &str) -> Option<OsString> {
    env(name).filter(|value| !value.is_empty())
}

fn env_present(env: &dyn Fn(&str) -> Option<OsString>, name: &str) -> Option<Option<OsString>> {
    env(name).map(|value| (!value.is_empty()).then_some(value))
}

fn resolve_path_field(
    env: &dyn Fn(&str) -> Option<OsString>,
    var_name: &str,
    from_config: Option<&str>,
) -> Option<PathBuf> {
    match env_present(env, var_name) {
        Some(Some(value)) => Some(PathBuf::from(value)),
        Some(None) => None,
        None => from_config
            .filter(|value| !value.is_empty())
            .map(PathBuf::from),
    }
}

fn resolve_config(env: &dyn Fn(&str) -> Option<OsString>) -> ResolvedConfig {
    let config_file = default_config_path_with(|name| env(name));
    let mut config_error = None;
    let file_config = match &config_file {
        Some(path) if path.exists() => match InstallConfig::read(path) {
            Ok(config) => Some(config),
            Err(error) => {
                config_error = Some(error.to_string());
                None
            }
        },
        Some(_) | None => None,
    };

    let socket_path = resolve_path_field(
        env,
        "BETAKE_SOCKET_PATH",
        file_config.as_ref().map(|cfg| cfg.socket_path.as_str()),
    );
    let data_dir = resolve_path_field(
        env,
        "BETAKE_DATA_DIR",
        file_config.as_ref().map(|cfg| cfg.data_dir.as_str()),
    );
    let runtime_dir = resolve_path_field(
        env,
        "BETAKE_RUNTIME_DIR",
        file_config.as_ref().map(|cfg| cfg.runtime_dir.as_str()),
    );
    let firefox_dir = resolve_path_field(
        env,
        "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
        file_config
            .as_ref()
            .and_then(|cfg| cfg.firefox_dir.as_deref()),
    );
    let firefox_release_line = non_empty_env(env, "BETAKE_FIREFOX_RELEASE_LINE")
        .and_then(|value| value.into_string().ok())
        .or_else(|| {
            file_config
                .as_ref()
                .map(|cfg| cfg.firefox_release_line.clone())
        })
        .unwrap_or_else(|| DEFAULT_RELEASE_LINE.to_owned());

    let disable_addons =
        non_empty_env(env, "BETAKE_DISABLE_ADDONS").is_some_and(|value| value == "1");
    let addon_paths = match env_present(env, "BETAKE_ADDON_PATHS") {
        Some(Some(value)) => value
            .to_string_lossy()
            .split(':')
            .filter(|entry| !entry.is_empty())
            .map(PathBuf::from)
            .collect(),
        Some(None) => Vec::new(),
        None => file_config
            .as_ref()
            .map(|cfg| cfg.addon_paths.iter().map(PathBuf::from).collect())
            .unwrap_or_default(),
    };
    let phishing_list = resolve_path_field(
        env,
        "BETAKE_UBLOCK_PHISHING_LIST",
        file_config
            .as_ref()
            .and_then(|cfg| cfg.phishing_list.as_deref()),
    );
    let loopback = match env_present(env, "BETAKE_SERVE_VIEW_ON_LOOPBACK") {
        Some(Some(value)) => value == "1",
        Some(None) => false,
        None => file_config
            .as_ref()
            .is_none_or(|cfg| cfg.serve_view_on_loopback),
    };

    ResolvedConfig {
        socket_path,
        data_dir,
        runtime_dir,
        firefox_dir,
        firefox_release_line,
        addon_paths,
        disable_addons,
        phishing_list,
        loopback,
        config_file,
        config_error,
        loaded_from_file: file_config.is_some(),
    }
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

fn check_binaries(bin_dir: &Path, loopback: bool) -> CheckResult {
    let mut missing: Vec<&str> = REQUIRED_BINARIES
        .iter()
        .copied()
        .filter(|name| !is_executable_file(&bin_dir.join(name)))
        .collect();
    let has_tailnet = is_executable_file(&bin_dir.join(OPTIONAL_TAILNET_BINARY));
    if !loopback && !has_tailnet {
        missing.push(OPTIONAL_TAILNET_BINARY);
    }
    if !missing.is_empty() {
        return CheckResult::fail(
            "binaries",
            format!("missing {} in {}", missing.join(", "), bin_dir.display()),
            format!(
                "reinstall betake so {} sit beside betake in {}",
                missing.join(", "),
                bin_dir.display()
            ),
        );
    }
    let tailnet_note = if has_tailnet {
        format!(", {OPTIONAL_TAILNET_BINARY}")
    } else {
        format!(" ({OPTIONAL_TAILNET_BINARY} absent, optional for loopback)")
    };
    CheckResult::ok(
        "binaries",
        format!("{}{tailnet_note}", REQUIRED_BINARIES.join(", ")),
    )
}

fn check_config(resolved: &ResolvedConfig) -> CheckResult {
    if let Some(error) = &resolved.config_error {
        return CheckResult::fail(
            "config",
            error.clone(),
            "run betake install to regenerate install.json",
        );
    }
    let mut missing = Vec::new();
    if resolved.socket_path.is_none() {
        missing.push("socket_path");
    }
    if resolved.data_dir.is_none() {
        missing.push("data_dir");
    }
    if resolved.runtime_dir.is_none() {
        missing.push("runtime_dir");
    }
    if resolved.firefox_dir.is_none() {
        missing.push("firefox_dir");
    }
    if !missing.is_empty() {
        return CheckResult::fail(
            "config",
            format!("missing {}", missing.join(", ")),
            "run betake install (or set BETAKE_SOCKET_PATH, BETAKE_DATA_DIR, BETAKE_RUNTIME_DIR, BETAKE_FIREFOX_PATCHED_BROWSER_DIR)",
        );
    }
    if let Some(socket) = &resolved.socket_path {
        let len = socket.as_os_str().as_bytes().len();
        if len > MAX_SOCKET_PATH_BYTES {
            return CheckResult::fail(
                "config",
                format!(
                    "socket_path {} is {len} bytes (limit {MAX_SOCKET_PATH_BYTES})",
                    socket.display()
                ),
                "set BETAKE_SOCKET_PATH to a shorter path",
            );
        }
    }
    let source = match (&resolved.config_file, resolved.loaded_from_file) {
        (Some(path), true) => format!("install.json ({})", path.display()),
        _ => "environment".to_owned(),
    };
    let socket_shown = resolved
        .socket_path
        .as_ref()
        .map_or_else(String::new, |path| path.display().to_string());
    let data_shown = resolved
        .data_dir
        .as_ref()
        .map_or_else(String::new, |path| path.display().to_string());
    CheckResult::ok(
        "config",
        format!("source={source}, socket={socket_shown}, data={data_shown}"),
    )
}

fn parse_release_line(text: &str) -> Option<(ReleaseLine, WatchReleaseLine)> {
    match text {
        "rapid" => Some((ReleaseLine::Rapid, WatchReleaseLine::Rapid)),
        "esr" => Some((ReleaseLine::Esr, WatchReleaseLine::Esr)),
        _ => None,
    }
}

fn check_firefox(resolved: &ResolvedConfig) -> (CheckResult, Option<ValidatedFirefox>) {
    let Some(firefox_dir) = &resolved.firefox_dir else {
        return (
            CheckResult::fail(
                "firefox",
                "firefox_dir is not configured",
                "run betake install --firefox-dir PATH",
            ),
            None,
        );
    };
    let Some((line, _)) = parse_release_line(&resolved.firefox_release_line) else {
        return (
            CheckResult::fail(
                "firefox",
                format!("unknown release line '{}'", resolved.firefox_release_line),
                "set BETAKE_FIREFOX_RELEASE_LINE to rapid or esr",
            ),
            None,
        );
    };
    match validate_patched_firefox(firefox_dir, line) {
        Ok(validated) => (
            CheckResult::ok(
                "firefox",
                format!(
                    "{} ({}) at {}",
                    validated.version,
                    validated.line.as_str(),
                    validated.app.display()
                ),
            ),
            Some(validated),
        ),
        Err(error) => (
            CheckResult::fail(
                "firefox",
                error.to_string(),
                "run betake install --firefox-dir PATH with a patched Firefox build",
            ),
            None,
        ),
    }
}

fn check_addons(resolved: &ResolvedConfig) -> CheckResult {
    if resolved.disable_addons {
        return CheckResult::ok("addons", "disabled via BETAKE_DISABLE_ADDONS=1");
    }
    let mut problems = Vec::new();
    if resolved.addon_paths.is_empty() {
        problems.push("no add-on directories configured".to_owned());
    } else {
        for dir in &resolved.addon_paths {
            if let Err(error) = validate_addon_dir(dir) {
                problems.push(error.to_string());
            }
        }
    }
    match &resolved.phishing_list {
        None => problems.push("phishing-filter.txt is not configured".to_owned()),
        Some(path) => match fs::metadata(path) {
            Ok(meta) if meta.is_file() && meta.len() > 0 => {}
            Ok(_) => problems.push(format!("{} is empty or not a regular file", path.display())),
            Err(error) => problems.push(format!("{}: {error}", path.display())),
        },
    }
    if !problems.is_empty() {
        return CheckResult::fail(
            "addons",
            problems.join("; "),
            "run betake install to provision add-ons and phishing-filter.txt",
        );
    }
    let list_shown = resolved
        .phishing_list
        .as_ref()
        .map_or_else(String::new, |path| path.display().to_string());
    CheckResult::ok(
        "addons",
        format!(
            "{} add-on(s) valid; phishing list at {list_shown}",
            resolved.addon_paths.len()
        ),
    )
}

fn probe_operation(
    socket_path: &Path,
    operation: Operation,
    usage: &Usage,
) -> Result<Object, DispatchError> {
    let command = ClientCommand {
        operation,
        arguments: Object::new(),
        json: false,
        debug: false,
    };
    dispatch_to(socket_path, &command, usage).map(|succeeded| succeeded.result)
}

fn first_report_line(result: &Object) -> Option<String> {
    match result.get("report") {
        Some(Value::String(report)) => report
            .to_utf8()
            .and_then(|text| text.lines().next().map(str::to_owned)),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Array(_)
            | Value::Object(_),
        )
        | None => None,
    }
}

fn check_broker(resolved: &ResolvedConfig, installed: Installed) -> CheckResult {
    let Some(socket_path) = &resolved.socket_path else {
        return CheckResult::fail(
            "broker",
            "socket_path is not configured",
            "run betake install",
        );
    };
    let Some(usage) = skill_usage(installed) else {
        return CheckResult::fail("broker", "could not compute skill hash", "reinstall betake");
    };
    let view = match probe_operation(socket_path, Operation::ViewStatus, &usage) {
        Ok(result) => result,
        Err(DispatchError::Local(reason)) => {
            return CheckResult::fail(
                "broker",
                String::from_utf16_lossy(reason.units()),
                "start betake-broker or run betake install",
            );
        }
        Err(DispatchError::Operation(failure)) => {
            return CheckResult::fail(
                "broker",
                format!("view status failed ({}): {}", failure.code, failure.detail),
                "check ~/Library/Logs/betake-broker.log and restart betake-broker",
            );
        }
    };
    let security = match probe_operation(socket_path, Operation::SecurityStatus, &usage) {
        Ok(result) => result,
        Err(DispatchError::Local(reason)) => {
            return CheckResult::fail(
                "broker",
                format!(
                    "security status failed: {}",
                    String::from_utf16_lossy(reason.units())
                ),
                "check ~/Library/Logs/betake-broker.log and restart betake-broker",
            );
        }
        Err(DispatchError::Operation(failure)) => {
            return CheckResult::fail(
                "broker",
                format!(
                    "security status failed ({}): {}",
                    failure.code, failure.detail
                ),
                "check ~/Library/Logs/betake-broker.log and restart betake-broker",
            );
        }
    };
    let view_summary = first_report_line(&view).unwrap_or_else(|| "ok".to_owned());
    let security_warning = matches!(security.get("warning"), Some(Value::Bool(true)));
    let security_note = if security_warning {
        "security warning active"
    } else {
        "security ok"
    };
    CheckResult::ok(
        "broker",
        format!(
            "alive at {} (view: {view_summary}; {security_note})",
            socket_path.display()
        ),
    )
}

fn check_security_watch(
    resolved: &ResolvedConfig,
    bin_dir: &Path,
    validated: Option<&ValidatedFirefox>,
    now: Instant,
) -> CheckResult {
    let Some(data_dir) = &resolved.data_dir else {
        return CheckResult::warn(
            "security-watch",
            "missing (data_dir is not configured)",
            "run betake install",
        );
    };
    let watch_bin = bin_dir.join("betake-security-watch");
    let run_fix = format!(
        "BETAKE_DATA_DIR={} {}",
        data_dir.display(),
        watch_bin.display()
    );
    let state_path = watch_state_path(data_dir);
    let bytes = match fs::read(&state_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return CheckResult::warn(
                "security-watch",
                format!("missing ({} not found)", state_path.display()),
                run_fix,
            );
        }
        Err(error) => {
            return CheckResult::fail(
                "security-watch",
                format!("cannot read {}: {error}", state_path.display()),
                run_fix,
            );
        }
    };
    let state = match parse_watch_state(&bytes) {
        Ok(state) => state,
        Err(error) => {
            return CheckResult::fail(
                "security-watch",
                format!("unreadable state at {}: {error}", state_path.display()),
                run_fix,
            );
        }
    };

    if let Some(validated) = validated
        && let Some((_, watch_line)) = parse_release_line(&resolved.firefox_release_line)
        && let Ok(running) = WatchFirefoxVersion::parse(&validated.version)
    {
        let standing = evaluate(watch_line, &running, Some(&state), now, true);
        if let Some(reason) = standing.warning_reason {
            let reason_text = match reason {
                WarningReason::ExploitedInTheWild => "exploited vulnerability fixed upstream",
                WarningReason::ToleranceSpent => "running build is more than 7 days behind",
            };
            let newest = standing
                .newest
                .as_ref()
                .map_or_else(|| "unknown".to_owned(), ToString::to_string);
            return CheckResult::fail(
                "security-watch",
                format!(
                    "warning: running {}, newest {newest} ({reason_text})",
                    standing.running
                ),
                "update patched Firefox and run betake install",
            );
        }
        let checked = standing
            .checked_at
            .map_or_else(|| "never".to_owned(), Instant::isoformat);
        let newest = standing
            .newest
            .as_ref()
            .map_or_else(|| "unknown".to_owned(), ToString::to_string);
        if standing.unknown.contains(&UnknownSource::Releases)
            || standing.unknown.contains(&UnknownSource::Advisories)
        {
            return CheckResult::warn(
                "security-watch",
                format!("stale (checked_at={checked}, newest={newest})"),
                run_fix,
            );
        }
        return CheckResult::ok(
            "security-watch",
            format!("fresh (checked_at={checked}, newest={newest})"),
        );
    }

    match state.releases_checked_at {
        None => CheckResult::warn("security-watch", "stale (never checked)", run_fix),
        Some(checked) => {
            let failed_after = state
                .releases_failed_at
                .is_some_and(|failed| failed > checked);
            if failed_after || now.since(checked) > STALE_WATCH_SPAN {
                CheckResult::warn(
                    "security-watch",
                    format!("stale (checked_at={})", checked.isoformat()),
                    run_fix,
                )
            } else {
                CheckResult::ok(
                    "security-watch",
                    format!("fresh (checked_at={})", checked.isoformat()),
                )
            }
        }
    }
}

fn check_skill(home: Option<&Path>, installed: Installed) -> CheckResult {
    let Some(home) = home else {
        return CheckResult::warn(
            "skill",
            "HOME is not set",
            "set HOME and run betake skill --install",
        );
    };
    let expected = render_skill(installed);
    let mut up_to_date = Vec::new();
    let mut outdated = Vec::new();
    for root in AGENT_SKILL_ROOTS {
        let path = skill_file_in(home, root);
        if let Ok(existing) = fs::read_to_string(&path) {
            if existing == expected {
                up_to_date.push(path.display().to_string());
            } else {
                outdated.push(path.display().to_string());
            }
        }
    }
    if !outdated.is_empty() {
        return CheckResult::warn(
            "skill",
            format!("outdated at {}", outdated.join(", ")),
            "run betake skill --install",
        );
    }
    if !up_to_date.is_empty() {
        return CheckResult::ok("skill", format!("up to date at {}", up_to_date.join(", ")));
    }
    CheckResult::warn(
        "skill",
        "not installed in ~/.claude or ~/.codex",
        "run betake skill --install",
    )
}

pub fn evaluate_doctor(
    env: &dyn Fn(&str) -> Option<OsString>,
    bin_dir: &Path,
    installed: Installed,
    now: Instant,
) -> DoctorReport {
    let resolved = resolve_config(env);
    let home = non_empty_env(env, "HOME").map(PathBuf::from);
    let binaries = check_binaries(bin_dir, resolved.loopback);
    let config = check_config(&resolved);
    let (firefox, validated) = check_firefox(&resolved);
    let addons = check_addons(&resolved);
    let broker = check_broker(&resolved, installed);
    let watch = check_security_watch(&resolved, bin_dir, validated.as_ref(), now);
    let skill = check_skill(home.as_deref(), installed);
    DoctorReport {
        checks: vec![binaries, config, firefox, addons, broker, watch, skill],
    }
}

pub fn run_doctor_with(
    tokens: &[String],
    env: &dyn Fn(&str) -> Option<OsString>,
    bin_dir: &Path,
    installed: Installed,
    now: Instant,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    if let Some(unexpected) = tokens.first() {
        if unexpected.starts_with('-') {
            let _ = writeln!(err, "betake: error: unrecognized option: {unexpected}");
        } else {
            let _ = writeln!(
                err,
                "betake: error: positional arguments do not match the command syntax"
            );
        }
        return USAGE_STATUS;
    }
    let report = evaluate_doctor(env, bin_dir, installed, now);
    let printed = print(out, &report.render());
    if printed != 0 {
        return printed;
    }
    if report.healthy() { 0 } else { FAILURE_STATUS }
}

pub fn run_doctor(
    tokens: &[String],
    installed: Installed,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let bin_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    run_doctor_with(
        tokens,
        &|name| std::env::var_os(name),
        &bin_dir,
        installed,
        watch_clock::now(),
        out,
        err,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::fs::{self, Permissions};
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    use betake_client::install_config::{
        DEFAULT_RELEASE_LINE, INSTALL_CONFIG_FORMAT, InstallConfig, default_config_path_with,
    };
    use betake_firefox::launch::Platform;
    use betake_protocol::{
        Accepted, FrameDecoder, Major, Message, Minor, NonEmptyText, Object, Outcome,
        ProtocolVersion, RequestId, TerminalResult, Value, Welcome,
    };
    use betake_registry::Installed;
    use betake_security_watch::hold::{
        AdvisoryVerdict, WatchState, WatchedRelease, watch_state_path,
    };
    use betake_security_watch::pydate::{Date, Span};
    use betake_security_watch::pyjson::PyStr;
    use betake_security_watch::releases::UpstreamRelease;
    use betake_security_watch::version::{
        FirefoxVersion as WatchFirefoxVersion, ReleaseLine as WatchReleaseLine,
    };

    use super::{CheckStatus, evaluate_doctor, run_doctor_with};
    use crate::skill::render_skill;

    static SCRATCHES: AtomicUsize = AtomicUsize::new(0);

    fn scratch(name: &str) -> PathBuf {
        let id = SCRATCHES.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("betake-doctor-{name}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn make_executable(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(path, Permissions::from_mode(0o755)).unwrap();
    }

    fn create_fake_firefox(root: &Path, version: &str) -> PathBuf {
        let platform = Platform::current();
        let browser_dir = root.join("firefox");
        let app = match platform {
            Platform::MacOs => browser_dir.join("Firefox.app"),
            Platform::Linux => browser_dir.clone(),
        };
        make_executable(&platform.executable(&app));
        let resources = platform.resources(&app);
        fs::create_dir_all(&resources).unwrap();
        fs::write(
            platform.application_ini(&app),
            format!("[App]\nVersion={version}\nBuildID=20261201000000\n"),
        )
        .unwrap();
        let tag_version = version.replace('.', "_");
        fs::write(
            platform.patch_manifest(&app),
            format!(
                r#"{{"format": 1, "tag": "FIREFOX_{tag_version}_RELEASE", "patches": ["01.patch"]}}"#
            ),
        )
        .unwrap();
        browser_dir
    }

    fn read_message(stream: &mut std::os::unix::net::UnixStream) -> Option<Object> {
        let mut decoder = FrameDecoder::default();
        let mut buf = [0_u8; 4096];
        loop {
            let n = stream.read(&mut buf).ok()?;
            if n == 0 {
                return None;
            }
            let frames = decoder.feed(&buf[..n]).ok()?;
            if let Some(first) = frames.into_iter().next() {
                return Some(first);
            }
        }
    }

    fn spawn_mock_broker(socket_path: PathBuf) -> thread::JoinHandle<()> {
        let _ = fs::remove_file(&socket_path);
        fs::create_dir_all(socket_path.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(&socket_path).unwrap();
        thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                if read_message(&mut stream).is_none() {
                    break;
                }
                let welcome = Welcome::new(
                    ProtocolVersion {
                        major: Major::ONE,
                        minor: Minor::new(0),
                    },
                    NonEmptyText::new("broker-1").unwrap(),
                    NonEmptyText::new("tester").unwrap(),
                    NonEmptyText::new("s1").unwrap(),
                );
                let _ = stream.write_all(&welcome.encode().unwrap());

                let Some(request) = read_message(&mut stream) else {
                    break;
                };
                let Some(Value::String(id_str)) = request.get("request_id") else {
                    break;
                };
                let request_id = RequestId::new(id_str).unwrap();
                let operation = match request.get("operation") {
                    Some(Value::String(name)) => name.to_string(),
                    _ => String::new(),
                };

                let accepted = Accepted::new(request_id.clone());
                let _ = stream.write_all(&accepted.encode().unwrap());

                let mut fields = Object::new();
                if operation == "view.status" {
                    fields.insert("report", Value::String("mode: loopback (ready)".into()));
                } else if operation == "security.status" {
                    fields.insert("warning", Value::Bool(false));
                }

                let result = TerminalResult::new(request_id, Outcome::Succeeded(fields));
                let _ = stream.write_all(&result.encode().unwrap());
            }
        })
    }

    fn write_watch_state(data_dir: &Path, state: &WatchState) {
        fs::create_dir_all(data_dir).unwrap();
        fs::write(watch_state_path(data_dir), state.to_text().into_bytes()).unwrap();
    }

    #[test]
    fn healthy_installation_passes_all_checks_and_exits_zero() {
        let root = scratch("healthy");
        let home = root.join("home");
        let bin_dir = root.join("bin");
        for bin in [
            "betake-broker",
            "betake-firefox-adapter",
            "betake-security-watch",
        ] {
            make_executable(&bin_dir.join(bin));
        }
        let firefox_dir = create_fake_firefox(&root, "145.0");
        let addon_dir = root.join("addons/ublock");
        fs::create_dir_all(&addon_dir).unwrap();
        fs::write(
            addon_dir.join("manifest.json"),
            r#"{"browser_specific_settings":{"gecko":{"id":"uBlock0@raymondhill.net"}}}"#,
        )
        .unwrap();
        let phishing = root.join("phishing-filter.txt");
        fs::write(&phishing, b"evil.invalid\n").unwrap();
        let data_dir = root.join("data");
        let runtime_dir = root.join("rt");
        let socket_path = runtime_dir.join("b.sock");
        let broker_handle = spawn_mock_broker(socket_path.clone());

        let now = Date::new(2026, 12, 5).unwrap().midnight_utc();
        write_watch_state(
            &data_dir,
            &WatchState {
                line: WatchReleaseLine::Rapid,
                releases: vec![WatchedRelease {
                    release: UpstreamRelease {
                        version: WatchFirefoxVersion::parse("145.0").unwrap(),
                        published_on: Date::new(2026, 12, 1).unwrap(),
                    },
                    verdict: AdvisoryVerdict::NotExploited,
                    advisory: Some(PyStr::from("mfsa2026-99")),
                    exploited: Vec::new(),
                }],
                releases_checked_at: Some(now.minus(Span::hours(1)).unwrap()),
                releases_failed_at: None,
                advisories_failed_at: None,
            },
        );

        let skill_path = home.join(".claude/skills/betake/SKILL.md");
        fs::create_dir_all(skill_path.parent().unwrap()).unwrap();
        fs::write(&skill_path, render_skill(Installed::SIGNED_IN)).unwrap();

        let mut vars: HashMap<&str, OsString> = HashMap::new();
        vars.insert("HOME", OsString::from(&home));
        let env = |name: &str| vars.get(name).cloned();
        let config_path = default_config_path_with(env).unwrap();
        InstallConfig {
            format: INSTALL_CONFIG_FORMAT,
            version: "0.1.0".to_owned(),
            installed_at: "2026-12-05T00:00:00Z".to_owned(),
            socket_path: socket_path.display().to_string(),
            data_dir: data_dir.display().to_string(),
            runtime_dir: runtime_dir.display().to_string(),
            firefox_dir: Some(firefox_dir.display().to_string()),
            firefox_release_line: DEFAULT_RELEASE_LINE.to_owned(),
            addon_paths: vec![addon_dir.display().to_string()],
            phishing_list: Some(phishing.display().to_string()),
            serve_view_on_loopback: true,
            tailnet_helper: None,
            release_tag: None,
        }
        .write(&config_path)
        .unwrap();

        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = run_doctor_with(
            &[],
            &env,
            &bin_dir,
            Installed::SIGNED_IN,
            now,
            &mut out,
            &mut err,
        );
        broker_handle.join().unwrap();

        let rendered = String::from_utf8(out).unwrap();
        assert_eq!(0, status, "doctor output:\n{rendered}");
        assert!(err.is_empty());
        assert!(rendered.contains("ok   binaries:"));
        assert!(rendered.contains("ok   config:"));
        assert!(rendered.contains("ok   firefox: 145.0 (rapid)"));
        assert!(rendered.contains("ok   addons:"));
        assert!(rendered.contains("ok   broker: alive at"));
        assert!(rendered.contains("ok   security-watch: fresh"));
        assert!(rendered.contains("ok   skill: up to date"));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn missing_installation_and_exploited_watch_state_report_fixes_and_fail() {
        let root = scratch("unhealthy");
        let empty_home = root.join("empty-home");
        fs::create_dir_all(&empty_home).unwrap();
        let empty_bin = root.join("empty-bin");
        fs::create_dir_all(&empty_bin).unwrap();

        let mut vars: HashMap<&str, OsString> = HashMap::new();
        vars.insert("HOME", OsString::from(&empty_home));
        let env = |name: &str| vars.get(name).cloned();
        let now = Date::new(2026, 12, 5).unwrap().midnight_utc();

        let report = evaluate_doctor(&env, &empty_bin, Installed::SIGNED_IN, now);
        assert!(!report.healthy());
        let rendered = report.render();
        assert!(rendered.contains("fail binaries:"));
        assert!(rendered.contains("fail config:"));
        assert!(rendered.contains("fail firefox:"));
        assert!(rendered.contains("fail addons:"));
        assert!(rendered.contains("fail broker:"));
        assert!(rendered.contains("warn security-watch: missing"));
        assert!(rendered.contains("warn skill: not installed"));
        assert!(rendered.contains("(fix: "));

        let data_dir = root.join("warn-data");
        let firefox_dir = create_fake_firefox(&root, "144.0");
        write_watch_state(
            &data_dir,
            &WatchState {
                line: WatchReleaseLine::Rapid,
                releases: vec![WatchedRelease {
                    release: UpstreamRelease {
                        version: WatchFirefoxVersion::parse("145.0").unwrap(),
                        published_on: Date::new(2026, 12, 4).unwrap(),
                    },
                    verdict: AdvisoryVerdict::Exploited,
                    advisory: Some(PyStr::from("mfsa2026-100")),
                    exploited: vec![PyStr::from("CVE-2026-9999")],
                }],
                releases_checked_at: Some(now.minus(Span::hours(1)).unwrap()),
                releases_failed_at: None,
                advisories_failed_at: None,
            },
        );
        vars.insert("BETAKE_DATA_DIR", OsString::from(&data_dir));
        vars.insert(
            "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
            OsString::from(&firefox_dir),
        );
        let env2 = |name: &str| vars.get(name).cloned();
        let report2 = evaluate_doctor(&env2, &empty_bin, Installed::SIGNED_IN, now);
        let watch_check = report2
            .checks
            .iter()
            .find(|check| check.name == "security-watch")
            .unwrap();
        assert_eq!(CheckStatus::Fail, watch_check.status);
        assert!(watch_check.detail.contains("warning:"));
        assert!(watch_check.fix.is_some());

        write_watch_state(
            &data_dir,
            &WatchState {
                line: WatchReleaseLine::Rapid,
                releases: vec![WatchedRelease {
                    release: UpstreamRelease {
                        version: WatchFirefoxVersion::parse("144.0").unwrap(),
                        published_on: Date::new(2026, 12, 1).unwrap(),
                    },
                    verdict: AdvisoryVerdict::NotExploited,
                    advisory: Some(PyStr::from("mfsa2026-98")),
                    exploited: Vec::new(),
                }],
                releases_checked_at: Some(now.minus(Span::hours(48)).unwrap()),
                releases_failed_at: None,
                advisories_failed_at: None,
            },
        );
        let stale_skill = empty_home.join(".codex/skills/betake/SKILL.md");
        fs::create_dir_all(stale_skill.parent().unwrap()).unwrap();
        fs::write(&stale_skill, "stale skill content").unwrap();
        let report3 = evaluate_doctor(&env2, &empty_bin, Installed::SIGNED_IN, now);
        let stale_watch = report3
            .checks
            .iter()
            .find(|check| check.name == "security-watch")
            .unwrap();
        assert_eq!(CheckStatus::Warn, stale_watch.status);
        assert!(stale_watch.detail.contains("stale"));
        let outdated_skill = report3
            .checks
            .iter()
            .find(|check| check.name == "skill")
            .unwrap();
        assert_eq!(CheckStatus::Warn, outdated_skill.status);
        assert!(outdated_skill.detail.contains("outdated"));

        fs::remove_dir_all(&root).unwrap();
    }
}
