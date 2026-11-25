use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use super::support::{FakeClock, FakeTable, repository_root};
use crate::authority::ProfileLease;
use crate::probe::start_time_stable_environment;
use crate::processes::{BrowserProcesses, CloseOutcome, ShutdownPolicy};
use crate::table::{PROCESS_COLUMNS, ProcessRecord, STATE_COLUMNS, Signal, parse_process_table};

fn vectors() -> Value {
    let path = repository_root().join("fixtures/profile-guard/processes.json");
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn cases<'a>(vectors: &'a Value, section: &str) -> &'a [Value] {
    let cases = vectors[section].as_array().unwrap();
    assert!(!cases.is_empty(), "{section}");
    cases
}

fn seconds(value: &Value) -> Duration {
    Duration::from_secs_f64(value.as_f64().unwrap())
}

fn policy(described: &Value) -> ShutdownPolicy {
    ShutdownPolicy::new(
        seconds(&described["graceful_timeout"]),
        seconds(&described["terminate_timeout"]),
        seconds(&described["kill_timeout"]),
        seconds(&described["poll_interval"]),
    )
    .unwrap()
}

fn record(described: &Value) -> ProcessRecord {
    ProcessRecord {
        pid: described["pid"].as_i64().unwrap(),
        parent_pid: described["parent_pid"].as_i64().unwrap(),
        started: described["started"].as_str().unwrap().to_owned(),
        command: described["command"].as_str().unwrap().to_owned(),
        defunct: described["defunct"].as_bool().unwrap(),
    }
}

fn records(described: &Value) -> Vec<ProcessRecord> {
    described.as_array().unwrap().iter().map(record).collect()
}

fn pids(described: &Value) -> Vec<i64> {
    described
        .as_array()
        .unwrap()
        .iter()
        .map(|pid| pid.as_i64().unwrap())
        .collect()
}

fn sorted_pids(records: &[ProcessRecord]) -> Vec<i64> {
    let mut pids: Vec<i64> = records.iter().map(|record| record.pid).collect();
    pids.sort_unstable();
    pids
}

fn signal(name: &Value) -> Signal {
    match name.as_str().unwrap() {
        "terminate" => Signal::Terminate,
        "kill" => Signal::Kill,
        other => panic!("unknown signal {other}"),
    }
}

fn signal_name(signal: Signal) -> &'static str {
    match signal {
        Signal::Terminate => "terminate",
        Signal::Kill => "kill",
    }
}

fn signals(described: &Value) -> Vec<(i64, Signal)> {
    described
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| (pair[0].as_i64().unwrap(), signal(&pair[1])))
        .collect()
}

fn by_number<T>(described: &Value, value: impl Fn(&Value) -> T) -> Vec<(i64, T)> {
    described
        .as_object()
        .unwrap()
        .iter()
        .map(|(number, item)| (number.parse().unwrap(), value(item)))
        .collect()
}

fn count(value: &Value) -> u64 {
    value.as_u64().unwrap()
}

fn scripted(scenario: &Value) -> FakeTable {
    let table = FakeTable::default();
    table.put(records(&scenario["records"]));
    table
        .immune
        .borrow_mut()
        .extend(signals(&scenario["immune"]));
    table
        .exits_after_snapshots
        .borrow_mut()
        .extend(by_number(&scenario["exits_after_snapshots"], count));
    table.failing.set(scenario["failing"].as_bool().unwrap());
    table.put_after_snapshot.borrow_mut().extend(
        by_number(&scenario["put_after_snapshot"], records)
            .into_iter()
            .map(|(snapshot, late)| (u64::try_from(snapshot).unwrap(), late)),
    );
    table
}

fn request_shutdown(table: &FakeTable, clock: &FakeClock, shutdown: &Value, graceful: Duration) {
    if let Some(exits) = shutdown.get("exits") {
        table.remove(pids(exits));
    }
    if let Some(later) = shutdown.get("exits_after_more_snapshots") {
        let taken = table.snapshots.get();
        table.exits_after_snapshots.borrow_mut().extend(
            by_number(later, count)
                .into_iter()
                .map(|(pid, more)| (pid, taken + more)),
        );
    }
    if shutdown.get("hangs").is_some_and(|hangs| hangs == true) {
        clock.advance(graceful);
    }
}

fn observed(table: &FakeTable, tracked: &BrowserProcesses) -> Value {
    let mut sent: Vec<(i64, &str)> = table
        .sent
        .borrow_mut()
        .drain(..)
        .map(|(pid, signal)| (pid, signal_name(signal)))
        .collect();
    sent.sort_unstable();
    let remaining: Vec<i64> = table.records.borrow().keys().copied().collect();
    serde_json::json!({
        "sent": sent,
        "tracking": tracked.tracking(),
        "remaining": remaining,
    })
}

