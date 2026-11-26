use std::fs::File;
use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use crate::crash::Crash;
use crate::pydate::{Date, Instant, ParsedInstant, Span};
use crate::pyjson::{Dumped, JsonError, JsonValue, PyStr, dumps_sorted, loads_utf8};
use crate::pynum::round_tenths;
use crate::releases::{UpstreamRelease, running_branch};
use crate::version::{FirefoxVersion, ReleaseLine};

pub const WATCH_STATE_NAME: &str = "security-watch.json";
const WATCH_STATE_FORMAT: i64 = 1;
pub const TOLERANCE: Span = Span::days(7);
const RELEASES_STALE_AFTER: Span = Span::hours(24);
pub const MAX_WATCH_STATE_BYTES: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvisoryVerdict {
    Exploited,
    NotExploited,
    Unknown,
}

impl AdvisoryVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exploited => "exploited",
            Self::NotExploited => "not_exploited",
            Self::Unknown => "unknown",
        }
    }

    fn parse(text: &PyStr) -> Option<Self> {
        [Self::Exploited, Self::NotExploited, Self::Unknown]
            .into_iter()
            .find(|verdict| text.is(verdict.as_str()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarningReason {
    ExploitedInTheWild,
    ToleranceSpent,
}

impl WarningReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExploitedInTheWild => "exploited_in_the_wild",
            Self::ToleranceSpent => "tolerance_spent",
        }
    }

    fn detail(self) -> &'static str {
        match self {
            Self::ExploitedInTheWild => "Mozilla reports a flaw it fixes as exploited in the wild",
            Self::ToleranceSpent => "the running build has been behind for 7 days",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnknownSource {
    Advisories,
    Releases,
    WatchState,
}

impl UnknownSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Advisories => "advisories",
            Self::Releases => "releases",
            Self::WatchState => "watch_state",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedRelease {
    pub release: UpstreamRelease,
    pub verdict: AdvisoryVerdict,
    pub advisory: Option<PyStr>,
    pub exploited: Vec<PyStr>,
}

impl WatchedRelease {
    pub fn unknown(release: UpstreamRelease) -> Self {
        Self {
            release,
            verdict: AdvisoryVerdict::Unknown,
            advisory: None,
            exploited: Vec::new(),
        }
    }

    pub fn version(&self) -> &FirefoxVersion {
        &self.release.version
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchState {
    pub line: ReleaseLine,
    pub releases: Vec<WatchedRelease>,
    pub releases_checked_at: Option<Instant>,
    pub releases_failed_at: Option<Instant>,
    pub advisories_failed_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WatchStateProblem {
    #[error("the watch state is unreadable")]
    Refused,
    #[error("{0}")]
    Crash(Crash),
}

fn instant_text(value: Option<Instant>) -> Dumped {
    value.map_or(Dumped::Null, |instant| {
        Dumped::Str(PyStr::from(instant.isoformat().as_str()))
    })
}

impl WatchState {
    pub fn to_text(&self) -> String {
        let releases = self
            .releases
            .iter()
            .map(|watched| {
                Dumped::Object(vec![
                    (
                        "version",
                        Dumped::Str(PyStr::from(watched.version().to_string().as_str())),
                    ),
                    (
                        "published_on",
                        Dumped::Str(PyStr::from(
                            watched.release.published_on.isoformat().as_str(),
                        )),
                    ),
                    (
                        "verdict",
                        Dumped::Str(PyStr::from(watched.verdict.as_str())),
                    ),
                    (
                        "advisory",
                        watched.advisory.clone().map_or(Dumped::Null, Dumped::Str),
                    ),
                    (
                        "exploited",
                        Dumped::List(watched.exploited.iter().cloned().map(Dumped::Str).collect()),
                    ),
                ])
            })
            .collect();
        dumps_sorted(&Dumped::Object(vec![
            ("format", Dumped::Int(WATCH_STATE_FORMAT)),
            ("line", Dumped::Str(PyStr::from(self.line.as_str()))),
            (
                "releases_checked_at",
                instant_text(self.releases_checked_at),
            ),
            ("releases_failed_at", instant_text(self.releases_failed_at)),
            (
                "advisories_failed_at",
                instant_text(self.advisories_failed_at),
            ),
            ("releases", Dumped::List(releases)),
        ]))
    }

    fn from_json(document: &JsonValue) -> Option<Self> {
        let JsonValue::Object(_) = document else {
            return None;
        };
        if !document.get("format").is_some_and(JsonValue::equals_one) {
            return None;
        }
        let Some(JsonValue::List(entries)) = document.get("releases") else {
            return None;
        };
        let line = required_text(document, "line")
            .and_then(|text| text.to_utf8())
            .and_then(|text| ReleaseLine::parse(&text))?;
        let releases = entries
            .iter()
            .map(watched_release)
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            line,
            releases,
            releases_checked_at: instant(document, "releases_checked_at")?,
            releases_failed_at: instant(document, "releases_failed_at")?,
            advisories_failed_at: instant(document, "advisories_failed_at")?,
        })
    }
}

fn required_text<'a>(fields: &'a JsonValue, name: &str) -> Option<&'a PyStr> {
    match fields.get(name) {
        Some(JsonValue::Str(text)) => Some(text),
        _ => None,
    }
}

fn instant(fields: &JsonValue, name: &str) -> Option<Option<Instant>> {
    match fields.get(name) {
        None | Some(JsonValue::Null) => Some(None),
        Some(JsonValue::Str(text)) => match Instant::from_isoformat(text)? {
            ParsedInstant::Aware(parsed) => Some(Some(parsed.instant())),
            ParsedInstant::Naive => None,
        },
        Some(_) => None,
    }
}

fn watched_release(entry: &JsonValue) -> Option<WatchedRelease> {
    let JsonValue::Object(_) = entry else {
        return None;
    };
    let advisory = match entry.get("advisory") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::Str(name)) => Some(name.clone()),
        Some(_) => return None,
    };
    let Some(JsonValue::List(flaws)) = entry.get("exploited") else {
        return None;
    };
    let exploited = flaws
        .iter()
        .map(|flaw| match flaw {
            JsonValue::Str(text) => Some(text.clone()),
            JsonValue::Null
            | JsonValue::Bool(_)
            | JsonValue::Int(_)
            | JsonValue::Float(_)
            | JsonValue::List(_)
            | JsonValue::Object(_) => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let version = required_text(entry, "version")?
        .to_utf8()
        .and_then(|text| FirefoxVersion::parse(&text).ok())?;
    let published_on = Date::from_isoformat(required_text(entry, "published_on")?)?;
    let verdict = AdvisoryVerdict::parse(required_text(entry, "verdict")?)?;
    if (verdict == AdvisoryVerdict::Exploited) != !exploited.is_empty() {
        return None;
    }
    if verdict != AdvisoryVerdict::Unknown && advisory.is_none() {
        return None;
    }
    Some(WatchedRelease {
        release: UpstreamRelease {
            version,
            published_on,
        },
        verdict,
        advisory,
        exploited,
    })
}

pub fn watch_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join(WATCH_STATE_NAME)
}

