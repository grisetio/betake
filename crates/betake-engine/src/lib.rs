mod args;
mod chrome;
mod csv;
mod files;
mod firefox;
mod http;
mod json;
mod playwright;
mod repository;
mod scratch;
mod tar;
mod text;

use std::io::Write;
use std::path::{Path, PathBuf};

use args::{Outcome, Parsed, Spec, UsageError};
use betake_security_watch::pynum::{parse_float, parse_int};
use chrome::ListingError;
use files::IoError;
use firefox::patchset::{self, Directory, GitHub, PatchSet, PatchSetError, emit};
use firefox::release_lines::{self as lines, ReportError, Window};
use http::Web;
use playwright::RebuildError;
use repository::RepositoryError;

#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("{0}")]
    Usage(#[from] UsageError),
    #[error("{0}")]
    Repository(#[from] RepositoryError),
    #[error("{0}")]
    PatchSet(#[from] PatchSetError),
    #[error("{0}")]
    Report(#[from] ReportError),
    #[error("--work {0} lies inside the tracked tree")]
    TrackedWork(String),
    #[error("{0}")]
    Rebuild(#[from] RebuildError),
    #[error("{0}")]
    Listing(#[from] ListingError),
    #[error("{0}")]
    Io(#[from] IoError),
}

impl Failure {
    fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_) | Self::Repository(_) | Self::PatchSet(_) | Self::TrackedWork(_) => 2,
            Self::Report(_) | Self::Rebuild(_) | Self::Listing(_) | Self::Io(_) => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Series,
    SeriesManifest,
    Check,
    Canary,
    Manifest,
    TreeManifest,
    Cadence,
    Lag,
    Adoption,
    Pageviews,
    Statcounter,
    Churn,
    Port,
    Rebuild,
    ChromeUpdate,
}

const ENGINE_DIR: &str = "--engine-dir";
const SOURCE: &str = "--source";
const TAG: &str = "--tag";
const REVISION: &str = "--revision";
const APP_DIR: &str = "--app-dir";
const PRODUCT_DETAILS: &str = "--product-details";
const ADVISORIES: &str = "--advisories";
const BUILD_MINUTES: &str = "--build-minutes";
const CATCH_UP_DAYS: &str = "--catch-up-days";
const LATEST_VERSION: &str = "--latest-version";
const TABLE: &str = "--table";
const OS: &str = "--os";
const BROWSER: &str = "--browser";
const MAJOR: &str = "--major";
const SINCE: &str = "--since";
const UNTIL: &str = "--until";
const WORK: &str = "--work";
const OUTPUT: &str = "--output";

impl Command {
    const ALL: [Self; 15] = [
        Self::Series,
        Self::SeriesManifest,
        Self::Check,
        Self::Canary,
        Self::Manifest,
        Self::TreeManifest,
        Self::Cadence,
        Self::Lag,
        Self::Adoption,
        Self::Pageviews,
        Self::Statcounter,
        Self::Churn,
        Self::Port,
        Self::Rebuild,
        Self::ChromeUpdate,
    ];

    fn words(self) -> &'static [&'static str] {
        match self {
            Self::Series => &["firefox", "series"],
            Self::SeriesManifest => &["firefox", "series-manifest"],
            Self::Check => &["firefox", "check"],
            Self::Canary => &["firefox", "canary"],
            Self::Manifest => &["firefox", "manifest"],
            Self::TreeManifest => &["firefox", "tree-manifest"],
            Self::Cadence => &["firefox", "release-lines", "cadence"],
            Self::Lag => &["firefox", "release-lines", "lag"],
            Self::Adoption => &["firefox", "release-lines", "adoption"],
            Self::Pageviews => &["firefox", "release-lines", "pageviews"],
            Self::Statcounter => &["firefox", "release-lines", "statcounter"],
            Self::Churn => &["firefox", "release-lines", "churn"],
            Self::Port => &["firefox", "release-lines", "port"],
            Self::Rebuild => &["playwright", "rebuild"],
            Self::ChromeUpdate => &["chrome", "update"],
        }
    }

    fn spec(self) -> Spec {
        let (usage, options, least, most): (
            &'static str,
            &'static [&'static str],
            usize,
            Option<usize>,
        ) = match self {
            Self::Series => (
                "betake-engine firefox series [--engine-dir DIR]",
                &[ENGINE_DIR],
                0,
                Some(0),
            ),
            Self::SeriesManifest => (
                "betake-engine firefox series-manifest [--engine-dir DIR]",
                &[ENGINE_DIR],
                0,
                Some(0),
            ),
            Self::Check => (
                "betake-engine firefox check [--engine-dir DIR] [--source DIR] [REF ...]",
                &[ENGINE_DIR, SOURCE],
                0,
                None,
            ),
            Self::Canary => (
                "betake-engine firefox canary [--engine-dir DIR]",
                &[ENGINE_DIR],
                0,
                Some(0),
            ),
            Self::Manifest => (
                "betake-engine firefox manifest --source DIR --tag TAG --revision REVISION --app-dir DIR [--engine-dir DIR]",
                &[ENGINE_DIR, SOURCE, TAG, REVISION, APP_DIR],
                0,
                Some(0),
            ),
            Self::TreeManifest => (
                "betake-engine firefox tree-manifest --source DIR --app-dir DIR [--engine-dir DIR]",
                &[ENGINE_DIR, SOURCE, APP_DIR],
                0,
                Some(0),
            ),
            Self::Cadence => (
                "betake-engine firefox release-lines cadence --product-details FILE --advisories DIR [--advisories DIR ...] --build-minutes MINUTES --since DATE --until DATE",
                &[PRODUCT_DETAILS, ADVISORIES, BUILD_MINUTES, SINCE, UNTIL],
                0,
                Some(0),
            ),
            Self::Lag => (
                "betake-engine firefox release-lines lag --product-details FILE --catch-up-days DAYS [--catch-up-days DAYS ...] --since DATE --until DATE",
                &[PRODUCT_DETAILS, CATCH_UP_DAYS, SINCE, UNTIL],
                0,
                Some(0),
            ),
            Self::Adoption => (
                "betake-engine firefox release-lines adoption --product-details FILE --latest-version FILE --since DATE --until DATE",
                &[PRODUCT_DETAILS, LATEST_VERSION, SINCE, UNTIL],
                0,
                Some(0),
            ),
            Self::Pageviews => (
                "betake-engine firefox release-lines pageviews --table FILE --os OS --browser BROWSER --major MAJOR [--major MAJOR ...] --since DATE --until DATE",
                &[TABLE, OS, BROWSER, MAJOR, SINCE, UNTIL],
                0,
                Some(0),
            ),
            Self::Statcounter => (
                "betake-engine firefox release-lines statcounter --table FILE --browser BROWSER --major MAJOR [--major MAJOR ...]",
                &[TABLE, BROWSER, MAJOR],
                0,
                Some(0),
            ),
            Self::Churn => (
                "betake-engine firefox release-lines churn [--engine-dir DIR] REF [REF ...]",
                &[ENGINE_DIR],
                1,
                None,
            ),
            Self::Port => (
                "betake-engine firefox release-lines port [--engine-dir DIR] FROM_REF TO_REF",
                &[ENGINE_DIR],
                2,
                Some(2),
            ),
            Self::Rebuild => (
                "betake-engine playwright rebuild --work DIR [--output FILE]",
                &[WORK, OUTPUT],
                0,
                Some(0),
            ),
            Self::ChromeUpdate => ("betake-engine chrome update", &[], 0, Some(0)),
        };
        Spec {
            usage,
            options,
            least,
            most,
        }
    }

    fn find(arguments: &[String]) -> Option<Self> {
        Self::ALL.into_iter().find(|command| {
            let words = command.words();
            arguments.len() >= words.len()
                && words
                    .iter()
                    .zip(arguments)
                    .all(|(word, argument)| word == argument)
        })
    }
}

pub fn run(arguments: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let Some(command) = Command::find(arguments) else {
        let _ = writeln!(err, "betake-engine: unknown command; run one of:");
        for command in Command::ALL {
            let _ = writeln!(err, "  {}", command.spec().usage);
        }
        return 2;
    };
    let rest = arguments.get(command.words().len()..).unwrap_or_default();
    let parsed = match command.spec().parse(rest) {
        Ok(Outcome::Parsed(parsed)) => parsed,
        Ok(Outcome::Help(usage)) => {
            let _ = writeln!(out, "usage: {usage}");
            return 0;
        }
        Err(error) => return failed(err, command, &Failure::Usage(error)),
    };
    match execute(command, &parsed, out) {
        Ok(code) => code,
        Err(failure) => failed(err, command, &failure),
    }
}

fn failed(err: &mut dyn Write, command: Command, failure: &Failure) -> u8 {
    let _ = writeln!(
        err,
        "betake-engine {}: {failure}",
        command.words().join(" ")
    );
    failure.exit_code()
}

fn engine_dir(parsed: &Parsed) -> Result<PathBuf, Failure> {
    match parsed.optional(ENGINE_DIR) {
        Some(directory) => Ok(PathBuf::from(directory)),
        None => Ok(repository::root()?.join("engine").join("firefox")),
    }
}

fn day(
    parsed: &Parsed,
    option: &'static str,
) -> Result<betake_security_watch::pydate::Date, Failure> {
    let text = parsed.required(option)?;
    Ok(lines::date(text).ok_or_else(|| parsed.invalid(option, text, "an ISO date"))?)
}

fn window(parsed: &Parsed) -> Result<Window, Failure> {
    Ok(Window::new(day(parsed, SINCE)?, day(parsed, UNTIL)?)?)
}

fn execute(command: Command, parsed: &Parsed, out: &mut dyn Write) -> Result<u8, Failure> {
    match command {
        Command::Series => {
            for patch in PatchSet::load(&engine_dir(parsed)?)?.patches {
                emit(out, &patch.path.display().to_string());
            }
            Ok(0)
        }
        Command::SeriesManifest => {
            let document = patchset::series_document(&PatchSet::load(&engine_dir(parsed)?)?)?;
            let _ = write!(out, "{document}");
            Ok(0)
        }
        Command::Check => {
            let patch_set = PatchSet::load(&engine_dir(parsed)?)?;
            let mut references = parsed.positional().to_vec();
            if references.is_empty() {
                references.push(patch_set.pinned()?.0);
            }
            Ok(match parsed.optional(SOURCE) {
                Some(source) => {
                    patchset::report(out, &patch_set, &references, &mut Directory(source.into()))?
                }
                None => patchset::report(
                    out,
                    &patch_set,
                    &references,
                    &mut GitHub(Web::from_environment()),
                )?,
            })
        }
        Command::Canary => {
            let patch_set = PatchSet::load(&engine_dir(parsed)?)?;
            let mut web = Web::from_environment();
            let references = patchset::canary_refs(&patchset::product_details(&mut web)?)?;
            Ok(patchset::report(
                out,
                &patch_set,
                &references,
                &mut GitHub(web),
            )?)
        }
        Command::Manifest => {
            let patch_set = PatchSet::load(&engine_dir(parsed)?)?;
            let target = patchset::write_manifest(
                &patch_set,
                Path::new(parsed.required(SOURCE)?),
                parsed.required(TAG)?,
                parsed.required(REVISION)?,
                Path::new(parsed.required(APP_DIR)?),
            )?;
            emit(out, &target.display().to_string());
            Ok(0)
        }
        Command::TreeManifest => {
            let patch_set = PatchSet::load(&engine_dir(parsed)?)?;
            let target = patchset::write_tree_manifest(
                &patch_set,
                Path::new(parsed.required(SOURCE)?),
                Path::new(parsed.required(APP_DIR)?),
            )?;
            emit(out, &target.display().to_string());
            Ok(0)
        }
        Command::Cadence => cadence(parsed, out),
        Command::Lag => lag(parsed, out),
        Command::Adoption => {
            let window = window(parsed)?;
            let document = lines::read_json(Path::new(parsed.required(PRODUCT_DETAILS)?))?;
            let series = lines::adoption_series(&lines::read_serde_json(Path::new(
                parsed.required(LATEST_VERSION)?,
            ))?)?;
            let rapid = lines::line_releases(
                &document,
                betake_security_watch::version::ReleaseLine::Rapid,
            )?;
            emit(out, "version\tweek\tpercent-on-latest");
            for share in lines::release_week_shares(&series, &rapid, window) {
                emit(
                    out,
                    &format!("{}\t{}\t{:.1}", share.version, share.week, share.percent),
                );
            }
            Ok(0)
        }
        Command::Pageviews => pageviews(parsed, out),
        Command::Statcounter => {
            let majors = parsed.repeated(MAJOR)?;
            let table = files::read_text(Path::new(parsed.required(TABLE)?))?;
            let shares = lines::family_shares(&csv::rows(&table, ','), parsed.required(BROWSER)?)?;
            let share = |major: &str| {
                shares
                    .iter()
                    .find(|(known, _)| known == major)
                    .map_or(0.0, |(_, share)| *share)
            };
            for major in &majors {
                emit(out, &format!("{major}\t{:.1}", share(major)));
            }
            let listed = text::python_sum(majors.iter().map(|major| share(major)));
            emit(out, &format!("listed\t{listed:.1}"));
            Ok(0)
        }
        Command::Churn => {
            let patch_set = PatchSet::load(&engine_dir(parsed)?)?;
            let steps = lines::changed_paths(
                &patch_set,
                parsed.positional(),
                &mut GitHub(Web::from_environment()),
            )?;
            for (before, after, changed) in steps {
                emit(
                    out,
                    &format!("{before}\t{after}\t{}\t{}", changed.len(), joined(&changed)),
                );
            }
            Ok(0)
        }
        Command::Port => {
            let patch_set = PatchSet::load(&engine_dir(parsed)?)?;
            let [from_ref, to_ref] = parsed.positional() else {
                return Ok(2);
            };
            let outcomes = lines::port_outcomes(
                &patch_set,
                from_ref,
                to_ref,
                &mut GitHub(Web::from_environment()),
            )?;
            for outcome in outcomes {
                emit(
                    out,
                    &format!(
                        "{}\t{}\t{}",
                        outcome.patch,
                        outcome.conflicts,
                        joined(&outcome.files)
                    ),
                );
            }
            Ok(0)
        }
        Command::Rebuild => rebuild(parsed),
        Command::ChromeUpdate => {
            let pin = repository::root()?.join(chrome::PIN);
            let mut web = Web::from_environment();
            let listing = chrome::fetch_listing(&mut web)?;
            let (release, changed) = chrome::update(&pin, &listing, &mut |url| {
                chrome::archive_digest(&mut web, url)
            })?;
            let state = if changed { "pinned" } else { "already pinned" };
            emit(
                out,
                &format!("{state}: Chrome for Testing {}", release.version),
            );
            Ok(0)
        }
    }
}

fn joined(paths: &[String]) -> String {
    if paths.is_empty() {
        return "-".to_owned();
    }
    paths.join(",")
}

fn cadence(parsed: &Parsed, out: &mut dyn Write) -> Result<u8, Failure> {
    let minutes_text = parsed.required(BUILD_MINUTES)?;
    let minutes = parse_float(minutes_text)
        .map_err(|_| parsed.invalid(BUILD_MINUTES, minutes_text, "a number"))?;
    let window = window(parsed)?;
    let document = lines::read_json(Path::new(parsed.required(PRODUCT_DETAILS)?))?;
    let directories: Vec<&Path> = parsed
        .repeated(ADVISORIES)?
        .into_iter()
        .map(Path::new)
        .collect();
    let counts = lines::line_counts(&document, &lines::load_advisories(&directories)?, window)?;
    emit(
        out,
        "line\treleases\tmajors\tsecurity\tsecurity-alone\texploited\tbuild-hours",
    );
    for count in counts {
        emit(
            out,
            &format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{:.1}",
                count.line,
                count.releases,
                count.majors,
                count.security_releases,
                count.alone_security_releases,
                count.exploited_advisories,
                count.build_hours(minutes)
            ),
        );
    }
    Ok(0)
}

fn lag(parsed: &Parsed, out: &mut dyn Write) -> Result<u8, Failure> {
    let mut catch_ups = Vec::new();
    for text in parsed.repeated(CATCH_UP_DAYS)? {
        let days = parse_int(text, 10)
            .ok()
            .and_then(|number| number.decimal().ok())
            .and_then(|decimal| decimal.parse::<i64>().ok())
            .ok_or_else(|| parsed.invalid(CATCH_UP_DAYS, text, "an integer"))?;
        catch_ups.push(days);
    }
    let window = window(parsed)?;
    let document = lines::read_json(Path::new(parsed.required(PRODUCT_DETAILS)?))?;
    let gap = lines::esr_major_gap(&document, window)?;
    emit(
        out,
        &format!(
            "esr-majors-behind\tmean {:.1}\tmin {}\tmax {}\tdays {}",
            gap.mean,
            gap.smallest,
            gap.largest,
            window.days()
        ),
    );
    for catch_up in catch_ups {
        let behind = lines::days_behind_newest_major(&document, window, catch_up)?;
        emit(
            out,
            &format!("rapid-days-one-major-behind\tcatch-up {catch_up}\t{behind}"),
        );
    }
    Ok(0)
}

fn pageviews(parsed: &Parsed, out: &mut dyn Write) -> Result<u8, Failure> {
    let majors = parsed.repeated(MAJOR)?;
    let window = window(parsed)?;
    let table = files::read_text(Path::new(parsed.required(TABLE)?))?;
    let weeks = lines::pageview_shares(
        &csv::rows(&table, '\t'),
        parsed.required(OS)?,
        parsed.required(BROWSER)?,
        window,
    )?;
    let mut header = vec!["week"];
    header.push("views");
    header.extend(majors.iter().copied());
    header.push("listed");
    emit(out, &header.join("\t"));
    for week in weeks {
        let mut cells = vec![week.period.to_string(), week.views.to_string()];
        cells.extend(
            majors
                .iter()
                .map(|major| format!("{:.1}", week.share(major))),
        );
        cells.push(format!("{:.1}", week.total(&majors)));
        emit(out, &cells.join("\t"));
    }
    Ok(0)
}

fn rebuild(parsed: &Parsed) -> Result<u8, Failure> {
    let repository = repository::root()?;
    let work = files::resolve(Path::new(parsed.required(WORK)?))?;
    if playwright::tracked_work_dir(&repository, &work)? {
        return Err(Failure::TrackedWork(work.display().to_string()));
    }
    let output = parsed
        .optional(OUTPUT)
        .map_or_else(|| repository.join(playwright::BUNDLE), PathBuf::from);
    let pins = playwright::Pins::load(&repository.join(playwright::ENGINE_DIR))?;
    let bundle = playwright::rebuild(
        &work,
        &repository.join(playwright::ENGINE_DIR),
        &pins,
        &mut Web::from_environment(),
    )?;
    files::write(&output, bundle.as_bytes())?;
    Ok(0)
}
