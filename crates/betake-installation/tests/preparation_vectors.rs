use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use betake_firefox::app_files::find_app;
use betake_firefox::launch::{Platform, Release, read_release};
use betake_installation::{
    Environment, FirefoxSettings, LEFTOVER_CREDENTIAL_FILES, PrepareError, Sources, prepare,
    remove_leftover_credentials,
};
use betake_machine::{MachineMeasureError, MachineSetup, MeasuredMachine, reset_time_zone_path};
use serde_json::{Value, json};

type Checked<T> = Result<T, Box<dyn std::error::Error>>;

fn vectors() -> Checked<Value> {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    reset_time_zone_path(Some(vec![fixtures.join("machine/zoneinfo")]));
    Ok(serde_json::from_str(&fs::read_to_string(
        fixtures.join("installation/preparation.json"),
    )?)?)
}

fn cases<'a>(vectors: &'a Value, section: &str) -> &'a [Value] {
    vectors[section].as_array().map_or(&[], Vec::as_slice)
}

fn text<'a>(value: &'a Value, key: &str) -> Checked<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("{key} is not text").into())
}

fn names(value: &Value, key: &str) -> Checked<Vec<String>> {
    let listed = value[key].as_array().ok_or("not a list")?;
    listed
        .iter()
        .map(|name| Ok(name.as_str().ok_or("not text")?.to_owned()))
        .collect()
}

struct Root {
    path: PathBuf,
    token: String,
}

impl Root {
    fn new(scratch: &Path, token: &str, index: usize) -> Checked<Self> {
        let path = scratch.join(index.to_string()).join("root");
        fs::create_dir_all(&path)?;
        Ok(Self {
            path: path.canonicalize()?,
            token: token.to_owned(),
        })
    }

    fn rooted(&self, recorded: &str) -> String {
        recorded.replace(&self.token, &self.path.to_string_lossy())
    }

    fn unrooted(&self, shown: &str) -> String {
        shown.replace(self.path.to_string_lossy().as_ref(), &self.token)
    }

