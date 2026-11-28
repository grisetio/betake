use std::fmt;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use serde::de::{MapAccess, Visitor};
use serde_json::{Map, Value, json};

use crate::clock;
use crate::engine::process_environ;
use crate::firefox_case::Driver;
use crate::fixtures::{HttpServer, Response};
use crate::gate::{CONSENT_O_MATIC_PATH_ENV, UBLOCK_PATH_ENV};
use crate::harness::LiveHarness;
use crate::registry::{CaseContext, CaseError, CaseOutcome};
use crate::suites::slice6a_firefox_launch::{os_error, python_dumps, python_string};

pub const UPSTREAM_RULE_LIST: &str =
    "https://raw.githubusercontent.com/cavi-au/Consent-O-Matic/master/rules-list.json";
pub const RULES_PATH: &str = "/rules-list.json";
pub const FIXTURE_PATH: &str = "/fixtures/onetrust";
pub const CONSENT_RECORD_PATH: &str = "/consent";
pub const PHISHING_LIST_KEY: &str = "curben-phishing";
pub const PHISHING_LIST_PATH: &str = "/filters/phishing.txt";
pub const PHISHING_LIST: &[u8] = b"! Title: Loopback phishing fixture\n||phishing.invalid^\n";
pub const UBLOCK_REMOTE_KEYS: [&str; 2] = ["cdnURLs", "patchURLs"];
pub const REMOTE_SCHEMES: [&str; 2] = ["http://", "https://"];
pub const UBLOCK_PROBE_SCRIPT: &str = "betake-probe.js";
pub const ADDON_STARTUP_TIMEOUT: Duration = Duration::from_secs(120);
pub const PRIVATE_MODE: u32 = 0o700;

pub const UBLOCK_PROBE_TEMPLATE: &str = r#"const origin = "ORIGIN";
const report = (phase, query) =>
  fetch(`${origin}/addon/${phase}${query}`, { cache: "no-store" }).catch(() => {});
report("start", "");
while (!self.µBlock || !self.µBlock.isReadyPromise) {
  await new Promise((resolve) => setTimeout(resolve, 50));
}
await self.µBlock.isReadyPromise;
await report("ready", `?filtering=${self.µBlock.readyToFilter === true}`);
const shipped = await (await fetch("/assets/assets.json")).json();
const { userSettings, userSettingsDefault } = self.µBlock;
await report("lists", `?${new URLSearchParams({
  selected: JSON.stringify(self.µBlock.selectedFilterLists),
  defaults: JSON.stringify(self.µBlock.autoSelectRegionalFilterLists(shipped)),
  changed: JSON.stringify(
    Object.keys(userSettingsDefault).filter(
      (name) => JSON.stringify(userSettings[name]) !== JSON.stringify(userSettingsDefault[name])
    )
  ),
})}`);
"#;

pub const CONSENT_PROBE_TEMPLATE: &str = r#"(() => {
  const origin = "ORIGIN";
  const report = (phase, query = "") =>
    fetch(`${origin}/addon/${phase}${query}`, { cache: "no-store" }).catch(() => {});
  report("consent-start");
  const createTab = chrome.tabs.create.bind(chrome.tabs);
  chrome.tabs.create = (properties, callback) =>
    createTab(properties, (tab) => {
      report("consent-onboarding", `?rejected=${Boolean(chrome.runtime.lastError)}`);
      if (callback) callback(tab);
    });
  browser.tabs.onCreated.addListener(() => report("tab-created"));
  browser.windows.onCreated.addListener(() => report("window-created"));
  let last = "";
  setInterval(async () => {
    const [tabs, windows] = await Promise.all([
      browser.tabs.query({}),
      browser.windows.getAll(),
    ]);
    const census = `?tabs=${tabs.length}&windows=${windows.length}`;
    if (census !== last) {
      last = census;
      report("census", census);
    }
  }, 250);
})();
"#;

