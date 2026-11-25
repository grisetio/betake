use betake_protocol::{Object, Value};
use sha2::{Digest, Sha256};

use super::json::python_dumps_sorted;
use super::plan::Build;
use super::release::Release;

const DIGEST_HEX_DIGITS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserMode {
    Headed,
    Headless,
}

impl BrowserMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Headed => "headed",
            Self::Headless => "headless",
        }
    }
}

pub const BROWSER_MODE: BrowserMode = BrowserMode::Headless;

#[derive(Debug, Clone, Copy)]
pub enum Browser<'a> {
    Stopped,
    Running { patches: Option<&'a Object> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchConfiguration {
    pub browser_mode: BrowserMode,
    pub browser_build: String,
    pub addons: Vec<String>,
    pub identity_digest: String,
}

pub fn launch_configuration<'a>(
    build: &Build,
    release: &Release,
    addon_ids: impl IntoIterator<Item = &'a str>,
    browser: Browser<'_>,
) -> LaunchConfiguration {
    let mut material = match browser {
        Browser::Stopped => String::new(),
        Browser::Running { patches } => python_dumps_sorted(
            &patches.map_or(Value::Null, |patches| Value::Object(patches.clone())),
        ),
    };
    if let Some(identity) = build.identity() {
        material.push_str(&python_dumps_sorted(&identity.record()));
    }
    let digest: String = Sha256::digest(material.as_bytes())
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0xf])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .take(DIGEST_HEX_DIGITS)
        .collect();
    LaunchConfiguration {
        browser_mode: BROWSER_MODE,
        browser_build: format!(
            "firefox-{}-{}-{}",
            build.name(),
            release.version,
            release.build_id
        ),
        addons: addon_ids.into_iter().map(str::to_owned).collect(),
        identity_digest: digest,
    }
}
