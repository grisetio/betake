use std::ffi::OsString;
use std::path::{Path, PathBuf};

use betake_firefox::wire::json::Json;
use serde_json::{Map, Value, json};

use crate::clock;
use crate::config::Config;
use crate::extension_wire::CHANNEL_ENV;

const PROFILE_NAME: &str = "firefox-profile";
const LAUNCH_INSTALL_DIRECTORY: &str = "install";
const PATCH_MANIFEST: &str = "betake-patches.json";
const EXTENSION_ID: &str = "driver@betake.invalid";
const STRIPPED_ENVIRONMENT_PREFIXES: [&str; 2] = ["MOZ_", "XRE_"];
const SERIAL_BLOCKED_GATE: &str = "MOZ_HEADLESS_SERIAL_BLOCKED";
const PATCH_GATES: [(&str, &str); 7] = [
    ("MOZ_HEADLESS_MOUSE_BUTTONS", "1"),
    ("MOZ_HEADLESS_DRAG", "1"),
    ("MOZ_HEADLESS_REFRESH_RATE", "60"),
    ("MOZ_HEADLESS_VSYNC_EARLY", "0.13,0.4,0.9"),
    ("MOZ_HEADLESS_CLICK_COUNT", "500"),
    ("MOZ_HEADLESS_FRAME_CAPTURE", "1"),
    (SERIAL_BLOCKED_GATE, "1"),
];
const ACCEPTED_DATE_PREF: &str = "termsofuse.acceptedDate";
const SERIAL_POLICY_ARGUMENTS: [&str; 2] = ["-DefaultSerialGuardSetting", "<integer>3</integer>"];
const AUTHENTICATION_BROKER_REFRESHED_ARGUMENTS: [&str; 2] =
    ["-ASWebAuthSessionBrokerRefreshed", "true"];
const POLICY_PATH_DELIMITER: &str = "__";
const UBLOCK_ID: &str = "uBlock0@raymondhill.net";
const UBLOCK_ASSETS: &str = "assets/assets.json";
const USER_FILTERS: &str = "user-filters";
const PHISHING_FILTER_LIST: &str = "curben-phishing";
const MAX_POLICY_INDEX: usize = 50;

#[derive(Debug, Clone, Copy)]
struct Platform {
    executable: &'static str,
    resources: &'static str,
    app_suffix: &'static str,
    user_defaults_in_arguments: bool,
}

#[cfg(target_os = "macos")]
const PLATFORM: Platform = Platform {
    executable: "Contents/MacOS/firefox",
    resources: "Contents/Resources",
    app_suffix: ".app",
    user_defaults_in_arguments: true,
};

#[cfg(not(target_os = "macos"))]
const PLATFORM: Platform = Platform {
    executable: "firefox",
    resources: "",
    app_suffix: "",
    user_defaults_in_arguments: false,
};

#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    #[error("expected one Firefox app in {}", .0.display())]
    NoApp(PathBuf),
    #[error("the add-on at {} names no Gecko ID", .0.display())]
    AddonWithoutId(PathBuf),
    #[error("two add-ons share the Gecko ID {0}")]
    SharedAddonId(String),
    #[error("uBlock Origin's asset list at {} is unreadable", .0.display())]
    UnreadableAssets(PathBuf),
    #[error("uBlock Origin at {} lists no assets", .0.display())]
    NoAssets(PathBuf),
    #[error("uBlock Origin selects more lists than a policy can carry")]
    TooManyFilterLists,
}

fn driver_prefs() -> Map<String, Value> {
    let prefs = json!({
        "xpinstall.signatures.required": false,
        "extensions.experiments.enabled": true,
        "extensions.autoDisableScopes": 0,
        "extensions.startupScanScopes": 1,
        "termsofuse.acceptedVersion": 4,
        "termsofuse.bypassNotification": true,
        "browser.shell.checkDefaultBrowser": false,
        "browser.startup.homepage_override.mstone": "ignore",
        "startup.homepage_welcome_url": "",
        "startup.homepage_welcome_url.additional": "",
        "browser.aboutwelcome.enabled": false,
        "browser.startup.page": 0,
        "browser.sessionstore.resume_from_crash": false,
        "browser.tabs.warnOnClose": false,
        "browser.warnOnQuit": false,
        "toolkit.startup.max_resumed_crashes": -1,
        "datareporting.policy.dataSubmissionEnabled": false,
        "datareporting.healthreport.uploadEnabled": false,
        "app.shield.optoutstudies.enabled": false,
        "app.normandy.enabled": false,
        "signon.rememberSignons": false,
        "signon.autofillForms": false,
        "browser.formfill.enable": false,
        "extensions.formautofill.addresses.enabled": false,
        "extensions.formautofill.creditCards.enabled": false,
        "widget.macos.native-context-menus": false,
        "browser.download.alwaysOpenPanel": false,
        "browser.download.force_save_internally_handled_attachments": true,
        "print.always_print_silent": false,
        "print.prefer_system_dialog": false,
        "browser.toolbars.bookmarks.visibility": "never",
        "media.eme.enabled": false,
        "layers.gpu-process.allow-headless": true,
    });
    match prefs {
        Value::Object(prefs) => prefs,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            Map::new()
        }
    }
}

