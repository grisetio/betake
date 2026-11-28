use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::Value;

use crate::clock;
use crate::engine::{
    Environ, LOOPBACK_ONLY_PREFS, PROBE_PREFS, Prefs, QUIET_STARTUP_PREFS, executable_in_app,
    process_environ,
};
use crate::process_table::kill;
use crate::registry::{CaseError, CaseOutcome, PrefValue};

pub const LAUNCH_TIMEOUT: Duration = Duration::from_secs(90);
pub const LOG_TAIL_CHARS: usize = 4000;
pub const STOP_TIMEOUT: Duration = Duration::from_secs(15);
pub const PROBE_ID: &str = "firefox-probe@betake.invalid";
const STOP_POLL: Duration = Duration::from_millis(50);
const MEMBER_POLL: Duration = Duration::from_millis(200);

pub fn os_error(error: impl std::fmt::Display) -> CaseError {
    CaseError::error("OSError", error)
}

pub fn python_string(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len() + 2);
    encoded.push('"');
    for character in text.chars() {
        match character {
            '"' => encoded.push_str("\\\""),
            '\\' => encoded.push_str("\\\\"),
            '\n' => encoded.push_str("\\n"),
            '\r' => encoded.push_str("\\r"),
            '\t' => encoded.push_str("\\t"),
            '\u{8}' => encoded.push_str("\\b"),
            '\u{c}' => encoded.push_str("\\f"),
            ' '..='~' => encoded.push(character),
            _ => {
                let mut units = [0_u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    encoded.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    encoded.push('"');
    encoded
}

pub fn python_dumps(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(flag) => if *flag { "true" } else { "false" }.into(),
        Value::Number(number) => match (number.as_i64(), number.as_u64(), number.as_f64()) {
            (Some(integer), _, _) => integer.to_string(),
            (None, Some(integer), _) => integer.to_string(),
            (None, None, Some(float)) if float.fract() == 0.0 && float.abs() < 1e16 => {
                format!("{float:.1}")
            }
            (None, None, Some(_) | None) => number.to_string(),
        },
        Value::String(text) => python_string(text),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(python_dumps)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(fields) => format!(
            "{{{}}}",
            fields
                .iter()
                .map(|(key, value)| format!("{}: {}", python_string(key), python_dumps(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub fn pref_line(name: &str, value: &PrefValue) -> String {
    format!(
        "user_pref({}, {});",
        python_string(name),
        python_dumps(&value.to_json())
    )
}

pub fn user_js(prefs: &Prefs) -> String {
    let mut text = prefs
        .entries()
        .iter()
        .map(|(name, value)| pref_line(name, value))
        .collect::<Vec<_>>()
        .join("\n");
    text.push('\n');
    text
}

pub fn without_pref(prefs: &Prefs, removed: &str) -> Prefs {
    let mut kept = Prefs::default();
    for (name, value) in prefs.entries() {
        if name != removed {
            kept.set(name.clone(), value.clone());
        }
    }
    kept
}

#[expect(
    clippy::disallowed_methods,
    reason = "termsofuse.acceptedDate takes wall-clock milliseconds, which the clock module does not offer"
)]
fn unix_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis())
}

pub fn launch_prefs(
    base_url: &str,
    url: &str,
    steps: Option<&[Value]>,
    capture: bool,
    probe: &serde_json::Map<String, Value>,
    overrides: &[(String, Option<PrefValue>)],
) -> Prefs {
    let mut prefs = Prefs::of(LOOPBACK_ONLY_PREFS);
    prefs.update(QUIET_STARTUP_PREFS);
    prefs.set("termsofuse.acceptedDate", unix_millis().to_string());
    if let Some(steps) = steps {
        prefs.update(PROBE_PREFS);
        let mut config = probe.clone();
        config.insert("server".into(), Value::from(base_url));
        config.insert("url".into(), Value::from(url));
        config.insert("steps".into(), Value::Array(steps.to_vec()));
        config.insert("capture".into(), Value::Bool(capture));
        prefs.set("betake.probe.config", python_dumps(&Value::Object(config)));
    }
    for (name, value) in overrides {
        match value {
            Some(value) => prefs.set(name.clone(), value.clone()),
            None => prefs = without_pref(&prefs, name),
        }
    }
    prefs
}

pub fn launch_environment(scratch: &Path, variables: &[(String, String)]) -> CaseOutcome<Environ> {
    let home = scratch.join("home");
    let temporary = scratch.join("tmp");
    std::fs::create_dir(&home).map_err(os_error)?;
    std::fs::create_dir(&temporary).map_err(os_error)?;
    let mut environment: Environ = process_environ()
        .into_iter()
        .filter(|(name, _)| !name.starts_with("MOZ_"))
        .collect();
    for (name, value) in [
        ("HOME", home.display().to_string()),
        ("CFFIXED_USER_HOME", home.display().to_string()),
        ("TMPDIR", temporary.display().to_string()),
        ("MOZ_CRASHREPORTER_DISABLE", "1".into()),
        ("MOZ_DISABLE_SAFE_MODE_KEY", "1".into()),
    ] {
        environment.insert(name.into(), value);
    }
    for (name, value) in variables {
        environment.insert(name.clone(), value.clone());
    }
    Ok(environment)
}

pub fn firefox_in(app: &Path) -> PathBuf {
    app.join(executable_in_app())
}

pub fn spawn_headless(
    app: &Path,
    profile: &Path,
    url: Option<&str>,
    environment: &Environ,
    log_path: &Path,
) -> CaseOutcome<Child> {
    let log = File::create(log_path).map_err(os_error)?;
    let errors = log.try_clone().map_err(os_error)?;
    let mut command = Command::new(firefox_in(app));
    command
        .arg("-headless")
        .arg("-no-remote")
        .arg("-profile")
        .arg(profile);
    if let Some(url) = url {
        command.arg(url);
    }
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    command
        .env_clear()
        .envs(environment)
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(errors)
        .spawn()
        .map_err(os_error)
}

pub fn log_tail(log_path: &Path) -> String {
    let bytes = std::fs::read(log_path).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let count = text.chars().count();
    text.chars()
        .skip(count.saturating_sub(LOG_TAIL_CHARS))
        .collect()
}

pub fn read_log(log_path: &Path) -> String {
    String::from_utf8_lossy(&std::fs::read(log_path).unwrap_or_default()).into_owned()
}

pub fn process_group_members(group: u32) -> Vec<i32> {
    let Ok(listed) = Command::new("pgrep")
        .arg("-g")
        .arg(group.to_string())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&listed.stdout)
        .split_whitespace()
        .filter_map(|pid| pid.parse().ok())
        .collect()
}

fn waited(child: &mut Child, timeout: Duration) -> bool {
    let deadline = clock::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return true,
            Ok(None) if clock::now() >= deadline => return false,
            Ok(None) => clock::pause(STOP_POLL),
        }
    }
}

pub fn stop_process_group(child: &mut Child) -> CaseOutcome {
    let group = child.id();
    if let Some(pid) = i32::try_from(group).ok().and_then(Pid::from_raw) {
        let _ = kill_process_group(pid, Signal::TERM);
    }
    if !waited(child, STOP_TIMEOUT) {
        let _ = child.kill();
        waited(child, STOP_TIMEOUT);
    }
    let deadline = clock::now() + STOP_TIMEOUT;
    loop {
        let members = process_group_members(group);
        if members.is_empty() {
            return Ok(());
        }
        if clock::now() > deadline {
            return Err(CaseError::Failed(format!(
                "browser processes {members:?} outlived their launch"
            )));
        }
        for pid in members {
            kill(pid, Signal::KILL);
        }
        clock::pause(MEMBER_POLL);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{launch_prefs, pref_line, python_dumps, python_string, without_pref};
    use crate::engine::Prefs;
    use crate::registry::PrefValue;

    #[test]
    fn pref_lines_quote_like_python_json() {
        assert_eq!(
            "user_pref(\"intl.accept_languages\", \"en-NZ, mi\");",
            pref_line("intl.accept_languages", &PrefValue::from("en-NZ, mi"))
        );
        assert_eq!(
            "user_pref(\"a\", false);",
            pref_line("a", &PrefValue::Bool(false))
        );
        assert_eq!("user_pref(\"a\", -1);", pref_line("a", &PrefValue::Int(-1)));
        assert_eq!("\"\\u00b5\\ud83d\\ude00\"", python_string("µ😀"));
    }

    #[test]
    fn dumps_uses_pythons_separators() {
        assert_eq!(
            "{\"a\": [1, 2.5, 3.0], \"b\": {\"c\": null}}",
            python_dumps(&json!({"a": [1, 2.5, 3.0], "b": {"c": null}}))
        );
    }

    #[test]
    fn launch_prefs_take_the_probe_and_drop_overridden_names() {
        let prefs = launch_prefs(
            "http://127.0.0.1:1",
            "http://127.0.0.1:1/input.html",
            Some(&[json!({"type": "move"})]),
            false,
            &serde_json::Map::new(),
            &[
                ("network.trr.mode".into(), None),
                ("layout.css.devPixelsPerPx".into(), Some("2".into())),
            ],
        );
        assert!(prefs.get("network.trr.mode").is_none());
        assert_eq!(
            Some(&PrefValue::from("2")),
            prefs.get("layout.css.devPixelsPerPx")
        );
        assert_eq!(
            Some(&PrefValue::Bool(false)),
            prefs.get("xpinstall.signatures.required")
        );
        let Some(PrefValue::Text(config)) = prefs.get("betake.probe.config") else {
            panic!("no probe config");
        };
        assert_eq!(
            json!({
                "server": "http://127.0.0.1:1",
                "url": "http://127.0.0.1:1/input.html",
                "steps": [{"type": "move"}],
                "capture": false,
            }),
            serde_json::from_str::<serde_json::Value>(config).unwrap()
        );
        let mut plain = Prefs::default();
        plain.set("a", 1_i64);
        plain.set("b", 2_i64);
        assert_eq!(
            vec!["b"],
            without_pref(&plain, "a")
                .entries()
                .iter()
                .map(|(name, _)| name.as_ref())
                .collect::<Vec<_>>()
        );
    }
}
