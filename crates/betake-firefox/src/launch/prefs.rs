use super::json::python_string_literal;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrefValue {
    Bool(bool),
    Integer(i64),
    Text(String),
}

impl From<bool> for PrefValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i64> for PrefValue {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

impl From<&str> for PrefValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl From<String> for PrefValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Prefs(Vec<(String, PrefValue)>);

impl Prefs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, name: &str, value: impl Into<PrefValue>) {
        let value = value.into();
        match self.0.iter_mut().find(|(known, _)| known == name) {
            Some((_, existing)) => *existing = value,
            None => self.0.push((name.to_owned(), value)),
        }
    }

    pub fn extend(&mut self, other: &Prefs) {
        for (name, value) in other.iter() {
            self.set(name, value.clone());
        }
    }

    pub fn get(&self, name: &str) -> Option<&PrefValue> {
        self.0
            .iter()
            .find_map(|(known, value)| (known == name).then_some(value))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &PrefValue)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value))
    }

    pub fn user_js(&self) -> String {
        self.iter()
            .map(|(name, value)| format!("{}\n", pref_line(name, value)))
            .collect()
    }
}

pub fn pref_line(name: &str, value: &PrefValue) -> String {
    let value = match value {
        PrefValue::Bool(flag) => flag.to_string(),
        PrefValue::Integer(integer) => integer.to_string(),
        PrefValue::Text(text) => python_string_literal(text),
    };
    format!("user_pref({}, {value});", python_string_literal(name))
}

pub const ACCEPTED_DATE_PREF: &str = "termsofuse.acceptedDate";
pub const GPU_PROCESS_PREF: &str = "layers.gpu-process.allow-headless";
pub const STARTUP_SCAN_SCOPES_PREF: &str = "extensions.startupScanScopes";
const PROFILE_ADDON_SCOPE: i64 = 1;
const TERMS_OF_USE_VERSION: i64 = 4;

pub fn driver_prefs() -> Prefs {
    let mut prefs = Prefs::new();
    prefs.set("xpinstall.signatures.required", false);
    prefs.set("extensions.experiments.enabled", true);
    prefs.set("extensions.autoDisableScopes", 0);
    prefs.set(STARTUP_SCAN_SCOPES_PREF, PROFILE_ADDON_SCOPE);
    prefs.set("termsofuse.acceptedVersion", TERMS_OF_USE_VERSION);
    prefs.set("termsofuse.bypassNotification", true);
    prefs.set("browser.shell.checkDefaultBrowser", false);
    prefs.set("browser.startup.homepage_override.mstone", "ignore");
    prefs.set("startup.homepage_welcome_url", "");
    prefs.set("startup.homepage_welcome_url.additional", "");
    prefs.set("browser.aboutwelcome.enabled", false);
    prefs.set("browser.startup.page", 0);
    prefs.set("browser.sessionstore.resume_from_crash", false);
    prefs.set("browser.startup.couldRestoreSession.count", -1);
    prefs.set("browser.tabs.warnOnClose", false);
    prefs.set("browser.warnOnQuit", false);
    prefs.set("toolkit.startup.max_resumed_crashes", -1);
    prefs.set("datareporting.policy.dataSubmissionEnabled", false);
    prefs.set("datareporting.healthreport.uploadEnabled", false);
    prefs.set("app.shield.optoutstudies.enabled", false);
    prefs.set("app.normandy.enabled", false);
    prefs.set("signon.rememberSignons", false);
    prefs.set("signon.autofillForms", false);
    prefs.set("browser.formfill.enable", false);
    prefs.set("extensions.formautofill.addresses.enabled", false);
    prefs.set("extensions.formautofill.creditCards.enabled", false);
    prefs.set("widget.macos.native-context-menus", false);
    prefs.set("browser.download.alwaysOpenPanel", false);
    prefs.set(
        "browser.download.force_save_internally_handled_attachments",
        true,
    );
    prefs.set("print.always_print_silent", false);
    prefs.set("print.prefer_system_dialog", false);
    prefs.set("browser.toolbars.bookmarks.visibility", "never");
    prefs.set("media.eme.enabled", false);
    prefs.set(GPU_PROCESS_PREF, true);
    prefs
}