fn read_json(path: &Path) -> Option<Json> {
    Json::parse(&std::fs::read_to_string(path).ok()?).ok()
}

fn find_app(browser_dir: &Path) -> Result<PathBuf, PlanError> {
    if browser_dir.join(PLATFORM.executable).is_file() {
        return Ok(browser_dir.to_owned());
    }
    let no_app = || PlanError::NoApp(browser_dir.to_owned());
    let mut apps: Vec<PathBuf> = std::fs::read_dir(browser_dir)
        .map_err(|_| no_app())?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .ends_with(PLATFORM.app_suffix)
        })
        .map(|entry| entry.path())
        .filter(|candidate| candidate.join(PLATFORM.executable).is_file())
        .collect();
    apps.sort();
    match apps.as_slice() {
        [app] => Ok(app.clone()),
        [] | [_, _, ..] => Err(no_app()),
    }
}

fn carries_gate(patches: Option<&Json>, gate: &str) -> bool {
    patches
        .and_then(Json::as_object)
        .and_then(|patches| patches.get("patches"))
        .and_then(Json::as_array)
        .is_some_and(|listed| {
            listed.iter().any(|patch| {
                patch
                    .as_object()
                    .and_then(|patch| patch.get("gates"))
                    .and_then(Json::as_array)
                    .is_some_and(|gates| gates.iter().any(|named| named.as_str() == Some(gate)))
            })
        })
}

fn addon_id(addon: &Path) -> Result<String, PlanError> {
    let manifest = read_json(&addon.join("manifest.json"));
    let settings = manifest
        .as_ref()
        .and_then(Json::as_object)
        .and_then(|manifest| {
            ["browser_specific_settings", "applications"]
                .iter()
                .filter_map(|key| manifest.get(key))
                .find(|settings| settings.is_truthy())
        });
    settings
        .and_then(Json::as_object)
        .and_then(|settings| settings.get("gecko"))
        .and_then(Json::as_object)
        .and_then(|gecko| gecko.get("id"))
        .and_then(Json::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| PlanError::AddonWithoutId(addon.to_owned()))
}

fn enabled_addons(config: &Config) -> Result<Vec<(String, PathBuf)>, PlanError> {
    if config.disable_addons {
        return Ok(Vec::new());
    }
    let mut addons: Vec<(String, PathBuf)> = Vec::new();
    for path in &config.addon_paths {
        let id = addon_id(path)?;
        if addons.iter().any(|(known, _)| *known == id) {
            return Err(PlanError::SharedAddonId(id));
        }
        addons.push((id, path.clone()));
    }
    Ok(addons)
}

fn selected_filter_lists(ublock: &Path) -> Result<Vec<String>, PlanError> {
    let path = ublock.join(UBLOCK_ASSETS);
    let assets = read_json(&path).ok_or(PlanError::UnreadableAssets(path))?;
    let assets = assets
        .as_object()
        .ok_or_else(|| PlanError::NoAssets(ublock.to_owned()))?;
    let mut lists = vec![USER_FILTERS.to_owned()];
    lists.extend(
        assets
            .iter()
            .filter(|(_, asset)| {
                asset.as_object().is_some_and(|asset| {
                    asset.text("content") == Some("filters")
                        && asset.get("off").and_then(Json::as_bool) != Some(true)
                })
            })
            .map(|(key, _)| key.to_owned()),
    );
    if !lists.iter().any(|list| list == PHISHING_FILTER_LIST) {
        lists.push(PHISHING_FILTER_LIST.to_owned());
    }
    Ok(lists)
}

fn policy_arguments(
    web_serial: bool,
    addons: &[(String, PathBuf)],
) -> Result<Vec<String>, PlanError> {
    let mut arguments = vec![
        "-DisableAppUpdate".to_owned(),
        "true".to_owned(),
        format!("-ExtensionSettings__{EXTENSION_ID}__updates_disabled"),
        "true".to_owned(),
    ];
    if web_serial {
        arguments.extend(SERIAL_POLICY_ARGUMENTS.map(str::to_owned));
    }
    for (id, _) in addons {
        arguments.push(format!("-ExtensionSettings__{id}__updates_disabled"));
        arguments.push("true".to_owned());
    }
    if let Some((_, ublock)) = addons.iter().find(|(id, _)| id == UBLOCK_ID) {
        let selected = selected_filter_lists(ublock)?;
        if selected.len() > MAX_POLICY_INDEX + 1 {
            return Err(PlanError::TooManyFilterLists);
        }
        for (index, list) in selected.into_iter().enumerate() {
            arguments.push(format!(
                "-3rdparty__Extensions__{UBLOCK_ID}__toOverwrite__filterLists__{index}"
            ));
            arguments.push(list);
        }
    }
    Ok(arguments)
}