fn expected(step: &Value) -> Value {
    serde_json::json!({
        "sent": step["sent"],
        "tracking": step["tracking"],
        "remaining": step["remaining"],
    })
}

#[test]
fn ps_is_asked_for_the_columns_python_asks_for() {
    let vectors = vectors();
    assert_eq!(vectors["columns"]["processes"], PROCESS_COLUMNS);
    assert_eq!(vectors["columns"]["states"], STATE_COLUMNS);
}

#[test]
fn the_default_policy_is_pythons() {
    let vectors = vectors();
    assert_eq!(
        policy(&vectors["default_policy"]),
        ShutdownPolicy::default()
    );
}

#[test]
fn the_environment_ps_runs_under_is_the_one_python_builds() {
    let vectors = vectors();
    for case in cases(&vectors, "stable_environments") {
        let mapping = |described: &Value| -> BTreeMap<OsString, OsString> {
            described
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, value)| (name.into(), value.as_str().unwrap().into()))
                .collect()
        };
        let stable: BTreeMap<OsString, OsString> =
            start_time_stable_environment(mapping(&case["environment"]))
                .into_iter()
                .collect();
        assert_eq!(mapping(&case["stable"]), stable, "{}", case["name"]);
    }
}

#[test]
fn a_listing_is_parsed_into_the_records_python_reads() {
    let vectors = vectors();
    for case in cases(&vectors, "parsed_listings") {
        assert_eq!(
            records(&case["records"]),
            parse_process_table(
                case["listing"].as_str().unwrap(),
                case["states"].as_str().unwrap()
            ),
            "{}",
            case["name"]
        );
    }
}

#[test]
fn a_table_is_split_into_members_and_strangers_as_python_splits_it() {
    let vectors = vectors();
    let owner = u32::try_from(vectors["owner"].as_u64().unwrap()).unwrap();
    for case in cases(&vectors, "surveys") {
        let mut tracked = BrowserProcesses::new(
            Path::new(case["profile"].as_str().unwrap()),
            owner,
            ShutdownPolicy::default(),
        );
        let survey = tracked.classify(&records(&case["records"]));
        assert_eq!(
            (pids(&case["members"]), pids(&case["strangers"])),
            (sorted_pids(&survey.members), sorted_pids(&survey.strangers)),
            "{}",
            case["name"]
        );
    }
}

#[test]
fn a_close_and_a_reaping_end_as_pythons_do() {
    let vectors = vectors();
    let owner = u32::try_from(vectors["owner"].as_u64().unwrap()).unwrap();
    let executable = Path::new(vectors["executable"].as_str().unwrap());
    let policy = policy(&vectors["policy"]);
    for scenario in cases(&vectors, "scenarios") {
        let name = &scenario["name"];
        let table = scripted(scenario);
        let clock = FakeClock::default();
        let profile = scenario["profile"].as_str().unwrap();
        let lease = ProfileLease::unbacked(profile);
        let mut tracked = BrowserProcesses::new(Path::new(profile), owner, policy);
        for (index, step) in scenario["steps"].as_array().unwrap().iter().enumerate() {
            let at = format!("{name} step {index}");
            match step["do"].as_str().unwrap() {
                "adopt" => tracked.adopt(&table),
                "edit" => {
                    table.remove(pids(&step["remove"]));
                    table.put(records(&step["put"]));
                    if let Some(immune) = step.get("immune") {
                        *table.immune.borrow_mut() = signals(immune).into_iter().collect();
                    }
                }
                "close" => {
                    let outcome = if step["shutdown"].is_null() {
                        tracked.close(&lease, &table, &clock)
                    } else {
                        let window = tracked.begin_close(&lease, &table, &clock);
                        let graceful = policy.graceful_timeout();
                        request_shutdown(&table, &clock, &step["shutdown"], graceful);
                        tracked.finish_close(window, &table, &clock)
                    };
                    let exited = matches!(outcome, CloseOutcome::Exited { .. });
                    assert_eq!(step["exited"], exited, "{at}");
                    assert_eq!(expected(step), observed(&table, &tracked), "{at}");
                }
                "reap" => {
                    let cleared = tracked.reap(
                        step["lock_held"].as_bool().unwrap(),
                        executable,
                        &table,
                        &clock,
                    );
                    assert_eq!(step["cleared"], cleared, "{at}");
                    assert_eq!(expected(step), observed(&table, &tracked), "{at}");
                }
                other => panic!("{at}: unknown step {other}"),
            }
        }
    }
}
