use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use betake_security_watch::advisory::{entry_fixes, parse_advisory};
use betake_security_watch::crash::Crash;
use betake_security_watch::pydate::Date;
use betake_security_watch::pyjson::{JsonValue, PyStr};
use betake_security_watch::releases::{UpstreamRelease, line_releases as upstream_line_releases};
use betake_security_watch::version::{FirefoxVersion, ReleaseLine};

use crate::files::{
    self, IoError, Program, ProgramError, matching, read_text, stem, write, write_creating,
};
use crate::firefox::patchset::{PatchSet, PatchSetError, Source, apply_patch};
use crate::scratch::Scratch;
use crate::text::python_sum;

pub const LINES: [ReleaseLine; 2] = [ReleaseLine::Rapid, ReleaseLine::Esr];

#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    #[error("a window ends on or after its start")]
    Window,
    #[error("product details list no {0} releases or carry one unreadably")]
    Releases(ReleaseLine),
    #[error("{name}: {problem}")]
    Advisory { name: String, problem: String },
    #[error("{0} is not a JSON document")]
    NotJson(String),
    #[error("no release on both lines by {0}")]
    NoRelease(Date),
    #[error("version {0} has no readable major")]
    Major(FirefoxVersion),
    #[error("the adoption report is not an object")]
    AdoptionNotObject,
    #[error("the adoption report carries no default population")]
    NoPopulation,
    #[error("an adoption point is not an object")]
    PointNotObject,
    #[error("an adoption point has no week or value")]
    PointUnreadable,
    #[error("the table row {row} has no {column} column")]
    NoColumn { row: usize, column: &'static str },
    #[error("the table row {row} has {column} {value:?}, which is not {kind}")]
    Cell {
        row: usize,
        column: &'static str,
        value: String,
        kind: &'static str,
    },
    #[error("the table lists no {0} version")]
    NoFamily(String),
    #[error("{0}")]
    Crash(#[from] Crash),
    #[error("{0}")]
    Io(#[from] IoError),
    #[error("{0}")]
    PatchSet(#[from] PatchSetError),
}

impl From<ProgramError> for ReportError {
    fn from(error: ProgramError) -> Self {
        Self::PatchSet(PatchSetError::Program(error))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub start: Date,
    pub end: Date,
}

impl Window {
    pub fn new(start: Date, end: Date) -> Result<Self, ReportError> {
        if end < start {
            return Err(ReportError::Window);
        }
        Ok(Self { start, end })
    }

    pub fn contains(self, day: Date) -> bool {
        self.start <= day && day <= self.end
    }

    pub fn days(self) -> i64 {
        self.end.days_since(self.start) + 1
    }

    pub fn each_day(self) -> impl Iterator<Item = Date> {
        (0..self.days()).filter_map(move |offset| self.start.add_days(offset))
    }
}

pub fn date(text: &str) -> Option<Date> {
    Date::from_isoformat(&PyStr::from(text))
}

fn major(release: &UpstreamRelease) -> Result<u64, ReportError> {
    release
        .version
        .major()
        .ok_or_else(|| ReportError::Major(release.version.clone()))
}

pub fn line_releases(
    document: &JsonValue,
    line: ReleaseLine,
) -> Result<Vec<UpstreamRelease>, ReportError> {
    let since = Date::new(1, 1, 1).ok_or(ReportError::Releases(line))?;
    upstream_line_releases(document, line, since).map_err(|_| ReportError::Releases(line))
}

pub fn tracked_releases(
    releases: &[UpstreamRelease],
    line: ReleaseLine,
) -> Result<Vec<UpstreamRelease>, ReportError> {
    let mut ordered = releases.to_vec();
    ordered.sort_by(|left, right| {
        (left.published_on, &left.version).cmp(&(right.published_on, &right.version))
    });
    if line == ReleaseLine::Rapid {
        return Ok(ordered);
    }
    let mut tracked = Vec::new();
    let mut branch = 0;
    for release in ordered {
        let release_major = major(&release)?;
        branch = branch.max(release_major);
        if release_major == branch {
            tracked.push(release);
        }
    }
    Ok(tracked)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advisory {
    pub name: String,
    pub fixed_in: Vec<String>,
    pub exploited: bool,
}

impl Advisory {
    pub fn fixes(&self, line: ReleaseLine, version: &FirefoxVersion) -> Result<bool, ReportError> {
        for entry in &self.fixed_in {
            if entry_fixes(entry, line, version)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

pub fn load_advisories(directories: &[&Path]) -> Result<Vec<Advisory>, ReportError> {
    let mut advisories = Vec::new();
    for directory in directories {
        for path in matching(directory, "mfsa", ".yml")? {
            let name = stem(&path);
            let parsed = parse_advisory(&name, &read_text(&path)?).map_err(|problem| {
                ReportError::Advisory {
                    name: name.clone(),
                    problem: problem.to_string(),
                }
            })?;
            advisories.push(Advisory {
                name,
                fixed_in: parsed
                    .fixed_in
                    .iter()
                    .map(|entry| entry.to_text_replacing_surrogates())
                    .collect(),
                exploited: !parsed.exploited.is_empty(),
            });
        }
    }
    Ok(advisories)
}

fn fixed_on(
    releases: &[UpstreamRelease],
    advisories: &[Advisory],
    line: ReleaseLine,
) -> Result<Vec<UpstreamRelease>, ReportError> {
    let mut fixed = Vec::new();
    for release in releases {
        for advisory in advisories {
            if advisory.fixes(line, &release.version)? {
                fixed.push(release.clone());
                break;
            }
        }
    }
    Ok(fixed)
}

#[derive(Debug, Clone, PartialEq)]
pub struct LineCount {
    pub line: ReleaseLine,
    pub releases: usize,
    pub majors: usize,
    pub security_releases: usize,
    pub alone_security_releases: usize,
    pub exploited_advisories: usize,
}

impl LineCount {
    pub fn build_hours(&self, minutes_per_build: f64) -> f64 {
        count(self.releases) * minutes_per_build / 60.0
    }
}

fn count(value: usize) -> f64 {
    value as f64
}

fn other(line: ReleaseLine) -> ReleaseLine {
    match line {
        ReleaseLine::Rapid => ReleaseLine::Esr,
        ReleaseLine::Esr => ReleaseLine::Rapid,
    }
}

fn line_index(line: ReleaseLine) -> usize {
    match line {
        ReleaseLine::Rapid => 0,
        ReleaseLine::Esr => 1,
    }
}

pub fn line_counts(
    document: &JsonValue,
    advisories: &[Advisory],
    window: Window,
) -> Result<Vec<LineCount>, ReportError> {
    let mut tracked = Vec::new();
    let mut security = Vec::new();
    for line in LINES {
        let releases = tracked_releases(&line_releases(document, line)?, line)?;
        security.push(fixed_on(&releases, advisories, line)?);
        tracked.push(releases);
    }
    let security_days: Vec<BTreeSet<Date>> = security
        .iter()
        .map(|releases| {
            releases
                .iter()
                .map(|release| release.published_on)
                .collect()
        })
        .collect();
    let mut counts = Vec::new();
    for (index, line) in LINES.into_iter().enumerate() {
        let (own, own_security) = (&tracked[index], &security[index]);
        let inside: Vec<&UpstreamRelease> = own
            .iter()
            .filter(|release| window.contains(release.published_on))
            .collect();
        let secure: Vec<&UpstreamRelease> = own_security
            .iter()
            .filter(|release| window.contains(release.published_on))
            .collect();
        let mut exploited = BTreeSet::new();
        for advisory in advisories.iter().filter(|advisory| advisory.exploited) {
            for release in &secure {
                if advisory.fixes(line, &release.version)? {
                    exploited.insert(advisory.name.as_str());
                }
            }
        }
        let mut inside_majors = BTreeSet::new();
        for release in &inside {
            inside_majors.insert(major(release)?);
        }
        let majors = match line {
            ReleaseLine::Rapid => inside_majors.len(),
            ReleaseLine::Esr => {
                let mut earlier = BTreeSet::new();
                for release in own
                    .iter()
                    .filter(|release| release.published_on < window.start)
                {
                    earlier.insert(major(release)?);
                }
                inside_majors.difference(&earlier).count()
            }
        };
        let other_days = &security_days[line_index(other(line))];
        counts.push(LineCount {
            line,
            releases: inside.len(),
            majors,
            security_releases: secure.len(),
            alone_security_releases: secure
                .iter()
                .filter(|release| !other_days.contains(&release.published_on))
                .count(),
            exploited_advisories: exploited.len(),
        });
    }
    Ok(counts)
}

fn newest_major(releases: &[UpstreamRelease], day: Date) -> Result<Option<u64>, ReportError> {
    let mut newest = None;
    for release in releases
        .iter()
        .filter(|release| release.published_on <= day)
    {
        newest = newest.max(Some(major(release)?));
    }
    Ok(newest)
}

#[derive(Debug, Clone, PartialEq)]
pub struct MajorGap {
    pub mean: f64,
    pub smallest: i64,
    pub largest: i64,
}

fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub fn esr_major_gap(document: &JsonValue, window: Window) -> Result<MajorGap, ReportError> {
    let rapid = tracked_releases(
        &line_releases(document, ReleaseLine::Rapid)?,
        ReleaseLine::Rapid,
    )?;
    let esr = tracked_releases(
        &line_releases(document, ReleaseLine::Esr)?,
        ReleaseLine::Esr,
    )?;
    let mut gaps = Vec::new();
    for day in window.each_day() {
        let (Some(newest), Some(branch)) = (newest_major(&rapid, day)?, newest_major(&esr, day)?)
        else {
            return Err(ReportError::NoRelease(day));
        };
        gaps.push(signed(newest) - signed(branch));
    }
    let total: i64 = gaps.iter().sum();
    Ok(MajorGap {
        mean: exact(total) / count(gaps.len()),
        smallest: gaps.iter().copied().min().unwrap_or_default(),
        largest: gaps.iter().copied().max().unwrap_or_default(),
    })
}

fn exact(value: i64) -> f64 {
    value as f64
}

pub fn days_behind_newest_major(
    document: &JsonValue,
    window: Window,
    catch_up_days: i64,
) -> Result<usize, ReportError> {
    let rapid = tracked_releases(
        &line_releases(document, ReleaseLine::Rapid)?,
        ReleaseLine::Rapid,
    )?;
    let debuts: BTreeSet<Date> = rapid
        .iter()
        .filter(|release| release.version.is_major_release())
        .map(|release| release.published_on)
        .collect();
    Ok(window
        .each_day()
        .filter(|day| {
            debuts
                .range(..=*day)
                .next_back()
                .is_some_and(|latest| day.days_since(*latest) < catch_up_days)
        })
        .count())
}

#[derive(Debug, Clone, PartialEq)]
pub struct WeekShare {
    pub version: String,
    pub week: Date,
    pub percent: f64,
}

pub fn adoption_series(document: &serde_json::Value) -> Result<BTreeMap<Date, f64>, ReportError> {
    let serde_json::Value::Object(report) = document else {
        return Err(ReportError::AdoptionNotObject);
    };
    let points = report
        .get("data")
        .and_then(|data| data.get("populations"))
        .and_then(|populations| populations.get("default"))
        .and_then(serde_json::Value::as_array)
        .ok_or(ReportError::NoPopulation)?;
    let mut series = BTreeMap::new();
    for point in points {
        if !point.is_object() {
            return Err(ReportError::PointNotObject);
        }
        let week = point.get("x").and_then(serde_json::Value::as_str);
        let value = match point.get("y") {
            Some(serde_json::Value::Number(number)) => number.as_f64(),
            Some(serde_json::Value::Bool(flag)) => Some(f64::from(u8::from(*flag))),
            Some(
                serde_json::Value::Null
                | serde_json::Value::String(_)
                | serde_json::Value::Array(_)
                | serde_json::Value::Object(_),
            )
            | None => None,
        };
        let (Some(week), Some(value)) = (week, value) else {
            return Err(ReportError::PointUnreadable);
        };
        series.insert(date(week).ok_or(ReportError::PointUnreadable)?, value);
    }
    Ok(series)
}

pub fn release_week_shares(
    series: &BTreeMap<Date, f64>,
    releases: &[UpstreamRelease],
    window: Window,
) -> Vec<WeekShare> {
    let mut shares: Vec<WeekShare> = releases
        .iter()
        .filter(|release| {
            release.version.is_major_release() && window.contains(release.published_on)
        })
        .filter_map(|release| {
            let week = release
                .published_on
                .add_days(-release.published_on.weekday())?;
            series.get(&week).map(|percent| WeekShare {
                version: release.version.to_string(),
                week,
                percent: *percent,
            })
        })
        .collect();
    shares.sort_by_key(|share| share.week);
    shares
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortOutcome {
    pub patch: String,
    pub conflicts: i32,
    pub files: Vec<String>,
}

#[cfg(test)]
impl PortOutcome {
    pub fn clean(&self) -> bool {
        self.conflicts == 0
    }
}

fn merge_conflicts(ours: &[u8], base: &[u8], theirs: &[u8]) -> Result<i32, ReportError> {
    let scratch = Scratch::new("betake-port-")?;
    let mut paths = Vec::new();
    for (name, content) in [("ours", ours), ("base", base), ("theirs", theirs)] {
        let path = scratch.path().join(name);
        write(&path, content)?;
        paths.push(path.display().to_string());
    }
    let ran = Program::git()
        .arguments(["merge-file", "-p"])
        .arguments(&paths)
        .run()?;
    match ran.code {
        Some(code @ 0..=127) => Ok(code),
        Some(_) | None => Err(ReportError::PatchSet(PatchSetError::MergeFile(
            ran.stderr_text(),
        ))),
    }
}

fn require(source: &mut dyn Source, reference: &str, path: &str) -> Result<Vec<u8>, ReportError> {
    source.fetch(reference, path)?.ok_or_else(|| {
        ReportError::PatchSet(PatchSetError::Missing {
            reference: reference.to_owned(),
            path: path.to_owned(),
        })
    })
}

pub fn port_outcomes(
    patch_set: &PatchSet,
    from_ref: &str,
    to_ref: &str,
    source: &mut dyn Source,
) -> Result<Vec<PortOutcome>, ReportError> {
    let mut outcomes = Vec::new();
    for patch in &patch_set.patches {
        let mut conflicts = 0;
        let mut conflicted = Vec::new();
        let scratch = Scratch::new("betake-port-")?;
        let tree = scratch.path();
        for path in patch
            .paths
            .iter()
            .filter(|path| !patch.created.contains(path))
        {
            write_creating(&tree.join(path), &require(source, from_ref, path)?)?;
        }
        if let Some(error) = apply_patch(tree, patch, &[])? {
            return Err(ReportError::PatchSet(PatchSetError::DoesNotApply {
                name: patch.name.clone(),
                reference: from_ref.to_owned(),
                error,
            }));
        }
        for path in &patch.paths {
            if patch.created.contains(path) {
                if source.fetch(to_ref, path)?.is_some() {
                    conflicts += 1;
                    conflicted.push(path.clone());
                }
                continue;
            }
            let (Some(base), Some(ours)) =
                (source.fetch(from_ref, path)?, source.fetch(to_ref, path)?)
            else {
                return Err(ReportError::PatchSet(PatchSetError::Missing {
                    reference: to_ref.to_owned(),
                    path: path.clone(),
                }));
            };
            let found = merge_conflicts(&ours, &base, &files::read(&tree.join(path))?)?;
            if found > 0 {
                conflicts += found;
                conflicted.push(path.clone());
            }
        }
        outcomes.push(PortOutcome {
            patch: patch.name.clone(),
            conflicts,
            files: conflicted,
        });
    }
    Ok(outcomes)
}

#[derive(Debug, Clone, PartialEq)]
pub struct MajorShares {
    pub period: Date,
    pub views: i64,
    pub percent: Vec<(String, f64)>,
}

impl MajorShares {
    pub fn share(&self, major: &str) -> f64 {
        self.percent
            .iter()
            .find(|(known, _)| known == major)
            .map_or(0.0, |(_, percent)| *percent)
    }

    pub fn total(&self, majors: &[&str]) -> f64 {
        python_sum(majors.iter().map(|major| self.share(major)))
    }
}

fn cell<'a>(
    header: &[String],
    row: &'a [String],
    index: usize,
    column: &'static str,
) -> Result<&'a str, ReportError> {
    header
        .iter()
        .position(|name| name == column)
        .and_then(|position| row.get(position))
        .map(String::as_str)
        .ok_or(ReportError::NoColumn { row: index, column })
}

fn ratio(numerator: i64, denominator: i64) -> f64 {
    exact(numerator) / exact(denominator)
}

pub fn pageview_shares(
    rows: &[Vec<String>],
    os_family: &str,
    browser_family: &str,
    window: Window,
) -> Result<Vec<MajorShares>, ReportError> {
    let mut records = rows.iter().enumerate().filter(|(_, row)| !row.is_empty());
    let Some((_, header)) = records.next() else {
        return Ok(Vec::new());
    };
    let mut views: BTreeMap<Date, Vec<(String, i64)>> = BTreeMap::new();
    for (index, row) in records {
        let row_number = index + 1;
        let week_text = cell(header, row, row_number, "date")?;
        let week = date(week_text).ok_or_else(|| ReportError::Cell {
            row: row_number,
            column: "date",
            value: week_text.to_owned(),
            kind: "an ISO date",
        })?;
        if !window.contains(week)
            || cell(header, row, row_number, "os_family")? != os_family
            || cell(header, row, row_number, "browser_family")? != browser_family
        {
            continue;
        }
        let major = cell(header, row, row_number, "browser_major")?;
        let count_text = cell(header, row, row_number, "view_count")?;
        let count: i64 = count_text.trim().parse().map_err(|_| ReportError::Cell {
            row: row_number,
            column: "view_count",
            value: count_text.to_owned(),
            kind: "an integer",
        })?;
        let by_major = views.entry(week).or_default();
        match by_major.iter_mut().find(|(known, _)| known == major) {
            Some((_, total)) => *total += count,
            None => by_major.push((major.to_owned(), count)),
        }
    }
    Ok(views
        .into_iter()
        .map(|(week, by_major)| {
            let total: i64 = by_major.iter().map(|(_, count)| count).sum();
            MajorShares {
                period: week,
                views: total,
                percent: by_major
                    .into_iter()
                    .map(|(major, count)| (major, ratio(100 * count, total)))
                    .collect(),
            }
        })
        .collect())
}

pub fn family_shares(
    rows: &[Vec<String>],
    browser_family: &str,
) -> Result<Vec<(String, f64)>, ReportError> {
    let prefix = format!("{browser_family} ");
    let mut shares: Vec<(String, f64)> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let [name, share] = row.as_slice() else {
            continue;
        };
        let Some(version) = name.strip_prefix(&prefix) else {
            continue;
        };
        let major = version.split_once('.').map_or(version, |(major, _)| major);
        if major.is_empty() || !major.chars().all(|character| character.is_ascii_digit()) {
            continue;
        }
        let value =
            betake_security_watch::pynum::parse_float(share).map_err(|_| ReportError::Cell {
                row: index + 1,
                column: "share",
                value: share.clone(),
                kind: "a number",
            })?;
        match shares.iter_mut().find(|(known, _)| known == major) {
            Some((_, total)) => *total += value,
            None => shares.push((major.to_owned(), value)),
        }
    }
    let family = python_sum(shares.iter().map(|(_, share)| *share));
    if family == 0.0 {
        return Err(ReportError::NoFamily(browser_family.to_owned()));
    }
    Ok(shares
        .into_iter()
        .map(|(major, share)| (major, 100.0 * share / family))
        .collect())
}

pub type Step = (String, String, Vec<String>);

pub fn changed_paths(
    patch_set: &PatchSet,
    references: &[String],
    source: &mut dyn Source,
) -> Result<Vec<Step>, ReportError> {
    let created = patch_set.created_paths();
    let paths: Vec<String> = patch_set
        .touched_paths()
        .into_iter()
        .filter(|path| !created.contains(path))
        .collect();
    let mut contents: BTreeMap<&str, Vec<Option<Vec<u8>>>> = BTreeMap::new();
    for reference in references {
        let mut fetched = Vec::new();
        for path in &paths {
            fetched.push(source.fetch(reference, path)?);
        }
        contents.insert(reference, fetched);
    }
    Ok(references
        .windows(2)
        .filter_map(|pair| {
            let [before, after] = pair else {
                return None;
            };
            let (old, new) = (
                contents.get(before.as_str())?,
                contents.get(after.as_str())?,
            );
            let changed = paths
                .iter()
                .zip(old.iter().zip(new))
                .filter(|(_, (old, new))| old != new)
                .map(|(path, _)| path.clone())
                .collect();
            Some((before.clone(), after.clone(), changed))
        })
        .collect())
}

pub fn read_json(path: &Path) -> Result<JsonValue, ReportError> {
    let bytes = files::read(path)?;
    betake_security_watch::pyjson::loads_utf8(&bytes)
        .map_err(|_| ReportError::NotJson(path.display().to_string()))
}

pub fn read_serde_json(path: &Path) -> Result<serde_json::Value, ReportError> {
    let bytes = files::read(path)?;
    serde_json::from_slice(&bytes).map_err(|_| ReportError::NotJson(path.display().to_string()))
}
