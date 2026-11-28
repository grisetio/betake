use std::collections::BTreeMap;
use std::path::PathBuf;

use betake_security_watch::pydate::Date;
use betake_security_watch::pyjson::{JsonValue, loads_utf8};
use betake_security_watch::version::ReleaseLine;
use serde_json::json;

use super::patchset::{PatchSet, PatchSetError, Source};
use super::release_lines::{
    Advisory, ReportError, Window, adoption_series, changed_paths, days_behind_newest_major,
    esr_major_gap, family_shares, line_counts, line_releases, pageview_shares, port_outcomes,
    release_week_shares, tracked_releases,
};
use super::synthetic::{Synthetic, run};
use crate::csv::rows;
use crate::repository;
use crate::scratch::Scratch;

const RELEASES: [(&str, &str, &str, &str); 12] = [
    ("firefox-140.5.0esr", "140.5.0", "2026-06-02", "esr"),
    ("firefox-151.0", "151.0", "2026-06-02", "major"),
    ("firefox-151.0.1", "151.0.1", "2026-06-09", "stability"),
    ("firefox-152.0", "152.0", "2026-06-16", "major"),
    ("firefox-140.6.0esr", "140.6.0", "2026-06-16", "esr"),
    ("firefox-153.0", "153.0", "2026-06-30", "major"),
    ("firefox-153.0esr", "153.0", "2026-06-30", "esr"),
    ("firefox-140.7.0esr", "140.7.0", "2026-07-14", "esr"),
    ("firefox-153.0.1", "153.0.1", "2026-07-07", "stability"),
    ("firefox-154.0", "154.0", "2026-07-14", "major"),
    ("firefox-153.1.0esr", "153.1.0", "2026-07-14", "esr"),
    ("firefox-154.0b3", "154.0b3", "2026-07-01", "dev"),
];

fn product_details() -> JsonValue {
    let releases: serde_json::Map<String, serde_json::Value> = RELEASES
        .iter()
        .map(|(key, version, published, category)| {
            (
                (*key).to_owned(),
                json!({"version": version, "date": published, "category": category}),
            )
        })
        .collect();
    loads_utf8(json!({ "releases": releases }).to_string().as_bytes()).unwrap()
}

fn advisory(name: &str, fixed_in: &[&str], exploited: bool) -> Advisory {
    Advisory {
        name: name.to_owned(),
        fixed_in: fixed_in.iter().map(|entry| (*entry).to_owned()).collect(),
        exploited,
    }
}

fn advisories() -> Vec<Advisory> {
    vec![
        advisory("mfsa2026-1", &["Firefox 152", "Firefox ESR 140.6"], false),
        advisory("mfsa2026-2", &["Firefox 153.0.1"], true),
        advisory(
            "mfsa2026-3",
            &["Firefox 154", "Firefox ESR 153.1", "Firefox ESR 140.7"],
            false,
        ),
    ]
}

fn day(year: i64, month: i64, day: i64) -> Date {
    Date::new(year, month, day).unwrap()
}

fn window(start: Date, end: Date) -> Window {
    Window::new(start, end).unwrap()
}

fn whole() -> Window {
    window(day(2026, 6, 1), day(2026, 7, 31))
}

fn versions(releases: &[betake_security_watch::releases::UpstreamRelease]) -> Vec<String> {
    releases
        .iter()
        .map(|release| release.version.to_string())
        .collect()
}

#[test]
fn esr_follows_only_the_newest_branch_from_its_first_release() {
    let esr = line_releases(&product_details(), ReleaseLine::Esr).unwrap();

    let tracked = tracked_releases(&esr, ReleaseLine::Esr).unwrap();

    assert_eq!(vec!["140.5", "140.6", "153.0", "153.1"], versions(&tracked));
}

#[test]
fn rapid_keeps_majors_and_dots_and_drops_betas() {
    let rapid = line_releases(&product_details(), ReleaseLine::Rapid).unwrap();

    let tracked = tracked_releases(&rapid, ReleaseLine::Rapid).unwrap();

    assert_eq!(
        vec!["151.0", "151.0.1", "152.0", "153.0", "153.0.1", "154.0"],
        versions(&tracked)
    );
}