pub const ONETRUST_CATEGORIES: [(&str, &str); 5] = [
    ("functional", "Functional Cookies"),
    ("performance", "Performance Cookies"),
    ("storage", "Information storage and access"),
    ("marketing", "Marketing Cookies"),
    ("targeting", "Targeting Cookies"),
];

pub fn ublock_probe_reference() -> String {
    format!("<script src=\"{UBLOCK_PROBE_SCRIPT}\" type=\"module\"></script>\n")
}

pub fn rules_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("fixtures")
        .join("consent-o-matic")
        .join("onetrust-rules.json")
}

pub fn onetrust_page() -> String {
    let items: String = ONETRUST_CATEGORIES
        .iter()
        .map(|(key, label)| {
            format!(
                "<div class=\"category-item\" data-category=\"{key}\"><div class=\"category-header\">{label}</div><button type=\"button\" class=\"category-menu-switch-handler\">Details</button><div class=\"ot-switch\"><input type=\"checkbox\" class=\"category-switch-handler\" id=\"ot-{key}\" checked><label for=\"ot-{key}\"><span>Enabled</span></label></div></div>"
            )
        })
        .collect();
    format!(
        "<!doctype html><html><head><title>OneTrust fixture</title></head><body><main><h1>Loopback article</h1><p>Article text.</p></main><div id=\"onetrust-consent-sdk\"><div id=\"onetrust-banner-sdk\" role=\"region\"><p>We use cookies to personalise content and measure traffic.</p><button type=\"button\" id=\"onetrust-pc-btn-handler\">Cookie Settings</button><button type=\"button\" id=\"onetrust-accept-btn-handler\">Accept All</button><div id=\"onetrust-pc-sdk\" class=\"otPcCenter\" style=\"display:none\"><div class=\"category-item\" data-category=\"necessary\"><div class=\"category-header\">Strictly Necessary Cookies</div><p>Always active</p></div>{items}<button type=\"button\" class=\"save-preference-btn-handler\">Confirm My Choices</button></div></div></div><script>const categories=()=>Object.fromEntries([...document.querySelectorAll('#onetrust-pc-sdk .category-item')].map((item)=>{{const box=item.querySelector('input');return [item.dataset.category,box===null?true:box.checked];}}));const record=(phase)=>fetch('/consent',{{method:'POST',headers:{{'Content-Type':'application/json'}},body:JSON.stringify({{phase,categories:categories()}})}});const consentSdk=document.getElementById('onetrust-consent-sdk');const settings=document.getElementById('onetrust-pc-sdk');document.getElementById('onetrust-pc-btn-handler').addEventListener('click',()=>{{settings.style.display='block';}});document.getElementById('onetrust-accept-btn-handler').addEventListener('click',()=>{{for(const box of document.querySelectorAll('#onetrust-pc-sdk input'))box.checked=true;record('saved');consentSdk.style.display='none';}});document.querySelector('.save-preference-btn-handler').addEventListener('click',()=>{{record('saved').then(()=>{{document.cookie='OptanonAlertBoxClosed=1; Max-Age=86400';}});consentSdk.style.display='none';}});record('presented');</script></body></html>"
    )
}

#[derive(Default)]
struct Recorded {
    requests: Vec<String>,
    consents: Vec<Value>,
}

#[derive(Default)]
struct Recorder {
    recorded: Mutex<Recorded>,
    changed: Condvar,
}

