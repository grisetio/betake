use std::path::Path;

use betake_firefox::launch::Release;
use betake_firefox::python_json::Json;
use betake_installation::{Pref, Settings as Installation};
use betake_protocol::{FiniteF64, Integer, JsonString, Object, Value};

use crate::json::compact;

fn path_text(path: &Path) -> Value {
    Value::String(JsonString::from(path.to_string_lossy().into_owned()))
}

fn optional_path(path: Option<&Path>) -> Value {
    path.map_or(Value::Null, path_text)
}

fn json_value(json: &Json) -> Value {
    match json {
        Json::Null => Value::Null,
        Json::Bool(flag) => Value::Bool(*flag),
        Json::Integer(digits) => digits
            .parse::<i64>()
            .map_or(Value::Null, |number| Value::Integer(Integer::from(number))),
        Json::Float(number) => FiniteF64::new(*number).map_or(Value::Null, Value::Float),
        Json::Text(text) => Value::String(text.clone()),
        Json::Array(items) => Value::Array(items.iter().map(json_value).collect()),
        Json::Object(fields) => {
            let mut object = Object::new();
            for (name, field) in fields {
                object.insert(name.clone(), json_value(field));
            }
            Value::Object(object)
        }
    }
}

fn pref_value(pref: &Pref) -> Value {
    match pref {
        Pref::Bool(flag) => Value::Bool(*flag),
        Pref::Integer(number) => number
            .digits()
            .parse::<i64>()
            .map_or(Value::Null, |number| Value::Integer(Integer::from(number))),
        Pref::Text(text) => Value::String(JsonString::from(text.as_str())),
    }
}

pub fn adapter_config(
    settings: &Installation<Json>,
    expected_release: Option<&Release>,
    app_copy_dir: Option<&Path>,
) -> Option<Vec<u8>> {
    let mut config = Object::new();
    config.insert("data_dir", path_text(settings.data_dir.path()));
    config.insert("runtime_dir", path_text(settings.runtime_dir.path()));
    config.insert(
        "browser_dir",
        optional_path(settings.browser_dir.as_deref()),
    );
    config.insert(
        "addon_paths",
        Value::Array(
            settings
                .addons
                .iter()
                .map(|addon| path_text(addon.path()))
                .collect(),
        ),
    );
    config.insert("disable_addons", Value::Bool(settings.disable_addons));
    config.insert(
        "phishing_list",
        optional_path(settings.phishing_list.as_deref()),
    );
    config.insert("engine", Value::String(settings.engine.as_str().into()));
    config.insert(
        "release_line",
        Value::String(settings.release_line.as_str().into()),
    );
    config.insert(
        "expected_release",
        expected_release.map_or(Value::Null, |release| {
            let mut pinned = Object::new();
            pinned.insert("version", Value::String(release.version.as_str().into()));
            pinned.insert("build_id", Value::String(release.build_id.as_str().into()));
            Value::Object(pinned)
        }),
    );
    let mut prefs = Object::new();
    for (name, pref) in settings.firefox_prefs.iter() {
        prefs.insert(name, pref_value(pref));
    }
    config.insert("firefox_prefs", Value::Object(prefs));
    config.insert(
        "refuse_nonlocal_connections",
        Value::Bool(settings.refuse_nonlocal_connections),
    );
    config.insert(
        "machine_identity",
        settings
            .machine_identity
            .as_ref()
            .map_or(Value::Null, json_value),
    );
    config.insert(
        "browser_output",
        optional_path(settings.browser_output.as_deref()),
    );
    config.insert(
        "private_idle_stop_seconds",
        FiniteF64::new(settings.private_idle_stop.get()).map_or(Value::Null, Value::Float),
    );
    config.insert("firefox_app_copy_dir", optional_path(app_copy_dir));
    config.insert("isolated_test_root", Value::Null);
    compact(&config)
}
