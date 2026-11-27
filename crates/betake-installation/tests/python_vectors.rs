use std::borrow::Cow;
use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use betake_core::inputs::SEARCH_ENGINES;
use betake_installation::{
    Environment, FirefoxSettings, PositiveSeconds, Pref, SearchEnginePlace, Settings,
    SettingsError, Sources, Variable,
};
use serde_json::{Value, json};

const SETTINGS: &str = "settings.json";
const LAUNCH_SETTINGS: &str = "launch-settings.json";

fn vectors(file: &str) -> Option<Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/installation")
        .join(file);
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn cases(vectors: &Value) -> &[Value] {
    vectors["cases"].as_array().map_or(&[], Vec::as_slice)
}

fn registry_engines() -> Option<Vec<SearchEnginePlace>> {
    let engines = SEARCH_ENGINES.iter();
    let places =
        engines.map(|engine| SearchEnginePlace::new(engine.name, engine.host, engine.url_template));
    places.collect()
}

fn text(path: &Path) -> Cow<'_, str> {
    path.to_string_lossy()
}

fn environment(case: &Value) -> Option<Environment> {
    let variables = case["environment"].as_object()?.iter();
    variables
        .map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
        .collect()
}

fn latin1(content: &Value) -> Option<Vec<u8>> {
    let units = content.as_str()?.chars();
    units.map(|unit| u8::try_from(unit).ok()).collect()
}

fn shown(settings: &Settings<PathBuf>) -> Vec<(&'static str, Value)> {
    let data = &settings.data_dir;
    let runtime = &settings.runtime_dir;
    let addons = settings.addons.iter().map(|addon| text(addon.path()));
    let sites = settings.account_sites.iter().map(|site| site.as_str());
    let tailnet = settings.tailnet().map(|tailnet| {
        json!({
            "helper": text(&tailnet.helper),
            "state_dir": text(&tailnet.state_dir),
        })
    });
    vec![
        ("data_dir", json!(text(data.path()))),
        ("runtime_dir", json!(text(runtime.path()))),
        (
            "browser_dir",
            json!(settings.browser_dir.as_deref().map(text)),
        ),
        ("engine", json!(settings.engine.as_str())),
        ("release_line", json!(settings.release_line.as_str())),
        ("addon_paths", json!(addons.collect::<Vec<_>>())),
        ("disable_addons", json!(settings.disable_addons)),
        (
            "phishing_list",
            json!(settings.phishing_list.as_deref().map(text)),
        ),
        ("account_sites", json!(sites.collect::<Vec<_>>())),
        (
            "tailnet_helper",
            json!(settings.tailnet_helper.as_deref().map(text)),
        ),
        (
            "serve_view_on_loopback",
            json!(settings.serve_view_on_loopback),
        ),
        ("journal_dir", json!(text(&data.journal_dir()))),
        ("capture_dir", json!(text(&data.capture_dir()))),
        ("look_dir", json!(text(&data.look_dir()))),
        ("download_dir", json!(text(&data.download_dir()))),
        (
            "firefox_profile_dir",
            json!(text(&data.firefox_profile_dir())),
        ),
        (
            "firefox_profile_authority_path",
            json!(text(&runtime.firefox_profile_authority_path())),
        ),
        (
            "machine_identity_path",
            json!(text(&data.machine_identity_path())),
        ),
        ("tailnet", json!(tailnet)),
    ]
}

fn shown_launch(settings: &Settings<PathBuf>) -> Vec<(&'static str, Value)> {
    let prefs = settings.firefox_prefs.iter().map(|(name, pref)| {
        let value = match pref {
            Pref::Bool(held) => json!({"boolean": held}),
            Pref::Integer(held) => json!({"integer": held.digits()}),
            Pref::Text(held) => json!({"text": held}),
        };
        json!([name, value])
    });
    let idle_stop = settings.private_idle_stop.get().to_bits();
    vec![
        ("firefox_prefs", json!(prefs.collect::<Vec<_>>())),
        (
            "refuse_nonlocal_connections",
            json!(settings.refuse_nonlocal_connections),
        ),
        (
            "machine_identity",
            json!(settings.machine_identity.as_deref().map(text)),
        ),
        (
            "browser_output",
            json!(settings.browser_output.as_deref().map(text)),
        ),
        (
            "private_idle_stop_seconds",
            json!(format!("{idle_stop:016x}")),
        ),
        ("start_browser", json!(settings.start_browser)),
        ("search_engines", shown_places(&settings.search_engines)),
    ]
}

fn shown_places(places: &[SearchEnginePlace]) -> Value {
    let places = places.iter().map(|place| {
        json!({
            "name": place.name(),
            "host": place.host(),
            "url_template": place.url_template(),
        })
    });
    places.collect()
}

fn reads_no_launch_setting(settings: &Settings<PathBuf>, defaults: &[SearchEnginePlace]) -> bool {
    settings.firefox_prefs.is_empty()
        && !settings.refuse_nonlocal_connections
        && settings.machine_identity.is_none()
        && settings.browser_output.is_none()
        && settings.private_idle_stop == PositiveSeconds::PRIVATE_IDLE_STOP
        && !settings.start_browser
        && settings.search_engines == defaults
}