impl Recorder {
    fn recorded(&self) -> MutexGuard<'_, Recorded> {
        self.recorded.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct RecordingServer {
    server: HttpServer,
    recorder: Arc<Recorder>,
}

impl RecordingServer {
    pub fn new() -> CaseOutcome<Self> {
        let rules = std::fs::read(rules_fixture()).map_err(|error| {
            CaseError::error(
                "FileNotFoundError",
                format!("{}: {error}", rules_fixture().display()),
            )
        })?;
        let page = onetrust_page().into_bytes();
        let recorder = Arc::new(Recorder::default());
        let recording = Arc::clone(&recorder);
        let server = HttpServer::start(
            move |request| {
                if request.method == "POST" {
                    let mut recorded = recording.recorded();
                    recorded.requests.push(request.target.clone());
                    if request.target == CONSENT_RECORD_PATH
                        && let Ok(consent) = serde_json::from_slice::<Value>(&request.body)
                    {
                        recorded.consents.push(consent);
                    }
                    drop(recorded);
                    recording.changed.notify_all();
                    return Some(Response::new(200, "application/json", b"{}".to_vec()));
                }
                recording.recorded().requests.push(request.target.clone());
                recording.changed.notify_all();
                Some(match request.target.as_str() {
                    RULES_PATH => Response::new(200, "application/json", rules.clone()),
                    FIXTURE_PATH => Response::new(200, "text/html; charset=utf-8", page.clone()),
                    PHISHING_LIST_PATH => {
                        Response::new(200, "text/plain; charset=utf-8", PHISHING_LIST.to_vec())
                    }
                    _ => Response::new(
                        200,
                        "text/html; charset=utf-8",
                        b"<html><body>ok</body></html>".to_vec(),
                    ),
                })
            },
            None,
        )
        .map_err(os_error)?;
        Ok(Self { server, recorder })
    }

    pub fn port(&self) -> u16 {
        self.server.port()
    }

    pub fn origin(&self) -> String {
        self.server.base_url()
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin())
    }

    pub fn requests(&self, prefix: &str) -> Vec<String> {
        self.recorder
            .recorded()
            .requests
            .iter()
            .filter(|path| path.starts_with(prefix))
            .cloned()
            .collect()
    }

    pub fn count(&self, prefix: &str) -> usize {
        self.requests(prefix).len()
    }

    pub fn consents(&self, phase: &str) -> Vec<Value> {
        self.recorder
            .recorded()
            .consents
            .iter()
            .filter(|record| record["phase"].as_str() == Some(phase))
            .cloned()
            .collect()
    }

    pub fn wait_for_count(&self, prefix: &str, expected: usize, timeout: Duration) -> bool {
        let deadline = clock::now() + timeout;
        let mut recorded = self.recorder.recorded();
        while recorded
            .requests
            .iter()
            .filter(|path| path.starts_with(prefix))
            .count()
            < expected
        {
            let left = deadline.saturating_duration_since(clock::now());
            if left.is_zero() {
                return false;
            }
            recorded = self
                .recorder
                .changed
                .wait_timeout(recorded, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }

    pub fn close(&mut self) {
        self.server.close();
    }
}

impl Drop for RecordingServer {
    fn drop(&mut self) {
        self.close();
    }
}

fn set_private(path: &Path) -> CaseOutcome {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(PRIVATE_MODE)).map_err(os_error)
}

fn copy_tree(source: &Path, destination: &Path) -> CaseOutcome {
    std::fs::create_dir(destination).map_err(os_error)?;
    let mut entries: Vec<_> = std::fs::read_dir(source)
        .map_err(os_error)?
        .collect::<Result<_, _>>()
        .map_err(os_error)?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let from = entry.path();
        let to = destination.join(entry.file_name());
        if std::fs::metadata(&from).map_err(os_error)?.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            std::fs::write(&to, std::fs::read(&from).map_err(os_error)?).map_err(os_error)?;
        }
    }
    Ok(())
}

fn private_directories(root: &Path) -> CaseOutcome {
    for entry in std::fs::read_dir(root).map_err(os_error)? {
        let path = entry.map_err(os_error)?.path();
        if std::fs::symlink_metadata(&path).map_err(os_error)?.is_dir() {
            set_private(&path)?;
            private_directories(&path)?;
        }
    }
    Ok(())
}

pub fn copy_addon(source: &Path, destination: &Path) -> CaseOutcome<PathBuf> {
    copy_tree(source, destination)?;
    set_private(destination)?;
    private_directories(destination)?;
    Ok(destination.to_path_buf())
}

