use crate::crash::Crash;
use crate::pydate::{Date, Instant};
use crate::pyjson::{JsonValue, PyStr};
use crate::version::{FirefoxVersion, ReleaseLine};

pub const PRODUCT_DETAILS_URL: &str = "https://product-details.mozilla.org/1.0/firefox.json";
const RELEASE_KEY_PREFIX: &str = "firefox-";
const ESR_KEY_SUFFIX: &str = "esr";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamRelease {
    pub version: FirefoxVersion,
    pub published_on: Date,
}

impl UpstreamRelease {
    pub fn published_at(&self) -> Instant {
        self.published_on.midnight_utc()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReleaseDataProblem {
    #[error("product details are unreadable")]
    Refused,
    #[error("{0}")]
    Crash(Crash),
}

fn ends_with(text: &PyStr, suffix: &str) -> bool {
    let suffix: Vec<u16> = suffix.encode_utf16().collect();
    text.units().ends_with(&suffix)
}

fn starts_with(text: &PyStr, prefix: &str) -> bool {
    let prefix: Vec<u16> = prefix.encode_utf16().collect();
    text.units().starts_with(&prefix)
}

fn on_line(key: &PyStr, category: Option<&JsonValue>, line: ReleaseLine) -> Result<bool, Crash> {
    let is_esr = ends_with(key, ESR_KEY_SUFFIX);
    if line == ReleaseLine::Esr {
        return Ok(is_esr);
    }
    if is_esr {
        return Ok(false);
    }
    match category {
        Some(JsonValue::Str(text)) => Ok(text.is("major") || text.is("stability")),
        Some(value) if !value.is_hashable() => Err(Crash::TypeError),
        Some(_) | None => Ok(false),
    }
}

fn release(entry: &JsonValue) -> Result<UpstreamRelease, ReleaseDataProblem> {
    let (Some(JsonValue::Str(version)), Some(JsonValue::Str(published))) =
        (entry.get("version"), entry.get("date"))
    else {
        return Err(ReleaseDataProblem::Refused);
    };
    let version = version
        .to_utf8()
        .and_then(|text| FirefoxVersion::parse(&text).ok())
        .ok_or(ReleaseDataProblem::Refused)?;
    let published_on = Date::from_isoformat(published).ok_or(ReleaseDataProblem::Refused)?;
    Ok(UpstreamRelease {
        version,
        published_on,
    })
}

pub fn line_releases(
    document: &JsonValue,
    line: ReleaseLine,
    since: Date,
) -> Result<Vec<UpstreamRelease>, ReleaseDataProblem> {
    let Some(JsonValue::Object(releases)) = document.get("releases") else {
        return Err(ReleaseDataProblem::Refused);
    };
    let mut found: Vec<UpstreamRelease> = Vec::new();
    for (key, entry) in releases {
        if !starts_with(key, RELEASE_KEY_PREFIX) {
            continue;
        }
        let JsonValue::Object(_) = entry else {
            continue;
        };
        if !on_line(key, entry.get("category"), line).map_err(ReleaseDataProblem::Crash)? {
            continue;
        }
        let release = release(entry)?;
        match found
            .iter_mut()
            .find(|known| known.version == release.version)
        {
            Some(known) => *known = release,
            None => found.push(release),
        }
    }
    let newest = found
        .iter()
        .map(|release| release.version.clone())
        .max()
        .ok_or(ReleaseDataProblem::Refused)?;
    let mut kept: Vec<UpstreamRelease> = found
        .into_iter()
        .filter(|release| release.published_on >= since || release.version == newest)
        .collect();
    kept.sort_by(|left, right| left.version.cmp(&right.version));
    Ok(kept)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningBranch {
    pub newest: Option<FirefoxVersion>,
    pub ahead: Vec<FirefoxVersion>,
}

pub fn running_branch(
    line: ReleaseLine,
    running: &FirefoxVersion,
    releases: &[UpstreamRelease],
) -> RunningBranch {
    let own: Vec<&UpstreamRelease> = releases
        .iter()
        .filter(|release| line == ReleaseLine::Rapid || release.version.same_major(running))
        .collect();
    let mut ahead: Vec<&UpstreamRelease> = own
        .iter()
        .copied()
        .filter(|release| release.version > *running)
        .collect();
    if line == ReleaseLine::Esr {
        let last_own = own.iter().map(|release| release.published_on).max();
        for release in releases {
            if release.version.major_after(running)
                && last_own.is_none_or(|last| release.published_on > last)
                && !ahead.contains(&release)
            {
                ahead.push(release);
            }
        }
    }
    let newest = own
        .iter()
        .chain(ahead.iter())
        .map(|release| release.version.clone())
        .max();
    let mut versions: Vec<FirefoxVersion> = Vec::new();
    for release in ahead {
        if !versions.contains(&release.version) {
            versions.push(release.version.clone());
        }
    }
    versions.sort();
    RunningBranch {
        newest,
        ahead: versions,
    }
}