#[test]
fn counts_builds_rebases_and_security_releases_per_line() {
    let counts = line_counts(&product_details(), &advisories(), whole()).unwrap();

    let (rapid, esr) = (&counts[0], &counts[1]);
    assert_eq!(
        (ReleaseLine::Rapid, ReleaseLine::Esr),
        (rapid.line, esr.line)
    );
    assert_eq!(
        (6, 4, 3),
        (rapid.releases, rapid.majors, rapid.security_releases)
    );
    assert_eq!((4, 2, 2), (esr.releases, esr.majors, esr.security_releases));
}

#[test]
fn a_security_release_the_other_line_lacks_that_day_counts_alone() {
    let counts = line_counts(&product_details(), &advisories(), whole()).unwrap();

    assert_eq!(1, counts[0].alone_security_releases);
    assert_eq!(0, counts[1].alone_security_releases);
}

#[test]
fn an_exploited_flaw_counts_only_on_the_line_it_was_fixed_on() {
    let counts = line_counts(&product_details(), &advisories(), whole()).unwrap();

    assert_eq!(1, counts[0].exploited_advisories);
    assert_eq!(0, counts[1].exploited_advisories);
}

#[test]
fn an_esr_branch_that_began_before_the_window_is_no_rebase() {
    let july = window(day(2026, 7, 1), day(2026, 7, 31));

    let counts = line_counts(&product_details(), &advisories(), july).unwrap();

    assert_eq!(0, counts[1].majors);
    assert_eq!(1, counts[1].releases);
}

#[test]
fn build_hours_scale_with_the_measured_build() {
    let counts = line_counts(&product_details(), &advisories(), whole()).unwrap();

    assert_eq!(9.0, counts[0].build_hours(90.0));
}

#[test]
fn a_window_that_ends_before_it_starts_is_refused() {
    assert!(matches!(
        Window::new(day(2026, 7, 2), day(2026, 7, 1)),
        Err(ReportError::Window)
    ));
}

#[test]
fn esr_gap_counts_rapid_majors_ahead_of_the_tracked_branch() {
    let gap = esr_major_gap(
        &product_details(),
        window(day(2026, 6, 16), day(2026, 7, 14)),
    )
    .unwrap();

    assert_eq!((0, 12), (gap.smallest, gap.largest));
}

#[test]
fn rapid_catch_up_counts_days_behind_each_new_major() {
    let window = window(day(2026, 6, 16), day(2026, 7, 31));

    for (catch_up, behind) in [(0, 0), (1, 3), (7, 21)] {
        assert_eq!(
            behind,
            days_behind_newest_major(&product_details(), window, catch_up).unwrap(),
            "catch-up {catch_up}"
        );
    }
}

