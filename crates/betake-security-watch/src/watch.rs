use std::path::Path;

use crate::advisory::{
    Advisory, AdvisoryProblem, Announced, advisory_file_url, advisory_sort_key, is_advisory_name,
    listing_url, parse_advisory,
};
use crate::crash::Crash;
use crate::fetch::{Fetch, FetchError};
use crate::hold::{
    AdvisoryVerdict, WatchState, WatchStateProblem, WatchedRelease, parse_watch_state,
    watch_state_path,
};
use crate::protected_fs::{WriteError, replace_private_file};
use crate::pydate::{Date, Instant, Span};
use crate::pyjson::{JsonError, JsonValue, PyStr, loads_bytes};
use crate::releases::{PRODUCT_DETAILS_URL, ReleaseDataProblem, UpstreamRelease, line_releases};
use crate::version::{FirefoxVersion, ReleaseLine};

const RECHECK_WINDOW: Span = Span::days(8);
const ADVISORY_LAG_DAYS: i64 = 1;
const RELEASE_HORIZON: Span = Span::days(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failure {
    Fetch,
    Crash(Crash),
}

impl From<Crash> for Failure {
    fn from(crash: Crash) -> Self {
        Self::Crash(crash)
    }
}

impl From<FetchError> for Failure {
    fn from(error: FetchError) -> Self {
        match error {
            FetchError::Refused { .. } => Self::Fetch,
            FetchError::Crash(crash) => Self::Crash(crash),
        }
    }
}

fn json_failure(error: JsonError) -> Failure {
    match error {
        JsonError::TooDeep => Failure::Crash(Crash::RecursionError),
        JsonError::Malformed | JsonError::Undecodable | JsonError::IntegerTooLong => Failure::Fetch,
    }
}

fn fetch_advisory(name: &str, fetch: &mut dyn Fetch) -> Result<Advisory, Failure> {
    let url = advisory_file_url(name)?;
    let payload = fetch.fetch(&url)?;
    let source = std::str::from_utf8(&payload).map_err(|_| Failure::Fetch)?;
    parse_advisory(name, source).map_err(|problem| match problem {
        AdvisoryProblem::Refused => Failure::Fetch,
        AdvisoryProblem::Crash(crash) => Failure::Crash(crash),
    })
}

fn advisory_names(years: &[i64], fetch: &mut dyn Fetch) -> Result<Vec<String>, Failure> {
    let mut names = Vec::new();
    for &year in years {
        let payload = match fetch.fetch(&listing_url(year)) {
            Ok(payload) => payload,
            Err(FetchError::Refused { status: Some(404) }) => continue,
            Err(error) => return Err(error.into()),
        };
        let JsonValue::List(entries) = loads_bytes(&payload).map_err(json_failure)? else {
            return Err(Failure::Fetch);
        };
        for entry in entries {
            let Some(JsonValue::Str(name)) = entry.get("name") else {
                continue;
            };
            let Some(name) = name.to_utf8() else {
                continue;
            };
            if let Some(stem) = name.strip_suffix(".yml")
                && is_advisory_name(stem)
            {
                names.push(stem.to_owned());
            }
        }
    }
    let mut keyed = names
        .into_iter()
        .map(|name| advisory_sort_key(&name).map(|key| (key, name)))
        .collect::<Result<Vec<_>, _>>()?;
    keyed.sort_by(|(left, _), (right, _)| right.cmp(left));
    Ok(keyed.into_iter().map(|(_, name)| name).collect())
}

fn announced_before(announced: Option<Announced>, earliest: Date) -> Result<bool, Crash> {
    match announced {
        None => Ok(false),
        Some(Announced::Date(date)) => Ok(date < earliest),
        Some(Announced::DateTime { .. }) => Err(Crash::TypeError),
    }
}

fn find_advisories(
    releases: &[UpstreamRelease],
    line: ReleaseLine,
    fetch: &mut dyn Fetch,
    known: &[(FirefoxVersion, PyStr)],
) -> Result<Vec<(FirefoxVersion, Advisory)>, Failure> {
    let mut found: Vec<(FirefoxVersion, Advisory)> = Vec::new();
    let mut pending: Vec<UpstreamRelease> = Vec::new();
    for release in releases {
        let Some((_, name)) = known
            .iter()
            .find(|(version, _)| *version == release.version)
        else {
            pending.push(release.clone());
            continue;
        };
        let name = name.to_utf8().ok_or(Crash::AdvisoryError)?;
        let advisory = fetch_advisory(&name, fetch)?;
        if advisory.fixes(line, &release.version)? {
            record(&mut found, release.version.clone(), advisory);
        } else {
            pending.push(release.clone());
        }
    }
    let Some(first) = pending.iter().map(|release| release.published_on).min() else {
        return Ok(found);
    };
    let earliest = first
        .add_days(-ADVISORY_LAG_DAYS)
        .ok_or(Crash::OverflowError)?;
    let mut years = Vec::new();
    for release in &pending {
        let lagged = release
            .published_on
            .add_days(ADVISORY_LAG_DAYS)
            .ok_or(Crash::OverflowError)?;
        years.extend([release.published_on.year(), lagged.year()]);
    }
    years.sort_unstable();
    years.dedup();
    for name in advisory_names(&years, fetch)? {
        let advisory = fetch_advisory(&name, fetch)?;
        let mut index = 0;
        while let Some(release) = pending.get(index) {
            if advisory.fixes(line, &release.version)? {
                let release = pending.remove(index);
                record(&mut found, release.version, advisory.clone());
            } else {
                index += 1;
            }
        }
        if pending.is_empty() || announced_before(advisory.announced, earliest)? {
            break;
        }
    }
    Ok(found)
}

fn record(
    found: &mut Vec<(FirefoxVersion, Advisory)>,
    version: FirefoxVersion,
    advisory: Advisory,
) {
    match found.iter_mut().find(|(known, _)| *known == version) {
        Some((_, slot)) => *slot = advisory,
        None => found.push((version, advisory)),
    }
}

fn verdict(release: &UpstreamRelease, advisory: &Advisory) -> WatchedRelease {
    let exploited = advisory.exploited.clone();
    WatchedRelease {
        release: release.clone(),
        verdict: if exploited.is_empty() {
            AdvisoryVerdict::NotExploited
        } else {
            AdvisoryVerdict::Exploited
        },
        advisory: Some(PyStr::from(advisory.name.as_str())),
        exploited,
    }
}

fn needs_advisory(
    release: &UpstreamRelease,
    watched: Option<&WatchedRelease>,
    now: Instant,
) -> bool {
    if watched.is_some_and(|watched| watched.verdict == AdvisoryVerdict::Exploited) {
        return false;
    }
    now.since(release.published_at()) < RECHECK_WINDOW
}

pub fn watch(
    previous: Option<&WatchState>,
    line: ReleaseLine,
    fetch: &mut dyn Fetch,
    now: Instant,
) -> Result<WatchState, Crash> {
    let mut carried: Vec<WatchedRelease> = Vec::new();
    if let Some(previous) = previous.filter(|previous| previous.line == line) {
        for watched in &previous.releases {
            match carried
                .iter_mut()
                .find(|known| known.version() == watched.version())
            {
                Some(slot) => *slot = watched.clone(),
                None => carried.push(watched.clone()),
            }
        }
    }
    let carried_for =
        |version: &FirefoxVersion| carried.iter().find(|watched| watched.version() == version);
    let mut releases_checked_at = previous.and_then(|previous| previous.releases_checked_at);
    let mut releases_failed_at = None;
    let fetched = match fetch.fetch(PRODUCT_DETAILS_URL) {
        Ok(payload) => match loads_bytes(&payload) {
            Ok(document) => {
                let since = now
                    .minus(RELEASE_HORIZON)
                    .and_then(Instant::local_date)
                    .ok_or(Crash::OverflowError)?;
                match line_releases(&document, line, since) {
                    Ok(releases) => Some(releases),
                    Err(ReleaseDataProblem::Refused) => None,
                    Err(ReleaseDataProblem::Crash(crash)) => return Err(crash),
                }
            }
            Err(JsonError::TooDeep) => return Err(Crash::RecursionError),
            Err(JsonError::Malformed | JsonError::Undecodable | JsonError::IntegerTooLong) => None,
        },
        Err(FetchError::Refused { .. }) => None,
        Err(FetchError::Crash(crash)) => return Err(crash),
    };
    let upstream = match fetched {
        Some(releases) => {
            releases_checked_at = Some(now);
            releases
        }
        None => {
            releases_failed_at = Some(now);
            carried
                .iter()
                .map(|watched| watched.release.clone())
                .collect()
        }
    };
    let due: Vec<UpstreamRelease> = upstream
        .iter()
        .filter(|release| needs_advisory(release, carried_for(&release.version), now))
        .cloned()
        .collect();
    let mut advisories_failed_at = None;
    let mut found = Vec::new();
    if !due.is_empty() {
        let mut known: Vec<(FirefoxVersion, PyStr)> = Vec::new();
        for release in &due {
            if let Some(name) =
                carried_for(&release.version).and_then(|watched| watched.advisory.as_ref())
            {
                known.retain(|(version, _)| *version != release.version);
                known.push((release.version.clone(), name.clone()));
            }
        }
        match find_advisories(&due, line, fetch, &known) {
            Ok(advisories) => found = advisories,
            Err(Failure::Fetch) => advisories_failed_at = Some(now),
            Err(Failure::Crash(crash)) => return Err(crash),
        }
    }
    let mut watched_releases = Vec::new();
    for release in &upstream {
        let before = carried_for(&release.version);
        let advisory = found
            .iter()
            .find(|(version, _)| *version == release.version)
            .map(|(_, advisory)| advisory);
        if let Some(advisory) = advisory {
            watched_releases.push(verdict(release, advisory));
        } else if let Some(before) = before.filter(|before| {
            advisories_failed_at.is_some()
                || before.verdict == AdvisoryVerdict::Exploited
                || !due.contains(release)
        }) {
            watched_releases.push(before.clone());
        } else {
            watched_releases.push(WatchedRelease::unknown(release.clone()));
        }
    }
    Ok(WatchState {
        line,
        releases: watched_releases,
        releases_checked_at,
        releases_failed_at,
        advisories_failed_at,
    })
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("{0}")]
    Write(#[from] WriteError),
    #[error("{0}")]
    Crash(#[from] Crash),
}

pub fn read_previous_state(path: &Path) -> Result<Option<WatchState>, Crash> {
    let Ok(payload) = std::fs::read(path) else {
        return Ok(None);
    };
    match parse_watch_state(&payload) {
        Ok(state) => Ok(Some(state)),
        Err(WatchStateProblem::Refused) => Ok(None),
        Err(WatchStateProblem::Crash(crash)) => Err(crash),
    }
}

pub fn run_watch(
    data_dir: &Path,
    line: ReleaseLine,
    fetch: &mut dyn Fetch,
    now: impl FnOnce() -> Instant,
) -> Result<WatchState, RunError> {
    let path = watch_state_path(data_dir);
    let previous = read_previous_state(&path)?;
    let state = watch(previous.as_ref(), line, fetch, now())?;
    replace_private_file(&path, state.to_text().as_bytes())?;
    Ok(state)
}

pub fn release_summary(state: &WatchState) -> String {
    let newest = state.releases.iter().map(WatchedRelease::version).max();
    let exploited: Vec<String> = state
        .releases
        .iter()
        .filter(|watched| !watched.exploited.is_empty())
        .map(|watched| watched.version().to_string())
        .collect();
    let mut parts = vec![format!("{} {} releases", state.releases.len(), state.line)];
    if let Some(newest) = newest {
        parts.push(format!("newest {newest}"));
    }
    if !exploited.is_empty() {
        parts.push(format!("exploited in the wild: {}", exploited.join(", ")));
    }
    parts.join("; ")
}