pub fn parse_watch_state(payload: &[u8]) -> Result<WatchState, WatchStateProblem> {
    if payload.len() > MAX_WATCH_STATE_BYTES {
        return Err(WatchStateProblem::Refused);
    }
    let document = loads_utf8(payload).map_err(|error| match error {
        JsonError::Malformed | JsonError::Undecodable => WatchStateProblem::Refused,
        JsonError::IntegerTooLong => WatchStateProblem::Crash(Crash::ValueError),
        JsonError::TooDeep => WatchStateProblem::Crash(Crash::RecursionError),
    })?;
    WatchState::from_json(&document).ok_or(WatchStateProblem::Refused)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityStanding {
    pub line: ReleaseLine,
    pub running: FirefoxVersion,
    pub evaluated_at: Instant,
    pub newest: Option<FirefoxVersion>,
    pub behind_since: Option<Instant>,
    pub checked_at: Option<Instant>,
    pub warning_reason: Option<WarningReason>,
    pub exploited: Vec<PyStr>,
    pub unknown: Vec<UnknownSource>,
}

fn hours(span: Span) -> JsonValue {
    JsonValue::Float(round_tenths(span.total_seconds() / 3600.0))
}

fn optional_text(value: Option<String>) -> JsonValue {
    value.map_or(JsonValue::Null, |text| {
        JsonValue::Str(PyStr::from(text.as_str()))
    })
}

impl SecurityStanding {
    fn new(line: ReleaseLine, running: FirefoxVersion, evaluated_at: Instant) -> Self {
        Self {
            line,
            running,
            evaluated_at,
            newest: None,
            behind_since: None,
            checked_at: None,
            warning_reason: None,
            exploited: Vec::new(),
            unknown: Vec::new(),
        }
    }

    pub fn warning_active(&self) -> bool {
        self.warning_reason.is_some()
    }

    pub fn behind(&self) -> Option<Span> {
        match self.behind_since {
            Some(since) => Some(self.evaluated_at.since(since).max(Span::ZERO)),
            None => self.newest.as_ref().map(|_| Span::ZERO),
        }
    }

    pub fn tolerance_left(&self) -> Option<Span> {
        self.behind()
            .map(|behind| (TOLERANCE - behind).max(Span::ZERO))
    }

    pub fn status(&self) -> JsonValue {
        let field = |name: &str, value: JsonValue| (PyStr::from(name), value);
        JsonValue::Object(vec![
            field("applies", JsonValue::Bool(true)),
            field("line", JsonValue::Str(PyStr::from(self.line.as_str()))),
            field(
                "running_version",
                optional_text(Some(self.running.to_string())),
            ),
            field(
                "newest_version",
                optional_text(self.newest.as_ref().map(ToString::to_string)),
            ),
            field(
                "behind_since",
                optional_text(self.behind_since.map(Instant::isoformat)),
            ),
            field("hours_behind", self.behind().map_or(JsonValue::Null, hours)),
            field(
                "tolerance_hours_left",
                self.tolerance_left().map_or(JsonValue::Null, hours),
            ),
            field("warning", JsonValue::Bool(self.warning_active())),
            field(
                "warning_reason",
                optional_text(self.warning_reason.map(|reason| reason.as_str().to_owned())),
            ),
            field(
                "exploited",
                JsonValue::List(self.exploited.iter().cloned().map(JsonValue::Str).collect()),
            ),
            field(
                "unknown",
                JsonValue::List(
                    self.unknown
                        .iter()
                        .map(|source| JsonValue::Str(PyStr::from(source.as_str())))
                        .collect(),
                ),
            ),
            field(
                "checked_at",
                optional_text(self.checked_at.map(Instant::isoformat)),
            ),
        ])
    }

    pub fn warning(&self) -> Option<JsonValue> {
        let reason = self.warning_reason?;
        let newest = self
            .newest
            .as_ref()
            .map_or_else(|| "None".to_owned(), ToString::to_string);
        let field = |name: &str, value: JsonValue| (PyStr::from(name), value);
        let detail = format!(
            "a security update to Firefox {newest} is pending (running {}) because {}; betake security status shows it",
            self.running,
            reason.detail()
        );
        Some(JsonValue::Object(vec![
            field(
                "code",
                JsonValue::Str(PyStr::from("security_update_pending")),
            ),
            field("detail", JsonValue::Str(PyStr::from(detail.as_str()))),
        ]))
    }
}

fn add_unknown(unknown: &mut Vec<UnknownSource>, source: UnknownSource) {
    if !unknown.contains(&source) {
        unknown.push(source);
        unknown.sort();
    }
}

pub fn evaluate(
    line: ReleaseLine,
    running: &FirefoxVersion,
    state: Option<&WatchState>,
    now: Instant,
    state_current: bool,
) -> SecurityStanding {
    let mut standing = SecurityStanding::new(line, running.clone(), now);
    if !state_current {
        add_unknown(&mut standing.unknown, UnknownSource::WatchState);
    }
    let Some(state) = state.filter(|state| state.line == line) else {
        add_unknown(&mut standing.unknown, UnknownSource::WatchState);
        return standing;
    };
    let releases: Vec<UpstreamRelease> = state
        .releases
        .iter()
        .map(|watched| watched.release.clone())
        .collect();
    let branch = running_branch(line, running, &releases);
    let newer: Vec<&WatchedRelease> = state
        .releases
        .iter()
        .filter(|watched| branch.ahead.contains(watched.version()))
        .collect();
    standing.behind_since = newer
        .iter()
        .map(|watched| watched.release.published_at())
        .min();
    standing.exploited = newer
        .iter()
        .flat_map(|watched| watched.exploited.iter().cloned())
        .collect();
    standing.warning_reason = if !standing.exploited.is_empty() {
        Some(WarningReason::ExploitedInTheWild)
    } else if standing
        .behind_since
        .is_some_and(|since| now.since(since) >= TOLERANCE)
    {
        Some(WarningReason::ToleranceSpent)
    } else {
        None
    };
    let checked_at = state.releases_checked_at;
    let releases_unknown = match checked_at {
        None => true,
        Some(checked) => {
            state
                .releases_failed_at
                .is_some_and(|failed| failed > checked)
                || now.since(checked) > RELEASES_STALE_AFTER
        }
    };
    if releases_unknown {
        add_unknown(&mut standing.unknown, UnknownSource::Releases);
    }
    if !newer.is_empty()
        && (state.advisories_failed_at.is_some()
            || newer
                .iter()
                .any(|watched| watched.verdict == AdvisoryVerdict::Unknown))
    {
        add_unknown(&mut standing.unknown, UnknownSource::Advisories);
    }
    standing.newest = branch.newest;
    standing.checked_at = checked_at;
    standing
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReadKey {
    inode: u64,
    modified_nanos: i128,
    size: u64,
}

#[derive(Debug)]
pub struct SecurityHold {
    state_path: PathBuf,
    running: FirefoxVersion,
    line: ReleaseLine,
    read_key: Option<ReadKey>,
    known: Option<WatchState>,
}

impl SecurityHold {
    pub fn new(state_path: PathBuf, running: FirefoxVersion, line: ReleaseLine) -> Self {
        Self {
            state_path,
            running,
            line,
            read_key: None,
            known: None,
        }
    }

    fn current_state(&mut self) -> Result<bool, Crash> {
        let Ok(metadata) = std::fs::metadata(&self.state_path) else {
            self.read_key = None;
            return Ok(false);
        };
        let key = ReadKey {
            inode: metadata.ino(),
            modified_nanos: i128::from(metadata.mtime()) * 1_000_000_000
                + i128::from(metadata.mtime_nsec()),
            size: metadata.size(),
        };
        if self.read_key == Some(key) {
            return Ok(true);
        }
        let mut payload = Vec::new();
        let read = File::open(&self.state_path).and_then(|file| {
            file.take(u64::try_from(MAX_WATCH_STATE_BYTES + 1).unwrap_or(u64::MAX))
                .read_to_end(&mut payload)
        });
        let parsed = match read {
            Ok(_) => parse_watch_state(&payload),
            Err(_) => Err(WatchStateProblem::Refused),
        };
        match parsed {
            Ok(state) => {
                self.known = Some(state);
                self.read_key = Some(key);
                Ok(true)
            }
            Err(WatchStateProblem::Refused) => {
                self.read_key = None;
                Ok(false)
            }
            Err(WatchStateProblem::Crash(crash)) => Err(crash),
        }
    }

    pub fn standing(&mut self, now: Instant) -> Result<SecurityStanding, Crash> {
        let current = self.current_state()?;
        Ok(evaluate(
            self.line,
            &self.running,
            self.known.as_ref(),
            now,
            current,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{WarningReason, evaluate};
    use crate::pydate::Instant;
    use crate::version::{FirefoxVersion, ReleaseLine};

    #[test]
    fn a_standing_has_a_warning_only_while_an_update_is_pending() {
        let running = FirefoxVersion::parse("140.0").unwrap();
        let mut standing = evaluate(
            ReleaseLine::Rapid,
            &running,
            None,
            Instant::from_unix_micros(0),
            true,
        );
        assert!(!standing.warning_active());
        assert!(standing.warning().is_none());
        for reason in [
            WarningReason::ExploitedInTheWild,
            WarningReason::ToleranceSpent,
        ] {
            standing.warning_reason = Some(reason);
            assert!(standing.warning_active());
            assert!(standing.warning().is_some());
        }
    }
}