    fn shown(&self, path: &Path) -> String {
        self.unrooted(&path.to_string_lossy())
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn scratch(name: &str) -> Checked<PathBuf> {
    let scratch =
        std::env::temp_dir().join(format!("betake-installation-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    fs::create_dir_all(&scratch)?;
    Ok(scratch)
}

fn mode(entry: &Value) -> Checked<u32> {
    Ok(u32::from_str_radix(text(entry, "mode")?, 8)?)
}

fn content(entry: &Value) -> Checked<Vec<u8>> {
    let mut bytes = Vec::new();
    for run in entry["content"].as_array().ok_or("no content")? {
        let piece = run[0].as_str().ok_or("no text")?;
        let count = run[1].as_u64().ok_or("no count")?;
        let latin1: Vec<u8> = piece.chars().map(u8::try_from).collect::<Result<_, _>>()?;
        for _ in 0..count {
            bytes.extend_from_slice(&latin1);
        }
    }
    Ok(bytes)
}

fn build(root: &Path, entries: &[Value]) -> Checked<()> {
    for entry in entries {
        let path = root.join(text(entry, "path")?);
        match text(entry, "kind")? {
            "directory" => fs::create_dir(&path)?,
            "file" => fs::write(&path, content(entry)?)?,
            _ => symlink(text(entry, "target")?, &path)?,
        }
    }
    for entry in entries.iter().rev() {
        if text(entry, "kind")? != "symlink" {
            let path = root.join(text(entry, "path")?);
            fs::set_permissions(&path, fs::Permissions::from_mode(mode(entry)?))?;
        }
    }
    Ok(())
}

fn listed(root: &Root, directory: &Path, into: &mut Vec<Value>) -> Checked<()> {
    let mut children: Vec<PathBuf> = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()?;
    children.sort();
    for path in children {
        let name = root.unrooted(&path.to_string_lossy());
        let name = name
            .trim_start_matches(&format!("{}/", root.token))
            .to_owned();
        let metadata = fs::symlink_metadata(&path)?;
        let mode = format!("{:04o}", metadata.permissions().mode() & 0o7777);
        if metadata.file_type().is_symlink() {
            let target = fs::read_link(&path)?;
            into.push(json!({"path": name, "kind": "symlink", "target": target.to_string_lossy()}));
        } else if metadata.is_dir() {
            into.push(json!({"path": name, "kind": "directory", "mode": mode}));
            listed(root, &path, into)?;
        } else {
            let mut record = json!({"path": name, "kind": "file", "mode": mode});
            if name.starts_with("data/") {
                let bytes = fs::read(&path)?;
                record["content"] = json!(bytes.into_iter().map(char::from).collect::<String>());
            }
            into.push(record);
        }
    }
    Ok(())
}

fn after(root: &Root, places: Option<&[&str]>) -> Checked<Value> {
    let mut entries = Vec::new();
    listed(root, &root.path, &mut entries)?;
    let kept = entries.into_iter().filter(|entry| {
        let path = entry["path"].as_str().unwrap_or_default();
        places.is_none_or(|places| places.iter().any(|place| path.starts_with(place)))
    });
    Ok(Value::Array(kept.collect()))
}

fn environment(root: &Root, recorded: &Value) -> Checked<Environment> {
    let variables = recorded.as_object().ok_or("no environment")?;
    variables
        .iter()
        .map(|(name, value)| Ok((name.clone(), root.rooted(value.as_str().ok_or("not text")?))))
        .collect()
}

fn settings(environment: &Environment) -> Checked<FirefoxSettings<()>> {
    let registrable_site = |_: &str| None;
    let read_file = |path: &Path| fs::read(path);
    let load_identity = |_: &Path| Err(String::from("no identity is pinned"));
    let sources = Sources {
        registrable_site: &registrable_site,
        read_file: &read_file,
        load_identity: &load_identity,
        search_engines: &[],
    };
    Ok(FirefoxSettings::from_env(environment, &sources)?)
}

fn measured(spec: &Value) -> Checked<MeasuredMachine> {
    if !spec["display"].is_null() {
        return Err("only a machine without a display is recorded".into());
    }
    Ok(MeasuredMachine {
        display: None,
        fonts: names(spec, "fonts")?,
        logical_cores: u32::try_from(spec["logical_cores"].as_u64().ok_or("no cores")?)?,
        time_zone: text(spec, "time_zone")?.to_owned(),
        languages: names(spec, "languages")?,
    })
}

fn platform_named(case: &Value, key: &str) -> Checked<Platform> {
    match text(case, key)? {
        "linux" => Ok(Platform::Linux),
        "macos" => Ok(Platform::MacOs),
        other => Err(format!("unknown platform {other}").into()),
    }
}

fn release(settings: &FirefoxSettings<()>, platform: Platform) -> Checked<Release> {
    let app = find_app(&settings.browser_dir, platform)?;
    Ok(read_release(&app, platform)?)
}

fn failure(root: &Root, error: &PrepareError) -> Value {
    json!({
        "code": error.code().map(|code| code.as_str()),
        "cause": error.cause().as_str(),
        "text": root.unrooted(&error.to_string()),
    })
}

fn measure_error(recorded: &str) -> Checked<MachineMeasureError> {
    [
        MachineMeasureError::DidNotAnswer("system_profiler"),
        MachineMeasureError::NotInstalled("system_profiler"),
    ]
    .into_iter()
    .find(|error| error.to_string() == recorded)
    .ok_or_else(|| format!("no measure error reads {recorded}").into())
}

fn prepared_case(root: &Root, case: &Value, machine: &MeasuredMachine) -> Checked<Value> {
    build(&root.path, case["tree"].as_array().ok_or("no tree")?)?;
    let environment = environment(root, &case["environment"])?;
    let settings = settings(&environment)?;
    let platform = platform_named(case, "platform")?;
    let host = platform_named(case, "host")?;
    let release = release(&settings, platform)?;
    assert_eq!(
        (
            text(&case["release"], "version")?,
            text(&case["release"], "build_id")?
        ),
        (release.version.as_str(), release.build_id.as_str()),
        "{}",
        text(case, "name")?
    );
    for removed in names(case, "removed")? {
        let path = root.path.join(removed);
        if fs::symlink_metadata(&path)?.is_dir() {
            fs::remove_dir(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    build(
        &root.path,
        case["later"].as_array().ok_or("no later entries")?,
    )?;
    let measured = machine.clone();
    let measure_error = case["measure_error"]
        .as_str()
        .map(measure_error)
        .transpose()?;
    let repository = root.path.join(text(case, "repository")?).canonicalize()?;
    let mut setup = MachineSetup::new(settings.data_dir.path(), Some(repository), move || {
        measure_error
            .clone()
            .map_or_else(|| Ok(measured.clone()), Err)
    });
    let outcome = match prepare(&settings, &release, platform, host, &mut setup) {
        Ok(permit) => json!({"prepared": {
            "app": root.shown(permit.build().app()),
            "addons": permit
                .addons()
                .iter()
                .map(|(id, path)| json!([id, root.shown(path)]))
                .collect::<Vec<_>>(),
            "reports": setup.take_reports().len(),
        }}),
        Err(error) => json!({"error": failure(root, &error)}),
    };
    Ok(outcome)
}

#[test]
fn launch_preparation_gives_what_python_gives() -> Checked<()> {
    let vectors = vectors()?;
    let token = text(&vectors, "root")?;
    let machine = measured(&vectors["measured"])?;
    let scratch = scratch("preparations")?;
    let preparations = cases(&vectors, "preparations");
    assert!(!preparations.is_empty());
    for (index, case) in preparations.iter().enumerate() {
        let name = text(case, "name")?;
        let root = Root::new(&scratch, token, index)?;
        let outcome = prepared_case(&root, case, &machine)?;
        assert_eq!(case["outcome"], outcome, "{name}");
        assert_eq!(
            case["after"],
            after(&root, Some(&["data", "runtime"]))?,
            "{name}"
        );
    }
    fs::remove_dir_all(&scratch)?;
    Ok(())
}

#[test]
fn leftover_credentials_are_removed_as_python_removes_them() -> Checked<()> {
    let vectors = vectors()?;
    let token = text(&vectors, "root")?;
    assert_eq!(
        names(&vectors, "leftover_credential_files")?,
        LEFTOVER_CREDENTIAL_FILES
    );
    let scratch = scratch("leftovers")?;
    let leftovers = cases(&vectors, "leftovers");
    assert!(!leftovers.is_empty());
    for (index, case) in leftovers.iter().enumerate() {
        let name = text(case, "name")?;
        let root = Root::new(&scratch, token, index)?;
        build(&root.path, case["tree"].as_array().ok_or("no tree")?)?;
        let environment: Environment = [
            ("BETAKE_SOCKET_PATH", root.path.join("broker.sock")),
            ("BETAKE_DATA_DIR", root.path.join("data")),
            ("BETAKE_RUNTIME_DIR", root.path.join("runtime")),
            (
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
                root.path.join("firefox-patched"),
            ),
        ]
        .into_iter()
        .collect();
        let settings = settings(&environment)?;
        let outcome = match remove_leftover_credentials(&settings.data_dir) {
            Ok(()) => json!({"removed": true}),
            Err(error) => json!({"refused": root.unrooted(&error.to_string())}),
        };
        assert_eq!(case["outcome"], outcome, "{name}");
        assert_eq!(case["after"], after(&root, None)?, "{name}");
    }
    fs::remove_dir_all(&scratch)?;
    Ok(())
}
