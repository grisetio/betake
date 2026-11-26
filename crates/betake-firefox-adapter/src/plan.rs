use std::path::Path;

use betake_firefox::addon_files::read_addons;
use betake_firefox::app_files::find_app;
use betake_firefox::clock::Clock as WallClock;
use betake_firefox::launch::{
    Build, LaunchConfig, LaunchError, PatchedBuild, Platform, PrefValue, plan_launch,
};
use betake_protocol::encode_frame;
use serde_json::{Map, Value, json};

use crate::clock;
use crate::config::Config;

const FRAME_PREFIX_BYTES: usize = 4;

struct SystemWallClock;

impl WallClock for SystemWallClock {
    fn unix_millis(&self) -> u64 {
        u64::try_from(clock::wall_ms()).unwrap_or(u64::MAX)
    }
}

#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct PlanError(#[from] LaunchError);

pub fn launch_plan(config: &Config, channel: &Path) -> Result<Value, PlanError> {
    let platform = Platform::current();
    let app = find_app(&config.browser_dir, platform)?;
    let addons = read_addons(&config.addon_paths, config.disable_addons)?;
    let build = if config.is_patched() {
        Build::Patched(Box::new(PatchedBuild {
            app,
            gates: config.patch_gates.clone(),
            identity: config.machine_identity.clone(),
        }))
    } else {
        Build::Signed
    };
    let launch_config = LaunchConfig {
        platform,
        build,
        profile_dir: config.profile_dir(),
        browser_home: config.browser_home(),
        extra_prefs: config.firefox_prefs.clone(),
        refuse_nonlocal_connections: config.refuse_nonlocal_connections,
    };
    let launch = plan_launch(
        &launch_config,
        addons,
        channel,
        std::env::vars_os(),
        &SystemWallClock,
    )?;
    let arguments: Vec<Value> = launch
        .arguments
        .iter()
        .map(|argument| Value::String(argument.to_string_lossy().into_owned()))
        .collect();
    let environment: Map<String, Value> = launch
        .environment
        .iter()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                Value::String(value.to_string_lossy().into_owned()),
            )
        })
        .collect();
    let prefs: Map<String, Value> = launch
        .prefs
        .iter()
        .map(|(name, value)| {
            let value = match value {
                PrefValue::Bool(flag) => Value::Bool(*flag),
                PrefValue::Integer(integer) => Value::from(*integer),
                PrefValue::Text(text) => Value::String(text.clone()),
            };
            (name.to_owned(), value)
        })
        .collect();
    let policies: Value = encode_frame(&launch.policies)
        .ok()
        .and_then(|framed| serde_json::from_slice(framed.get(FRAME_PREFIX_BYTES..)?).ok())
        .unwrap_or_else(|| json!({}));
    Ok(json!({
        "arguments": arguments,
        "environment": environment,
        "prefs": prefs,
        "web_serial": launch.web_serial,
        "policies": policies,
    }))
}
