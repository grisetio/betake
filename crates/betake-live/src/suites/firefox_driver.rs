use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{ErrorKind, Read};
use std::ops::RangeInclusive;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use betake_adapter_protocol::{Event, EventName, ops};
use rustix::process::Signal;
use serde_json::json;

use super::slice4_helpers::{create_tab_in, get_url, locked, pump_for};
use crate::clock;
use crate::firefox_case::{DEFAULT_PROBE, FixtureServer, adapter_for, changed_config};
use crate::process_table::{ProcessRecord, kill, process_snapshot, split_fields};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    PlatformScope,
};
use crate::run::run_captured;

const PRIVATE_JAR: &str = "fresh-tab";
const KEPT_SIZE_PROBE: &str = r#"async () => {
  const loaded = [innerWidth, innerHeight];
  let resized = 0;
  addEventListener("resize", () => { resized += 1; });
  await new Promise((resolve) => setTimeout(resolve, 2000));
  return { loaded, settled: [innerWidth, innerHeight], resized };
}"#;
const REOPENED_SIZE_PROBE: &str = r#"async () => {
  const loaded = [innerWidth, innerHeight];
  let resized = 0;
  addEventListener("resize", () => { resized += 1; });
  await new Promise((resolve) => setTimeout(resolve, 6000));
  return { loaded, settled: [innerWidth, innerHeight], resized };
}"#;
const SOCKET_SAMPLES: usize = 3;
const ACCEPTED_EXPERIMENT_WATCH: Duration = Duration::from_secs(2);
const SOCKET_SAMPLE: Duration = Duration::from_millis(2500);
const CONTENT_CRASH_WATCH: Duration = Duration::from_secs(20);
const RESTART_TIMEOUT: Duration = Duration::from_secs(90);
const RESTART_POLL: Duration = Duration::from_millis(500);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const CHANNEL_NAME: &str = "channel";
const CHANNEL_POLL: Duration = Duration::from_millis(1);
const CHANNEL_WATCH: Duration = Duration::from_secs(120);
const CHANNEL_JOIN: Duration = Duration::from_secs(5);
const EXPERIMENTS_PREF: &str = "extensions.experiments.enabled";
const EXTENSION_ID: &str = "driver@betake.invalid";
const CHANNEL_REFUSED: &str = "channel_refused";
const EXPERIMENTS_DISABLED: &str = "experiments_disabled";
const PORT_RANGE_SYSCTL: &[&str] = &[
    "sysctl",
    "-n",
    "net.inet.ip.portrange.first",
    "net.inet.ip.portrange.last",
];
const PORT_RANGE_NEEDS: &str = "sysctl -n net.inet.ip.portrange.first net.inet.ip.portrange.last";
const LSOF_TIMEOUT: Duration = Duration::from_secs(30);
const SYSCTL_TIMEOUT: Duration = Duration::from_secs(10);

pub const CHANNEL_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_driver",
    "FirefoxChannelLiveTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_nothing_listens_and_the_only_outside_socket_is_the_channel",
            nothing_listens_and_the_only_outside_socket_is_the_channel,
        )
        .platform_specific(PlatformScope {
            platforms: &[Platform::Darwin],
            needs: PORT_RANGE_NEEDS,
        }),
        LiveCaseSpec::new(
            "test_a_second_connection_is_refused_during_and_after_the_handshake",
            a_second_connection_is_refused_during_and_after_the_handshake,
        ),
        LiveCaseSpec::new(
            "test_an_intruder_that_connects_first_fails_the_launch",
            an_intruder_that_connects_first_fails_the_launch,
        ),
    ],
)
.weight(116.0);

pub const EXPERIMENT_REFUSAL_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_driver",
    "FirefoxExperimentRefusalLiveTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "asserts refused launch finishes within HANDSHAKE_TIMEOUT_SECONDS",
    },
    &[LiveCaseSpec::new(
        "test_refused_experiments_fail_within_the_deadline_without_dump",
        refused_experiments_fail_within_the_deadline_without_dump,
    )],
);