fn record(fields: Vec<(&'static str, Value)>) -> Value {
    let fields = fields.into_iter();
    Value::Object(
        fields
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )
}

#[test]
fn settings_and_refusals_agree_with_python() {
    let search_engines = registry_engines().unwrap();
    for (file, launch) in [(SETTINGS, false), (LAUNCH_SETTINGS, true)] {
        let vectors = vectors(file).unwrap();
        assert_eq!(launch, vectors.get("search_engines").is_some());
        assert!(!cases(&vectors).is_empty());
        for case in cases(&vectors) {
            let name = &case["name"];
            let registrable_site = |url: &str| {
                let site = case["registrable_sites"].get(url);
                let site = site.unwrap_or_else(|| panic!("{name}: Python never asked about {url}"));
                site.as_str().map(str::to_owned)
            };
            let read_file = |path: &Path| match case["files"].get(&*text(path)) {
                Some(content) => Ok(latin1(content).unwrap()),
                None => Err(io::ErrorKind::NotFound.into()),
            };
            let load_identity = |path: &Path| {
                let loaded = case["identities"].get(&*text(path));
                let loaded =
                    loaded.unwrap_or_else(|| panic!("{name}: Python never loaded {path:?}"));
                let refusal = loaded.as_str().map(str::to_owned);
                refusal.map_or_else(|| Ok(path.to_owned()), Err)
            };
            let sources = Sources {
                registrable_site: &registrable_site,
                read_file: &read_file,
                load_identity: &load_identity,
                search_engines: &search_engines,
            };
            let environment = environment(case).unwrap();

            let settings = Settings::from_env(&environment, &sources);
            let installed = match &settings {
                Ok(settings) if launch => {
                    let mut fields = shown(settings);
                    fields.extend(shown_launch(settings));
                    json!({"settings": record(fields)})
                }
                Ok(settings) => {
                    assert!(reads_no_launch_setting(settings, &search_engines), "{name}");
                    json!({"settings": record(shown(settings))})
                }
                Err(error) => json!({"error": error.to_string()}),
            };
            assert_eq!(case["installation"], installed, "{name}");

            let views = Settings::broker_views_from_env(&environment, &sources);
            let served = match &views {
                Ok((broker, _)) => json!({"socket_path": text(&broker.socket_path)}),
                Err(error) => json!({"error": error.to_string()}),
            };
            assert_eq!(case["broker"], served, "{name}");
            if let Ok(settings) = &settings {
                assert_eq!(settings.clone().into_views(), views, "{name}");
            }

            let firefox = FirefoxSettings::from_env(&environment, &sources);
            assert_eq!(
                settings.and_then(FirefoxSettings::try_from),
                firefox,
                "{name}"
            );
        }
    }
}

#[test]
fn every_variable_is_named_as_python_names_it() {
    let recorded = [
        vectors(SETTINGS).unwrap(),
        vectors(LAUNCH_SETTINGS).unwrap(),
    ];
    let mut named: Vec<&str> = recorded
        .iter()
        .flat_map(cases)
        .flat_map(|case| case["environment"].as_object().unwrap().keys())
        .map(String::as_str)
        .collect();
    named.sort_unstable();
    named.dedup();
    let mut known = [
        Variable::SocketPath,
        Variable::DataDir,
        Variable::RuntimeDir,
        Variable::BrokerEngine,
        Variable::FirefoxPatchedBrowserDir,
        Variable::FirefoxReleaseLine,
        Variable::AddonPaths,
        Variable::DisableAddons,
        Variable::UblockPhishingList,
        Variable::AccountTierSites,
        Variable::TailnetHelper,
        Variable::ServeViewOnLoopback,
        Variable::FirefoxPrefs,
        Variable::RefuseNonlocalConnections,
        Variable::MachineIdentity,
        Variable::BrowserOutput,
        Variable::PrivateIdleStopSeconds,
        Variable::StartBrowser,
        Variable::SearchEngines,
    ]
    .map(Variable::name);
    known.sort_unstable();
    assert_eq!(named, known);
}

#[test]
fn values_that_are_not_utf8_are_kept_as_paths_and_refused_as_choices() {
    let odd = || OsString::from_vec(b"/data/\xff".to_vec());
    let sources = Sources::<PathBuf> {
        registrable_site: &|_| None,
        read_file: &|_| Err(io::ErrorKind::NotFound.into()),
        load_identity: &|path| Ok(path.to_owned()),
        search_engines: &[],
    };
    let read = |name: &str| {
        let required = [
            "BETAKE_DATA_DIR",
            "BETAKE_RUNTIME_DIR",
            "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
        ];
        let variables = required.into_iter().chain([name]);
        let environment: Environment = variables.map(|name| (name, odd())).collect();
        Settings::from_env(&environment, &sources)
    };

    let settings = read("BETAKE_ADDON_PATHS").unwrap();
    assert_eq!(odd(), settings.data_dir.path().as_os_str());
    assert_eq!(odd(), settings.addons[0].path().as_os_str());
    assert_eq!(
        Err(SettingsError::UnknownEngine { isolated: false }),
        read("BETAKE_BROKER_ENGINE")
    );
    assert_eq!(
        Err(SettingsError::NotRegistrableDomains),
        read("BETAKE_ACCOUNT_TIER_SITES")
    );
    assert_eq!(
        Err(SettingsError::NotPositiveSeconds),
        read("BETAKE_PRIVATE_IDLE_STOP_SECONDS")
    );
}
