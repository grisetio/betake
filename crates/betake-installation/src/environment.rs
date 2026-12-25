use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variable {
    SocketPath,
    DataDir,
    RuntimeDir,
    BrokerEngine,
    FirefoxPatchedBrowserDir,
    FirefoxSignedBrowserDir,
    FirefoxReleaseLine,
    AddonPaths,
    DisableAddons,
    UblockPhishingList,
    AccountTierSites,
    TailnetHelper,
    ServeViewOnLoopback,
    FirefoxPrefs,
    RefuseNonlocalConnections,
    MachineIdentity,
    BrowserOutput,
    PrivateIdleStopSeconds,
    StartBrowser,
    SearchEngines,
    IsolatedTestRoot,
    TmpDir,
    Home,
}

impl Variable {
    pub const ALL: &'static [Self] = &[
        Self::SocketPath,
        Self::DataDir,
        Self::RuntimeDir,
        Self::BrokerEngine,
        Self::FirefoxPatchedBrowserDir,
        Self::FirefoxSignedBrowserDir,
        Self::FirefoxReleaseLine,
        Self::AddonPaths,
        Self::DisableAddons,
        Self::UblockPhishingList,
        Self::AccountTierSites,
        Self::TailnetHelper,
        Self::ServeViewOnLoopback,
        Self::FirefoxPrefs,
        Self::RefuseNonlocalConnections,
        Self::MachineIdentity,
        Self::BrowserOutput,
        Self::PrivateIdleStopSeconds,
        Self::StartBrowser,
        Self::SearchEngines,
        Self::IsolatedTestRoot,
        Self::TmpDir,
        Self::Home,
    ];

    pub const fn is_broker_config(self) -> bool {
        match self {
            Self::SocketPath | Self::TmpDir | Self::Home => false,
            Self::DataDir
            | Self::RuntimeDir
            | Self::BrokerEngine
            | Self::FirefoxPatchedBrowserDir
            | Self::FirefoxSignedBrowserDir
            | Self::FirefoxReleaseLine
            | Self::AddonPaths
            | Self::DisableAddons
            | Self::UblockPhishingList
            | Self::AccountTierSites
            | Self::TailnetHelper
            | Self::ServeViewOnLoopback
            | Self::FirefoxPrefs
            | Self::RefuseNonlocalConnections
            | Self::MachineIdentity
            | Self::BrowserOutput
            | Self::PrivateIdleStopSeconds
            | Self::StartBrowser
            | Self::SearchEngines
            | Self::IsolatedTestRoot => true,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::SocketPath => "BETAKE_SOCKET_PATH",
            Self::DataDir => "BETAKE_DATA_DIR",
            Self::RuntimeDir => "BETAKE_RUNTIME_DIR",
            Self::BrokerEngine => "BETAKE_BROKER_ENGINE",
            Self::FirefoxPatchedBrowserDir => "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
            Self::FirefoxSignedBrowserDir => "BETAKE_FIREFOX_SIGNED_BROWSER_DIR",
            Self::FirefoxReleaseLine => "BETAKE_FIREFOX_RELEASE_LINE",
            Self::AddonPaths => "BETAKE_ADDON_PATHS",
            Self::DisableAddons => "BETAKE_DISABLE_ADDONS",
            Self::UblockPhishingList => "BETAKE_UBLOCK_PHISHING_LIST",
            Self::AccountTierSites => "BETAKE_ACCOUNT_TIER_SITES",
            Self::TailnetHelper => "BETAKE_TAILNET_HELPER",
            Self::ServeViewOnLoopback => "BETAKE_SERVE_VIEW_ON_LOOPBACK",
            Self::FirefoxPrefs => "BETAKE_FIREFOX_PREFS",
            Self::RefuseNonlocalConnections => "BETAKE_REFUSE_NONLOCAL_CONNECTIONS",
            Self::MachineIdentity => "BETAKE_MACHINE_IDENTITY",
            Self::BrowserOutput => "BETAKE_BROWSER_OUTPUT",
            Self::PrivateIdleStopSeconds => "BETAKE_PRIVATE_IDLE_STOP_SECONDS",
            Self::StartBrowser => "BETAKE_START_BROWSER",
            Self::SearchEngines => "BETAKE_SEARCH_ENGINES",
            Self::IsolatedTestRoot => "BETAKE_ISOLATED_TEST_ROOT",
            Self::TmpDir => "TMPDIR",
            Self::Home => "HOME",
        }
    }
}

impl fmt::Display for Variable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Environment(HashMap<OsString, OsString>);

impl Environment {
    pub fn of_this_process() -> Self {
        std::env::vars_os().collect()
    }

    pub(crate) fn get(&self, variable: Variable) -> Option<&OsStr> {
        self.0
            .get(OsStr::new(variable.name()))
            .map(OsString::as_os_str)
    }

    pub(crate) fn filled(&self, variable: Variable) -> Option<&OsStr> {
        self.get(variable).filter(|value| !value.is_empty())
    }
}

impl<Name: Into<OsString>, Value: Into<OsString>> FromIterator<(Name, Value)> for Environment {
    fn from_iter<Pairs: IntoIterator<Item = (Name, Value)>>(pairs: Pairs) -> Self {
        Self(
            pairs
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        )
    }
}