pub const FRESH_TAB_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_driver",
    "FirefoxFreshTabTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_fresh_tab_loads_only_what_the_driver_asks_for",
            a_fresh_tab_loads_only_what_the_driver_asks_for,
        ),
        LiveCaseSpec::new(
            "test_a_page_in_a_fresh_tab_keeps_the_size_it_loaded_with",
            a_page_in_a_fresh_tab_keeps_the_size_it_loaded_with,
        ),
        LiveCaseSpec::new(
            "test_a_page_in_a_reopened_profile_keeps_the_size_it_loaded_with",
            a_page_in_a_reopened_profile_keeps_the_size_it_loaded_with,
        ),
    ],
);

pub const SUPERVISION_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_driver",
    "FirefoxSupervisionLiveTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_only_a_failed_liveness_probe_restarts_the_browser",
        only_a_failed_liveness_probe_restarts_the_browser,
    )],
);

fn experiment_path(profile_dir: &Path) -> PathBuf {
    profile_dir
        .join("extensions")
        .join(format!("{EXTENSION_ID}.xpi"))
}

fn live_records() -> CaseOutcome<Vec<ProcessRecord>> {
    Ok(process_snapshot()?
        .into_iter()
        .filter(|record| !record.defunct)
        .collect())
}

fn descendants(root: i32) -> CaseOutcome<Vec<i32>> {
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
    for record in live_records()? {
        children
            .entry(record.parent_pid)
            .or_default()
            .push(record.pid);
    }
    let mut found = Vec::new();
    let mut pending = vec![root];
    while let Some(pid) = pending.pop() {
        found.push(pid);
        pending.extend(children.get(&pid).into_iter().flatten().copied());
    }
    Ok(found)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenFile {
    pid: i32,
    kind: String,
    device: String,
    protocol: String,
    name: String,
}

fn lsof_line(line: &str) -> CaseOutcome<OpenFile> {
    let short = || CaseError::error("IndexError", format!("lsof listed {line:?}"));
    let kind = line.split_whitespace().nth(4).ok_or_else(short)?;
    let (fields, protocol, name) = if kind == "IPv4" || kind == "IPv6" {
        let fields = split_fields(line, 8);
        let protocol = fields.get(7).copied().ok_or_else(short)?;
        let name = fields.get(8).copied().ok_or_else(short)?;
        (fields.clone(), protocol, name)
    } else {
        let fields = split_fields(line, 7);
        let name = fields.get(7).copied().unwrap_or_default();
        (fields.clone(), "", name)
    };
    let pid = fields
        .get(1)
        .and_then(|pid| pid.parse().ok())
        .ok_or_else(short)?;
    let device = fields.get(5).copied().ok_or_else(short)?;
    Ok(OpenFile {
        pid,
        kind: kind.to_owned(),
        device: device.to_owned(),
        protocol: protocol.to_owned(),
        name: name.to_owned(),
    })
}

fn open_files(pids: &[i32], selector: &str) -> CaseOutcome<Vec<OpenFile>> {
    let listed: Vec<String> = pids.iter().map(ToString::to_string).collect();
    let mut command = Command::new("lsof");
    command.args(["-nP", "-a", "-p", &listed.join(","), selector]);
    let completed = run_captured(command, LSOF_TIMEOUT)?;
    completed.stdout.lines().skip(1).map(lsof_line).collect()
}

fn ephemeral_ports() -> CaseOutcome<RangeInclusive<i64>> {
    let mut command = Command::new(PORT_RANGE_SYSCTL.first().copied().unwrap_or_default());
    command.args(PORT_RANGE_SYSCTL.get(1..).unwrap_or_default());
    let completed = run_captured(command, SYSCTL_TIMEOUT)?;
    if completed.status != Some(0) {
        return Err(CaseError::error(
            "CalledProcessError",
            format!("sysctl exited {:?}: {}", completed.status, completed.stderr),
        ));
    }
    let bounds: Vec<i64> = completed
        .stdout
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()
        .map_err(|error| CaseError::error("ValueError", error))?;
    match bounds.as_slice() {
        [first, last] => Ok(*first..=*last),
        _ => Err(CaseError::error(
            "ValueError",
            format!("sysctl printed {:?}", completed.stdout),
        )),
    }
}

fn listener_kind(
    file: &OpenFile,
    ephemeral: &RangeInclusive<i64>,
) -> CaseOutcome<Option<&'static str>> {
    if file.kind == "unix" {
        return Ok((!file.name.starts_with("->")).then_some("named Unix socket"));
    }
    if file.name.contains("(LISTEN)") {
        return Ok(Some("listening TCP socket"));
    }
    if file.name.contains("->") {
        return Ok(None);
    }
    if file.protocol == "UDP" {
        let (address, port) = file.name.rsplit_once(':').unwrap_or(("", &file.name));
        let port: i64 = port
            .parse()
            .map_err(|error| CaseError::error("ValueError", error))?;
        if address == "*" && ephemeral.contains(&port) {
            return Ok(None);
        }
        return Ok(Some("UDP socket bound to a chosen address or port"));
    }
    Ok(Some("bound TCP socket without a peer"))
}