pub fn local_contents(urls: &Value) -> Vec<Value> {
    let listed: Vec<Value> = match urls {
        Value::String(_) => vec![urls.clone()],
        Value::Array(items) => items.clone(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => Vec::new(),
    };
    listed
        .into_iter()
        .filter(|url| {
            !url.as_str()
                .is_some_and(|url| REMOTE_SCHEMES.iter().any(|scheme| url.starts_with(scheme)))
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct OrderedObject(pub Vec<(String, Value)>);

struct OrderedVisitor;

impl<'de> Visitor<'de> for OrderedVisitor {
    type Value = OrderedObject;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<OrderedObject, A::Error> {
        let mut entries = Vec::new();
        while let Some(entry) = access.next_entry::<String, Value>()? {
            entries.push(entry);
        }
        Ok(OrderedObject(entries))
    }
}

impl<'de> Deserialize<'de> for OrderedObject {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(OrderedVisitor)
    }
}

impl OrderedObject {
    pub fn dumps(&self) -> String {
        format!(
            "{{{}}}",
            self.0
                .iter()
                .map(|(key, value)| format!("{}: {}", python_string(key), python_dumps(value)))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

pub fn offline_ublock_assets(destination: &Path, phishing_list_url: &str) -> CaseOutcome {
    let path = destination.join("assets").join("assets.json");
    let text = std::fs::read_to_string(&path).map_err(os_error)?;
    let mut assets: OrderedObject =
        serde_json::from_str(&text).map_err(|error| CaseError::error("JSONDecodeError", error))?;
    for (_, asset) in &mut assets.0 {
        let Value::Object(fields) = asset else {
            continue;
        };
        for key in UBLOCK_REMOTE_KEYS {
            fields.remove(key);
        }
        let local = local_contents(fields.get("contentURL").unwrap_or(&json!([])));
        if local.is_empty() {
            fields.insert("off".into(), Value::Bool(true));
        } else {
            fields.insert("contentURL".into(), Value::Array(local));
        }
    }
    let Some((_, Value::Object(phishing))) = assets
        .0
        .iter_mut()
        .find(|(key, _)| key == PHISHING_LIST_KEY)
    else {
        return Err(CaseError::error(
            "KeyError",
            python_string(PHISHING_LIST_KEY),
        ));
    };
    phishing.insert("contentURL".into(), Value::from(phishing_list_url));
    std::fs::write(&path, assets.dumps()).map_err(os_error)
}

pub fn offline_ublock(
    source: &Path,
    destination: &Path,
    phishing_list_url: &str,
) -> CaseOutcome<PathBuf> {
    copy_addon(source, destination)?;
    offline_ublock_assets(destination, phishing_list_url)?;
    Ok(destination.to_path_buf())
}

pub fn instrumented_ublock(
    source: &Path,
    destination: &Path,
    origin: &str,
) -> CaseOutcome<PathBuf> {
    offline_ublock(
        source,
        destination,
        &format!("{origin}{PHISHING_LIST_PATH}"),
    )?;
    std::fs::write(
        destination.join(UBLOCK_PROBE_SCRIPT),
        UBLOCK_PROBE_TEMPLATE.replace("ORIGIN", origin),
    )
    .map_err(os_error)?;
    let background = destination.join("background.html");
    let markup = std::fs::read_to_string(&background).map_err(os_error)?;
    std::fs::write(
        &background,
        markup.replace("</body>", &format!("{}</body>", ublock_probe_reference())),
    )
    .map_err(os_error)?;
    Ok(destination.to_path_buf())
}

pub fn instrumented_consent_addon(
    source: &Path,
    destination: &Path,
    origin: &str,
) -> CaseOutcome<PathBuf> {
    copy_addon(source, destination)?;
    let mut replaced = 0;
    let mut scripts: Vec<PathBuf> = std::fs::read_dir(destination)
        .map_err(os_error)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "js"))
        .collect();
    scripts.sort();
    let rules = format!("{origin}{RULES_PATH}");
    for script in scripts {
        let text = std::fs::read_to_string(&script).map_err(os_error)?;
        replaced += text.matches(UPSTREAM_RULE_LIST).count();
        std::fs::write(&script, text.replace(UPSTREAM_RULE_LIST, &rules)).map_err(os_error)?;
    }
    if replaced == 0 {
        return Err(CaseError::error(
            "RuntimeError",
            "Consent-O-Matic no longer names its upstream rule list",
        ));
    }
    let service = destination.join("service.js");
    let original = std::fs::read_to_string(&service).map_err(os_error)?;
    std::fs::write(
        &service,
        format!(
            "{}{original}",
            CONSENT_PROBE_TEMPLATE.replace("ORIGIN", origin)
        ),
    )
    .map_err(os_error)?;
    Ok(destination.to_path_buf())
}

pub fn addon_source(name: &str) -> CaseOutcome<PathBuf> {
    match process_environ()
        .get(name)
        .filter(|value| !value.is_empty())
    {
        Some(value) => Ok(PathBuf::from(value)),
        None => Err(CaseError::error("RuntimeError", format!("set {name}"))),
    }
}

pub struct FirefoxAddonCase {
    pub server: RecordingServer,
    pub addon_paths: [PathBuf; 2],
}

pub const ADDON_START_PREFIXES: [&str; 3] =
    ["/addon/start", "/addon/ready", "/addon/consent-start"];

impl FirefoxAddonCase {
    pub fn set_up(harness: &LiveHarness) -> CaseOutcome<Self> {
        let ublock = addon_source(UBLOCK_PATH_ENV)?;
        let consent = addon_source(CONSENT_O_MATIC_PATH_ENV)?;
        let server = RecordingServer::new()?;
        let addon_paths = [
            instrumented_ublock(&ublock, &harness.root.join("ublock"), &server.origin())?,
            instrumented_consent_addon(&consent, &harness.root.join("consent"), &server.origin())?,
        ];
        Ok(Self {
            server,
            addon_paths,
        })
    }

    pub fn addon_config(
        &self,
        harness: &mut LiveHarness,
        disable_addons: bool,
    ) -> CaseOutcome<Value> {
        harness.config_with(json!({
            "addon_paths": self
                .addon_paths
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>(),
            "disable_addons": disable_addons,
        }))
    }

    pub fn addon_starts(&self) -> Map<String, Value> {
        ADDON_START_PREFIXES
            .iter()
            .map(|prefix| ((*prefix).to_owned(), Value::from(self.server.count(prefix))))
            .collect()
    }

    fn before(starts: &Map<String, Value>, prefix: &str) -> usize {
        starts
            .get(prefix)
            .and_then(Value::as_u64)
            .and_then(|count| usize::try_from(count).ok())
            .unwrap_or(0)
    }

    pub fn assert_addons_started(
        &self,
        ctx: &CaseContext<'_>,
        before: &Map<String, Value>,
    ) -> CaseOutcome {
        ctx.assert_true(
            self.server.wait_for_count(
                "/addon/ready",
                Self::before(before, "/addon/ready") + 1,
                ADDON_STARTUP_TIMEOUT,
            ),
            "uBlock Origin did not finish starting",
        )?;
        ctx.assert_true(
            self.server.wait_for_count(
                "/addon/consent-start",
                Self::before(before, "/addon/consent-start") + 1,
                ADDON_STARTUP_TIMEOUT,
            ),
            "Consent-O-Matic did not start",
        )?;
        ctx.assert_eq(
            Self::before(before, "/addon/start") + 1,
            self.server.count("/addon/start"),
        )?;
        ctx.assert_eq_msg(
            Self::before(before, "/addon/ready") + 1,
            self.server.count("/addon/ready?filtering=true"),
            "inactive",
        )
    }

    pub fn launched(&self, ctx: &mut CaseContext<'_>, config: Value) -> CaseOutcome<Driver> {
        let before = self.addon_starts();
        let adapter = ctx.adapter(Some(config))?;
        let driver = ctx.started(Some(adapter))?;
        self.assert_addons_started(ctx, &before)?;
        Ok(driver)
    }
}
