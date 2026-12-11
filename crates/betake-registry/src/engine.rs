use std::ffi::OsString;

use betake_adapter_protocol::types::Capability;

use crate::named::named;

named! {
    pub enum TabKind {
        SignedIn = "signed-in",
        Lab = "lab",
    }
}

named! {
    pub enum Engine {
        FirefoxPatched = "firefox",
        ChromeForTesting = "chrome",
        WebKit = "webkit",
    }
}

const FIREFOX_PATCHED_CAPABILITIES: &[Capability] = &[
    Capability::Core,
    Capability::Observe,
    Capability::PageScript,
    Capability::PageData,
    Capability::PageSignals,
    Capability::PageActivity,
    Capability::View,
    Capability::Input,
    Capability::Uploads,
    Capability::Dialogs,
    Capability::Downloads,
    Capability::FrameStream,
    Capability::EncodedStream,
    Capability::HandoffInput,
    Capability::Window,
    Capability::PrivateJars,
    Capability::SerialInput,
    Capability::Credentials,
    Capability::Passkeys,
    Capability::Cookies,
];

const CHROME_FOR_TESTING_CAPABILITIES: &[Capability] = &[
    Capability::Core,
    Capability::Observe,
    Capability::PageScript,
    Capability::PageData,
    Capability::PageActivity,
    Capability::View,
    Capability::Input,
    Capability::Uploads,
    Capability::Dialogs,
    Capability::Downloads,
    Capability::FrameStream,
    Capability::Window,
    Capability::Credentials,
    Capability::Passkeys,
    Capability::Cookies,
];

const WEBKIT_CAPABILITIES: &[Capability] = &[
    Capability::Core,
    Capability::Observe,
    Capability::PageScript,
    Capability::View,
    Capability::Input,
    Capability::Uploads,
    Capability::Dialogs,
    Capability::Downloads,
    Capability::Window,
];

impl Engine {
    pub const fn kind(self) -> TabKind {
        match self {
            Self::FirefoxPatched => TabKind::SignedIn,
            Self::ChromeForTesting | Self::WebKit => TabKind::Lab,
        }
    }

    pub const fn capabilities(self) -> &'static [Capability] {
        match self {
            Self::FirefoxPatched => FIREFOX_PATCHED_CAPABILITIES,
            Self::ChromeForTesting => CHROME_FOR_TESTING_CAPABILITIES,
            Self::WebKit => WEBKIT_CAPABILITIES,
        }
    }

    pub fn has(self, capability: Capability) -> bool {
        self.capabilities().contains(&capability)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Component {
    Engine(Engine),
    Lighthouse,
}

impl Component {
    pub const ALL: &'static [Self] = &[
        Self::Engine(Engine::FirefoxPatched),
        Self::Engine(Engine::ChromeForTesting),
        Self::Engine(Engine::WebKit),
        Self::Lighthouse,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Engine(engine) => engine.name(),
            Self::Lighthouse => "lighthouse",
        }
    }

    pub const fn variable(self) -> Option<&'static str> {
        match self {
            Self::Engine(Engine::FirefoxPatched) => None,
            Self::Engine(Engine::ChromeForTesting) => Some("BETAKE_CHROME_FOR_TESTING_DIR"),
            Self::Engine(Engine::WebKit) => Some("BETAKE_WEBKIT_DIR"),
            Self::Lighthouse => Some("BETAKE_LIGHTHOUSE_DIR"),
        }
    }

    const fn bit(self) -> u8 {
        match self {
            Self::Engine(engine) => 1 << engine as u8,
            Self::Lighthouse => 1 << Engine::ALL.len(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Installed(u8);

impl Installed {
    pub const SIGNED_IN: Self = Self(Component::Engine(Engine::FirefoxPatched).bit());

    pub const fn with(self, component: Component) -> Self {
        Self(self.0 | component.bit())
    }

    pub const fn contains(self, component: Component) -> bool {
        self.0 & component.bit() != 0
    }

    pub fn from_variables(read: impl Fn(&str) -> Option<OsString>) -> Self {
        Component::ALL
            .iter()
            .filter(|component| {
                component
                    .variable()
                    .is_none_or(|variable| read(variable).is_some_and(|value| !value.is_empty()))
            })
            .fold(Self(0), |installed, component| installed.with(*component))
    }

    pub fn from_environment() -> Self {
        Self::from_variables(|variable| std::env::var_os(variable))
    }

    pub fn engines(self) -> impl Iterator<Item = Engine> {
        Engine::ALL
            .iter()
            .copied()
            .filter(move |engine| self.contains(Component::Engine(*engine)))
    }

    pub fn has_lab_engine(self) -> bool {
        self.engines().any(|engine| engine.kind() == TabKind::Lab)
    }
}