const PYTHON_ERRORS: &[(ErrorKind, &str)] = &[
    (ErrorKind::NotFound, "FileNotFoundError"),
    (ErrorKind::ConnectionRefused, "ConnectionRefusedError"),
    (ErrorKind::PermissionDenied, "PermissionError"),
    (ErrorKind::ConnectionReset, "ConnectionResetError"),
];

fn intrude(path: &Path) -> &'static str {
    match UnixStream::connect(path) {
        Ok(_) => "connected",
        Err(error) => PYTHON_ERRORS
            .iter()
            .find(|(kind, _)| *kind == error.kind())
            .map_or("OSError", |(_, name)| name),
    }
}

#[derive(Default)]
struct Watched {
    paths: Vec<PathBuf>,
    intruders: Vec<UnixStream>,
}

struct ChannelWatch {
    watched: Arc<Mutex<Watched>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

fn channel_paths(parent: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path().join(CHANNEL_NAME))
        .filter(|path| path.exists())
        .collect();
    found.sort();
    found
}

impl ChannelWatch {
    fn start(parent: &Path, intrude_first: bool) -> Self {
        let watched = Arc::new(Mutex::new(Watched::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let watched = Arc::clone(&watched);
            let stop = Arc::clone(&stop);
            let parent = parent.to_path_buf();
            thread::spawn(move || {
                let deadline = clock::now() + CHANNEL_WATCH;
                while !stop.load(Ordering::SeqCst) && clock::now() < deadline {
                    for path in channel_paths(&parent) {
                        let mut seen = locked(&watched);
                        if seen.paths.contains(&path) {
                            continue;
                        }
                        seen.paths.push(path.clone());
                        if intrude_first && let Ok(intruder) = UnixStream::connect(&path) {
                            seen.intruders.push(intruder);
                        }
                        return;
                    }
                    clock::pause(CHANNEL_POLL);
                }
            })
        };
        Self {
            watched,
            stop,
            thread: Some(thread),
        }
    }

    fn finish(mut self) -> Watched {
        self.halt();
        std::mem::take(&mut *locked(&self.watched))
    }

    fn halt(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let deadline = clock::now() + CHANNEL_JOIN;
            while !thread.is_finished() && clock::now() < deadline {
                clock::pause(CHANNEL_POLL);
            }
            if thread.is_finished() {
                let _ = thread.join();
            }
        }
    }
}

impl Drop for ChannelWatch {
    fn drop(&mut self) {
        self.halt();
    }
}

fn channels_under(ctx: &CaseContext<'_>) -> CaseOutcome<PathBuf> {
    let channels = ctx.root.join("channels");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&channels)
        .map_err(|error| CaseError::error("OSError", error))?;
    Ok(channels)
}