fn policy_value(value: &str) -> Value {
    match value {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        _ => value
            .strip_prefix("<integer>")
            .and_then(|rest| rest.strip_suffix("</integer>"))
            .filter(|digits| {
                let unsigned = digits.strip_prefix('-').unwrap_or(digits);
                !unsigned.is_empty() && unsigned.bytes().all(|byte| byte.is_ascii_digit())
            })
            .and_then(|digits| digits.parse::<i64>().ok())
            .map_or_else(|| Value::String(value.to_owned()), Value::from),
    }
}

fn is_index(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit())
}

fn place<'a>(node: &'a mut Value, key: &str, value: Value, replace: bool) -> &'a mut Value {
    match node {
        Value::Array(items) => {
            let index = key.parse::<usize>().unwrap_or_default();
            if items.len() <= index {
                items.resize(index + 1, Value::Null);
            }
            let slot = &mut items[index];
            if replace || slot.is_null() {
                *slot = value;
            }
            slot
        }
        Value::Object(fields) => {
            let slot = fields.entry(key).or_insert(Value::Null);
            if replace || slot.is_null() {
                *slot = value;
            }
            slot
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => node,
    }
}

fn policies_document(arguments: &[String]) -> Value {
    let mut policies = Value::Object(Map::new());
    for pair in arguments.chunks_exact(2) {
        let [name, value] = pair else {
            continue;
        };
        let keys: Vec<&str> = name
            .strip_prefix('-')
            .unwrap_or(name)
            .split(POLICY_PATH_DELIMITER)
            .collect();
        let Some((last, path)) = keys.split_last() else {
            continue;
        };
        let mut node = &mut policies;
        for (index, key) in path.iter().enumerate() {
            let following = keys.get(index + 1).copied().unwrap_or_default();
            let empty = if is_index(following) {
                Value::Array(Vec::new())
            } else {
                Value::Object(Map::new())
            };
            node = place(node, key, empty, false);
        }
        place(node, last, policy_value(value), true);
    }
    json!({ "policies": policies })
}

fn environment(
    inherited: impl IntoIterator<Item = (OsString, OsString)>,
    browser_home: &Path,
    channel: &Path,
) -> Map<String, Value> {
    let mut environment: Map<String, Value> = inherited
        .into_iter()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                Value::String(value.to_string_lossy().into_owned()),
            )
        })
        .filter(|(name, _)| {
            name != CHANNEL_ENV
                && !STRIPPED_ENVIRONMENT_PREFIXES
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
        })
        .collect();
    let home = browser_home.display().to_string();
    for (name, value) in [
        ("HOME", home.clone()),
        ("CFFIXED_USER_HOME", home),
        ("TMPDIR", browser_home.join("tmp").display().to_string()),
        ("MOZ_CRASHREPORTER_DISABLE", "1".to_owned()),
        ("MOZ_DISABLE_SAFE_MODE_KEY", "1".to_owned()),
        (CHANNEL_ENV, channel.display().to_string()),
    ] {
        environment.insert(name.to_owned(), Value::String(value));
    }
    for (gate, value) in PATCH_GATES {
        environment.insert(gate.to_owned(), Value::String(value.to_owned()));
    }
    environment
}

pub fn launch_plan(config: &Config, channel: &Path) -> Result<Value, PlanError> {
    let app = find_app(&config.browser_dir)?;
    let patches = read_json(&app.join(PLATFORM.resources).join(PATCH_MANIFEST));
    let web_serial = carries_gate(patches.as_ref(), SERIAL_BLOCKED_GATE);
    let addons = enabled_addons(config)?;
    let profile_dir = config.data_dir.join(PROFILE_NAME);
    let browser_home = config.data_dir.join(format!("{PROFILE_NAME}-home"));
    let executable = browser_home
        .join(LAUNCH_INSTALL_DIRECTORY)
        .join(PLATFORM.executable);
    let mut arguments = vec![
        executable.display().to_string(),
        "-headless".to_owned(),
        "-no-remote".to_owned(),
        "-profile".to_owned(),
        profile_dir.display().to_string(),
    ];
    if PLATFORM.user_defaults_in_arguments {
        arguments.extend(AUTHENTICATION_BROKER_REFRESHED_ARGUMENTS.map(str::to_owned));
    }
    let mut prefs = driver_prefs();
    prefs.insert(
        ACCEPTED_DATE_PREF.to_owned(),
        Value::String(clock::wall_ms().to_string()),
    );
    Ok(json!({
        "arguments": arguments,
        "environment": environment(std::env::vars_os(), &browser_home, channel),
        "prefs": prefs,
        "web_serial": web_serial,
        "policies": policies_document(&policy_arguments(web_serial, &addons)?),
    }))
}
