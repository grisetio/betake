use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use super::repository;
use crate::registry::{CaseError, CaseOutcome};
use crate::suites::slice6a_firefox_launch::os_error;

pub const PATCHED_APP_ENV: &str = "BETAKE_FIREFOX_PATCHED_APP";
pub const MOZILLA_APP_ENV: &str = "BETAKE_FIREFOX_MOZILLA_APP";
pub const ENGINE_BIN_ENV: &str = "BETAKE_ENGINE_BIN";
pub const PATCH_MANIFEST: &str = "betake-patches.json";
pub const MACOS_BUNDLE_SUFFIX: &str = "app";

pub fn engine_dir() -> PathBuf {
    repository().join("engine").join("firefox")
}

pub fn manifest_path(app: &Path) -> PathBuf {
    if app
        .extension()
        .is_some_and(|suffix| suffix == MACOS_BUNDLE_SUFFIX)
    {
        app.join("Contents").join("Resources").join(PATCH_MANIFEST)
    } else {
        app.join(PATCH_MANIFEST)
    }
}

pub fn read_manifest(app: &Path) -> CaseOutcome<Value> {
    let text = std::fs::read_to_string(manifest_path(app)).map_err(os_error)?;
    serde_json::from_str(&text).map_err(|error| CaseError::error("JSONDecodeError", error))
}

pub fn series_manifest() -> CaseOutcome<Value> {
    let engine = std::env::var(ENGINE_BIN_ENV)
        .ok()
        .filter(|bin| !bin.is_empty());
    let mut command = match engine {
        Some(engine) => Command::new(engine),
        None => {
            let mut cargo = Command::new("cargo");
            cargo.args(["run", "--quiet", "--locked", "--bin", "betake-engine", "--"]);
            cargo
        }
    };
    let output = command
        .args(["firefox", "series-manifest"])
        .current_dir(repository())
        .stdin(Stdio::null())
        .output()
        .map_err(os_error)?;
    if !output.status.success() {
        return Err(CaseError::error(
            "CalledProcessError",
            format!(
                "series-manifest exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ),
        ));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| CaseError::error("JSONDecodeError", error))
}

pub fn app_from_environment(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn patch_named(manifest: &Value, number: &str) -> Option<Value> {
    let prefix = format!("{number}-");
    manifest["patches"]
        .as_array()?
        .iter()
        .find(|patch| {
            patch["name"]
                .as_str()
                .is_some_and(|name| name.starts_with(&prefix))
        })
        .cloned()
}

pub fn manifest_patch(app: &Path, number: &str) -> CaseOutcome<Value> {
    patch_named(&read_manifest(app)?, number)
        .ok_or_else(|| CaseError::Failed(format!("the build's manifest carries no patch {number}")))
}

pub fn carries_patch(app: &Path, number: &str) -> CaseOutcome<bool> {
    if !manifest_path(app).is_file() {
        return Ok(false);
    }
    Ok(patch_named(&read_manifest(app)?, number).is_some())
}