fn nothing_listens_and_the_only_outside_socket_is_the_channel(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let ephemeral = ephemeral_ports()?;
    let mut listeners: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut tree: Vec<i32> = Vec::new();
    let mut unix: Vec<OpenFile> = Vec::new();
    let adapter = {
        let mut server = FixtureServer::new(DEFAULT_PROBE, &[])?;
        let mut driver = ctx.started(None)?;
        let tab = create_tab_in(&mut driver, Some(&server.url()), None)?;
        ctx.assert_eq(server.url(), &tab.url)?;
        let Some(pid) = driver.browser_pid() else {
            return ctx.fail("the browser has no pid");
        };
        for _sample in 0..SOCKET_SAMPLES {
            pump_for(&mut driver, SOCKET_SAMPLE)?;
            tree = descendants(pid)?;
            let network = open_files(&tree, "-i")?;
            unix = open_files(&tree, "-U")?;
            for file in network.iter().chain(&unix) {
                if let Some(kind) = listener_kind(file, &ephemeral)? {
                    listeners.insert(
                        format!("{} {} {} {}", file.pid, file.kind, file.protocol, file.name),
                        kind,
                    );
                }
            }
        }
        let Some(adapter_pid) = driver.adapter_pid().and_then(|pid| i32::try_from(pid).ok()) else {
            return ctx.fail("the adapter has no pid");
        };
        let adapter: BTreeSet<String> = open_files(&[adapter_pid], "-U")?
            .into_iter()
            .map(|file| file.device)
            .collect();
        server.close();
        adapter
    };

    ctx.assert_true(
        tree.len() > 1,
        &format!("{} not greater than 1", tree.len()),
    )?;
    ctx.assert_eq_msg(
        json!({}),
        &listeners,
        &format!(
            "the browser may hold connected sockets and unconnected UDP sockets on a wildcard port the kernel assigned from {}-{}, as HTTP/3 opens; no local process can reach those by a known address, so they are not listeners. A listening TCP socket, a UDP socket on a chosen address or port, or a named Unix socket would be one.",
            ephemeral.start(),
            ephemeral.end()
        ),
    )?;
    ctx.assert_eq(
        1,
        unix.iter()
            .filter(|file| adapter.contains(file.name.strip_prefix("->").unwrap_or(&file.name)))
            .count(),
    )
}

fn a_second_connection_is_refused_during_and_after_the_handshake(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let channels = channels_under(ctx)?;
    let watch = ChannelWatch::start(&channels, false);
    let config = ctx.config_with(json!({"channel_parent": channels.display().to_string()}));
    let started = config
        .and_then(adapter_for)
        .and_then(|adapter| ctx.started(Some(adapter)));
    let watched = watch.finish();
    let mut driver = started?;

    let [path] = watched.paths.as_slice() else {
        return ctx.fail(format!("{} channels were seen", watched.paths.len()));
    };
    ctx.assert_false(path.exists(), "")?;
    ctx.assert_false(path.parent().is_some_and(Path::exists), "")?;
    ctx.assert_eq("FileNotFoundError", intrude(path))?;
    Ok(driver.call(ops::CheckHealth {}, None)?)
}

fn an_intruder_that_connects_first_fails_the_launch(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let channels = channels_under(ctx)?;
    let config = ctx.config_with(json!({"channel_parent": channels.display().to_string()}))?;
    let driver = adapter_for(config.clone())?;
    let watch = ChannelWatch::start(&channels, true);
    let cause = ctx.refused_cause(driver);
    let watched = watch.finish();
    let cause = cause?;

    let [intruder] = watched.intruders.as_slice() else {
        return ctx.fail(format!("{} intruders connected", watched.intruders.len()));
    };
    let mut intruder = intruder;
    let mut byte = [0_u8; 1];
    let read = intruder
        .read(&mut byte)
        .map_err(|error| CaseError::error("OSError", error))?;
    ctx.assert_eq(Vec::<u8>::new(), byte.get(..read).unwrap_or_default())?;
    ctx.assert_eq(CHANNEL_REFUSED, cause.as_str())?;
    ctx.started(Some(adapter_for(config)?))?;
    Ok(())
}

fn refused_experiments_fail_within_the_deadline_without_dump(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let config = ctx.config()?;
    let profile_dir = PathBuf::from(config["profile_dir"].as_str().unwrap_or_default());
    let refused = changed_config(
        config.clone(),
        json!({"firefox_prefs": {EXPERIMENTS_PREF: false}}),
    )?;

    let began = clock::now();
    let cause = ctx.refused_cause(adapter_for(refused)?)?;
    let elapsed = clock::now().saturating_duration_since(began);

    ctx.assert_eq(EXPERIMENTS_DISABLED, cause.as_str())?;
    ctx.assert_true(
        elapsed < HANDSHAKE_TIMEOUT,
        &format!(
            "{} not less than {}",
            elapsed.as_secs_f64(),
            HANDSHAKE_TIMEOUT.as_secs_f64()
        ),
    )?;
    let written = std::fs::read_to_string(profile_dir.join("user.js"))
        .map_err(|error| CaseError::error("OSError", error))?;
    ctx.assert_not_contains("browser.dom.window.dump.enabled", &written)?;
    let mut driver = ctx.started(Some(adapter_for(config)?))?;
    pump_for(&mut driver, ACCEPTED_EXPERIMENT_WATCH)?;
    ctx.assert_true(experiment_path(&profile_dir).exists(), "")?;
    Ok(driver.call(ops::CheckHealth {}, None)?)
}