#[test]
fn each_major_reads_the_share_of_the_week_it_shipped_in() {
    let report = json!({"data": {"populations": {"default": [
        {"x": "2026-06-15", "y": 44.5},
        {"x": "2026-06-08", "y": 5.0},
        {"x": "2026-06-29", "y": 46.0},
    ]}}});
    let rapid = line_releases(&product_details(), ReleaseLine::Rapid).unwrap();

    let shares = release_week_shares(&adoption_series(&report).unwrap(), &rapid, whole());

    assert_eq!(
        vec![
            ("152.0".to_owned(), day(2026, 6, 15), 44.5),
            ("153.0".to_owned(), day(2026, 6, 29), 46.0),
        ],
        shares
            .into_iter()
            .map(|share| (share.version, share.week, share.percent))
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_report_without_points_is_refused() {
    assert!(matches!(
        adoption_series(&json!({"data": {}})),
        Err(ReportError::NoPopulation)
    ));
}

const WIKIMEDIA: &str = "date\tos_family\tos_major\tbrowser_family\tbrowser_major\tview_count
2026-10-25\tMac OS X\t10\tFirefox\t159\t30
2026-10-25\tMac OS X\t-\tFirefox\t153\t10
2026-10-25\tMac OS X\t15\tFirefox\t153\t10
2026-10-25\tMac OS X\t10\tChrome\t153\t500
2026-10-25\tWindows\t10\tFirefox\t153\t500
2026-10-18\tMac OS X\t10\tFirefox\t158\t20
2026-08-30\tMac OS X\t10\tFirefox\t155\t20
";

#[test]
fn shares_are_per_week_within_one_os_and_browser() {
    let window = window(day(2026, 9, 1), day(2026, 10, 31));

    let weeks = pageview_shares(&rows(WIKIMEDIA, '\t'), "Mac OS X", "Firefox", window).unwrap();

    assert_eq!(
        vec![(day(2026, 10, 18), 20), (day(2026, 10, 25), 50)],
        weeks
            .iter()
            .map(|week| (week.period, week.views))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        vec![("159".to_owned(), 60.0), ("153".to_owned(), 40.0)],
        weeks[1].percent
    );
    assert_eq!(40.0, weeks[1].total(&["153", "140"]));
}

#[test]
fn statcounter_versions_merge_by_major_within_the_family() {
    let table = "Browser Version,Market Share Perc. (Oct 2026)\nFirefox 159.0,3\nFirefox 153.0,0.5\nFirefox 153.6,0.5\nChrome 153.0,40\nFirefox Other,9\n";

    let shares = family_shares(&rows(table, ','), "Firefox").unwrap();

    assert_eq!(
        vec![("159".to_owned(), 75.0), ("153".to_owned(), 25.0)],
        shares
    );
}

#[test]
fn a_table_without_the_family_is_refused() {
    assert!(matches!(
        family_shares(
            &[vec!["Chrome 153.0".to_owned(), "1".to_owned()]],
            "Firefox"
        ),
        Err(ReportError::NoFamily(_))
    ));
}

const EXPLOITED_ADVISORY: &str = "announced: October 20, 2026
fixed_in:
- Firefox 158.0.1
title: Security Vulnerability fixed in Firefox 158.0.1
advisories:
  CVE-2026-0001:
    title: Use-after-free in the example component
    description: |
      We are aware of this flaw being exploited in the wild.
";

#[test]
fn cadence_reads_recorded_releases_and_advisory_files() {
    let fixtures = repository::for_tests().join("fixtures");
    let scratch = Scratch::new("betake-engine-test-").unwrap();
    std::fs::write(scratch.path().join("mfsa2026-200.yml"), EXPLOITED_ADVISORY).unwrap();
    let product_details = fixtures
        .join("mozilla-product-details")
        .join("firefox.json");
    let recorded = fixtures.join("mozilla-security-advisories");

    let result = run(&[
        "firefox",
        "release-lines",
        "cadence",
        "--product-details",
        &product_details.display().to_string(),
        "--advisories",
        &recorded.display().to_string(),
        "--advisories",
        &scratch.path().display().to_string(),
        "--build-minutes",
        "90",
        "--since",
        "2026-07-21",
        "--until",
        "2026-10-31",
    ]);

    assert_eq!(0, result.code, "{}", result.stderr);
    assert_eq!(
        vec![
            "line\treleases\tmajors\tsecurity\tsecurity-alone\texploited\tbuild-hours",
            "rapid\t5\t4\t2\t1\t1\t7.5",
            "esr\t3\t1\t1\t0\t0\t4.5",
        ],
        result.stdout.lines().collect::<Vec<_>>()
    );
}

#[test]
fn lag_and_statcounter_print_their_tables() {
    let scratch = Scratch::new("betake-engine-test-").unwrap();
    let details = scratch.path().join("firefox.json");
    let table = scratch.path().join("table.csv");
    let releases: serde_json::Map<String, serde_json::Value> = RELEASES
        .iter()
        .map(|(key, version, published, category)| {
            (
                (*key).to_owned(),
                json!({"version": version, "date": published, "category": category}),
            )
        })
        .collect();
    std::fs::write(&details, json!({ "releases": releases }).to_string()).unwrap();
    std::fs::write(&table, "\"Firefox 159.0\",\"3\"\n\"Firefox 153.0\",\"1\"\n").unwrap();

    let lag = run(&[
        "firefox",
        "release-lines",
        "lag",
        "--product-details",
        &details.display().to_string(),
        "--catch-up-days",
        "1",
        "--catch-up-days",
        "7",
        "--since",
        "2026-06-16",
        "--until",
        "2026-07-31",
    ]);
    let statcounter = run(&[
        "firefox",
        "release-lines",
        "statcounter",
        "--table",
        &table.display().to_string(),
        "--browser",
        "Firefox",
        "--major",
        "153",
        "--major",
        "140",
    ]);

    assert_eq!(0, lag.code, "{}", lag.stderr);
    assert_eq!(
        vec![
            "rapid-days-one-major-behind\tcatch-up 1\t3",
            "rapid-days-one-major-behind\tcatch-up 7\t21",
        ],
        lag.stdout.lines().skip(1).collect::<Vec<_>>()
    );
    assert!(lag.stdout.starts_with("esr-majors-behind\tmean "));
    assert!(lag.stdout.lines().next().unwrap().ends_with("\tdays 46"));
    assert_eq!(
        "153\t25.0\n140\t0.0\nlisted\t25.0\n", statcounter.stdout,
        "{}",
        statcounter.stderr
    );
}

struct Trees(BTreeMap<String, PathBuf>);

impl Source for Trees {
    fn fetch(&mut self, reference: &str, path: &str) -> Result<Option<Vec<u8>>, PatchSetError> {
        let file = self.0[reference].join(path);
        Ok(file.is_file().then(|| std::fs::read(file).unwrap()))
    }
}

struct PortCase {
    source: Synthetic,
    trees: Trees,
}

impl PortCase {
    fn new() -> Self {
        let mut source = Synthetic::new();
        source.add_patch(1, "a.cpp", 20, Some("MOZ_HEADLESS_ONE"));
        let trees = Trees(BTreeMap::from([(
            "from".to_owned(),
            source.repository.clone(),
        )]));
        Self { source, trees }
    }

    fn tree(&mut self, reference: &str, rewrite: &[(&str, &str)]) {
        let tree = self.source.root().join(reference);
        crate::files::copy_tree(&self.source.repository.join("widget"), &tree.join("widget"))
            .unwrap();
        let target = tree.join("widget").join("a.cpp");
        let mut text = std::fs::read_to_string(&target).unwrap();
        for (old, new) in rewrite {
            text = text.replace(old, new);
        }
        std::fs::write(&target, text).unwrap();
        self.trees.0.insert(reference.to_owned(), tree);
    }

    fn outcomes(
        &mut self,
        to_ref: &str,
    ) -> Result<Vec<super::release_lines::PortOutcome>, ReportError> {
        let patch_set = PatchSet::load(&self.source.engine).unwrap();
        port_outcomes(&patch_set, "from", to_ref, &mut self.trees)
    }
}

#[test]
fn a_patch_whose_context_only_moved_ports_cleanly() {
    let mut case = PortCase::new();
    case.tree("moved", &[("line 2\n", "line 2\nnew a\nnew b\n")]);

    let outcomes = case.outcomes("moved").unwrap();

    assert_eq!(1, outcomes.len());
    assert!(outcomes[0].clean());
}

#[test]
fn a_patch_whose_context_changed_reports_its_conflicting_file() {
    let mut case = PortCase::new();
    case.tree(
        "rewritten",
        &[("line 20\nline 21\n", "line twenty\nline 21\n")],
    );

    let outcomes = case.outcomes("rewritten").unwrap();

    assert_eq!(1, outcomes.len());
    assert_eq!(
        (1, vec!["widget/a.cpp".to_owned()]),
        (outcomes[0].conflicts, outcomes[0].files.clone())
    );
}

#[test]
fn churn_lists_the_patched_files_each_step_changed() {
    let mut case = PortCase::new();
    case.tree("same", &[]);
    case.tree("edited", &[("line 30\n", "line thirty\n")]);
    let patch_set = PatchSet::load(&case.source.engine).unwrap();
    let references = ["from", "same", "edited"].map(str::to_owned);

    let steps = changed_paths(&patch_set, &references, &mut case.trees).unwrap();

    assert_eq!(
        vec![
            ("from".to_owned(), "same".to_owned(), vec![]),
            (
                "same".to_owned(),
                "edited".to_owned(),
                vec!["widget/a.cpp".to_owned()]
            ),
        ],
        steps
    );
}

#[test]
fn a_file_missing_at_the_target_is_refused() {
    let mut case = PortCase::new();
    let empty = case.source.root().join("empty");
    case.trees.0.insert("empty".to_owned(), empty);

    assert!(matches!(
        case.outcomes("empty"),
        Err(ReportError::PatchSet(PatchSetError::Missing { .. }))
    ));
}