fn jar_name(jar: Option<&str>) -> String {
    jar.map_or_else(|| "None".to_owned(), |jar| format!("'{jar}'"))
}

fn a_fresh_tab_loads_only_what_the_driver_asks_for(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut server = FixtureServer::new(DEFAULT_PROBE, &[])?;
    let navigated: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
    let mut browsing = ctx.adapter(None)?;
    let recorded = Rc::clone(&navigated);
    browsing.set_handler(EventName::TabNavigated, move |event| {
        if let Event::TabNavigated { tab_id, url } = event {
            recorded
                .borrow_mut()
                .push((tab_id.as_str().to_owned(), url.clone()));
        }
    });
    let mut browsing = ctx.started(Some(browsing))?;
    let url = server.url();

    for jar in [None, Some(PRIVATE_JAR)] {
        ctx.subtest(&jar_name(jar), |ctx| {
            navigated.borrow_mut().clear();
            create_tab_in(&mut browsing, None, jar)?;
            let page = create_tab_in(&mut browsing, Some(&url), jar)?.tab_id;
            create_tab_in(&mut browsing, None, jar)?;

            ctx.assert_eq(
                vec![(page.as_str().to_owned(), url.clone())],
                navigated.borrow().clone(),
            )?;
            ctx.assert_eq(&url, get_url(&mut browsing, &page)?)
        });
    }
    server.close();
    Ok(())
}

fn a_page_in_a_fresh_tab_keeps_the_size_it_loaded_with(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut server = FixtureServer::new(KEPT_SIZE_PROBE, &[])?;
    let mut browsing = ctx.started(None)?;

    for jar in [None, Some(PRIVATE_JAR)] {
        ctx.subtest(&jar_name(jar), |ctx| {
            server.clear_reported();
            create_tab_in(&mut browsing, Some(&server.probe_url()), jar)?;
            let report = server.report()?;

            ctx.assert_true(report.is_object(), &report.to_string())?;
            ctx.assert_eq_msg(&report["loaded"], &report["settled"], &report.to_string())?;
            ctx.assert_eq_msg(0, &report["resized"], &report.to_string())
        });
    }
    server.close();
    Ok(())
}

fn a_page_in_a_reopened_profile_keeps_the_size_it_loaded_with(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut server = FixtureServer::new(REOPENED_SIZE_PROBE, &[])?;
    let config = ctx.config()?;
    let mut first = adapter_for(config.clone())?;
    first.start()?;
    let opened = create_tab_in(&mut first, Some(&server.url()), None);
    first.stop()?;
    opened?;

    let mut reopened = ctx.started(Some(adapter_for(config)?))?;
    create_tab_in(&mut reopened, Some(&server.probe_url()), None)?;
    let report = server.report()?;
    server.close();

    ctx.assert_eq_msg(&report["loaded"], &report["settled"], &report.to_string())?;
    ctx.assert_eq_msg(0, &report["resized"], &report.to_string())?;
    Ok(reopened.stop()?)
}

fn browser_tree(profile_dir: &Path) -> CaseOutcome<BTreeMap<i32, String>> {
    let records = live_records()?;
    let argument = format!(" -profile {}", profile_dir.display());
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
    for record in &records {
        children
            .entry(record.parent_pid)
            .or_default()
            .push(record.pid);
    }
    let by_pid: HashMap<i32, &ProcessRecord> =
        records.iter().map(|record| (record.pid, record)).collect();
    let mut pending: Vec<i32> = records
        .iter()
        .filter(|record| record.command.contains(&argument))
        .map(|record| record.pid)
        .collect();
    let mut tree = BTreeMap::new();
    while let Some(pid) = pending.pop() {
        if tree.contains_key(&pid) {
            continue;
        }
        if let Some(record) = by_pid.get(&pid) {
            tree.insert(pid, record.command.clone());
        }
        pending.extend(children.get(&pid).into_iter().flatten().copied());
    }
    Ok(tree)
}

fn main_pid(profile_dir: &Path) -> CaseOutcome<i32> {
    let tree = browser_tree(profile_dir)?;
    let parents: HashMap<i32, i32> = process_snapshot()?
        .into_iter()
        .map(|record| (record.pid, record.parent_pid))
        .collect();
    let mains: Vec<i32> = tree
        .keys()
        .copied()
        .filter(|pid| {
            !parents
                .get(pid)
                .is_some_and(|parent| tree.contains_key(parent))
        })
        .collect();
    match mains.as_slice() {
        [main] => Ok(*main),
        _ => Err(CaseError::error(
            "ValueError",
            format!("expected one main browser, found {mains:?}"),
        )),
    }
}

fn content_pids(profile_dir: &Path) -> CaseOutcome<Vec<i32>> {
    Ok(browser_tree(profile_dir)?
        .into_iter()
        .filter(|(_, command)| command.contains("-isForBrowser"))
        .map(|(pid, _)| pid)
        .collect())
}

fn alive(pids: &[i32]) -> CaseOutcome<BTreeSet<i32>> {
    let live: BTreeSet<i32> = live_records()?
        .into_iter()
        .map(|record| record.pid)
        .collect();
    Ok(pids
        .iter()
        .copied()
        .filter(|pid| live.contains(pid))
        .collect())
}

fn only_a_failed_liveness_probe_restarts_the_browser(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let profile_dir = ctx.profile_dir.clone();
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let next_url = ctx.pages.next_url();
        ctx.session_result(&session, &["open", &ctx.pages.index_url()])?;
        let generation = ctx.browser_generation()?;
        let content = content_pids(&profile_dir)?;
        ctx.assert_true(!content.is_empty(), "")?;

        for pid in &content {
            kill(*pid, Signal::KILL);
        }
        clock::pause(CONTENT_CRASH_WATCH);

        ctx.assert_eq(generation, ctx.browser_generation()?)?;
        ctx.assert_eq("running", ctx.browser_state()?)?;
        ctx.session_result(&session, &["open", &next_url])?;
        ctx.assert_eq(
            json!({"url": next_url}),
            ctx.session_result(&session, &["get", "url"])?,
        )?;

        let crashed: Vec<i32> = browser_tree(&profile_dir)?.into_keys().collect();
        kill(main_pid(&profile_dir)?, Signal::KILL);
        let deadline = clock::now() + RESTART_TIMEOUT;
        while ctx.browser_generation()? == generation || ctx.browser_state()? != "running" {
            ctx.assert_true(clock::now() < deadline, "browser did not restart")?;
            clock::pause(RESTART_POLL);
        }

        ctx.assert_eq(Vec::<i32>::new(), alive(&crashed)?)?;
        ctx.assert_eq(
            json!({"url": next_url}),
            ctx.session_result(&session, &["get", "url"])?,
        )?;
        ctx.stop_broker()
    })?;
    ctx.assert_eq(json!({}), browser_tree(&profile_dir)?)
}

#[cfg(test)]
mod tests {
    use super::{OpenFile, listener_kind, lsof_line};
    use crate::registry::CaseOutcome;

    #[test]
    fn lsof_lines_split_network_and_unix_files_like_python() -> CaseOutcome {
        let tcp = lsof_line(
            "firefox 812 me 41u IPv4 0xabc 0t0 TCP 127.0.0.1:5000->127.0.0.1:6000 (ESTABLISHED)",
        )?;
        assert_eq!(
            OpenFile {
                pid: 812,
                kind: "IPv4".into(),
                device: "0xabc".into(),
                protocol: "TCP".into(),
                name: "127.0.0.1:5000->127.0.0.1:6000 (ESTABLISHED)".into(),
            },
            tcp
        );
        let unix = lsof_line("firefox 812 me 5u unix 0xdef 0t0 ->0x123")?;
        assert_eq!("->0x123", unix.name);
        assert_eq!(None, listener_kind(&unix, &(49152..=65535))?);
        let udp = lsof_line("firefox 812 me 7u IPv4 0x1 0t0 UDP *:50000")?;
        assert_eq!(None, listener_kind(&udp, &(49152..=65535))?);
        let bound = lsof_line("firefox 812 me 7u IPv4 0x1 0t0 UDP 127.0.0.1:53")?;
        assert_eq!(
            Some("UDP socket bound to a chosen address or port"),
            listener_kind(&bound, &(49152..=65535))?
        );
        Ok(())
    }
}
