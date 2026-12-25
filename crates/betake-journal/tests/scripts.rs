#[cfg(test)]
mod support;

use betake_journal::Journal;
use serde_json::{Value as Json, json};
use support::{NOW, Runner, Scratch, differences, fixtures, read_fixture, run, stored};

const DAY: i64 = 86_400_000_000;
const FIRST_MOMENT: i64 = -62_135_596_800_000_000;
const LAST_MOMENT: i64 = 253_402_300_799_999_999;
const STARTED_BYTES: i64 = 127;
const RETENTION_BYTES: i64 = 116;

#[test]
fn the_rust_journal_replays_every_recorded_python_script() {
    let mut found = Vec::new();
    for path in fixtures() {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let (steps, expected) = read_fixture(&path);
        let scratch = Scratch::new(&name);
        found.extend(differences(
            &name,
            &expected,
            &run(&steps, &scratch.0),
            &steps,
        ));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn a_journal_moves_to_a_blocking_thread() {
    fn sendable<T: Send>() {}
    sendable::<Journal>();
}

fn open(max_age: i64, max_bytes: i64) -> Json {
    json!({"do": "open", "now": NOW, "retention": {"max_age_us": max_age, "max_bytes": max_bytes}})
}

fn append(now: i64, kind: &Json) -> Json {
    let mut event = kind.clone();
    event["context"] = json!({"broker": "11111111-1111-4111-8111-111111111111"});
    json!({"do": "append", "now": now, "event": event})
}

fn started(now: i64) -> Json {
    append(now, &json!({"event": "broker", "phase": "started"}))
}

fn page_load(now: i64) -> Json {
    append(
        now,
        &json!({"event": "page_load", "site": "example.com", "page_class": "ok"}),
    )
}

fn sql(statement: &str) -> Json {
    json!({"do": "sql", "statements": [statement]})
}

fn each_ok(runner: &mut Runner, steps: &[Json]) {
    for step in steps {
        let result = runner.run(step);
        assert!(result.get("error").is_none(), "{step}: {result}");
    }
}

#[test]
fn an_unindexed_journal_gains_the_timestamp_index_when_it_opens() {
    let scratch = Scratch::new("unindexed");
    let results = run(
        &[
            open(DAY, 10_000),
            started(NOW),
            json!({"do": "close"}),
            json!({"do": "dump"}),
            sql("DROP INDEX journal_events_timestamp_us"),
            json!({"do": "dump"}),
            open(DAY, 10_000),
            json!({"do": "close"}),
            json!({"do": "dump"}),
        ],
        &scratch.0,
    );
    let (created, unindexed, reopened) = (&results[3], &results[5], &results[8]);
    assert_ne!(created["schema"], unindexed["schema"]);
    assert_eq!(created["tables"], unindexed["tables"]);
    assert_eq!(created, reopened);
}

#[test]
fn records_expire_by_their_own_time_when_the_clock_has_moved_back() {
    let scratch = Scratch::new("clock-age");
    let mut runner = Runner::new(&scratch.0);
    each_ok(
        &mut runner,
        &[
            open(10 * DAY, 10_000),
            started(NOW),
            started(NOW - 5 * DAY),
            started(NOW - 20 * DAY),
        ],
    );
    assert_eq!(3, stored(&scratch.0).len());
    each_ok(&mut runner, &[started(NOW), json!({"do": "close"})]);
    assert_eq!(
        vec![
            (1, NOW, STARTED_BYTES),
            (2, NOW - 5 * DAY, STARTED_BYTES),
            (4, NOW, STARTED_BYTES),
            (5, NOW, RETENTION_BYTES),
        ],
        stored(&scratch.0)
    );
    runner.finish();
}

#[test]
fn the_byte_cap_drops_the_first_appended_records_whatever_their_time() {
    let scratch = Scratch::new("clock-bytes");
    let mut runner = Runner::new(&scratch.0);
    each_ok(
        &mut runner,
        &[
            open(10 * DAY, 3 * STARTED_BYTES),
            started(NOW),
            started(NOW - 2 * DAY),
            started(NOW - 3 * DAY),
        ],
    );
    assert_eq!(3, stored(&scratch.0).len());
    each_ok(
        &mut runner,
        &[started(NOW - 4 * DAY), json!({"do": "close"})],
    );
    assert_eq!(
        vec![
            (3, NOW - 3 * DAY, STARTED_BYTES),
            (4, NOW - 4 * DAY, STARTED_BYTES),
            (6, NOW - 4 * DAY, RETENTION_BYTES),
        ],
        stored(&scratch.0)
    );
    runner.finish();
}

#[test]
fn an_append_counts_what_another_connection_wrote() {
    let scratch = Scratch::new("other-writer");
    let mut runner = Runner::new(&scratch.0);
    each_ok(
        &mut runner,
        &[
            open(DAY, 5 * STARTED_BYTES),
            started(NOW),
            started(NOW),
            sql(
                "INSERT INTO journal_events (timestamp_us, event_type, broker_instance_id, scope_kind, record_bytes) \
                 SELECT timestamp_us, event_type, broker_instance_id, scope_kind, 4 * record_bytes \
                 FROM journal_events WHERE sequence = 1",
            ),
            started(NOW),
        ],
    );
    let sequences = || -> Vec<i64> {
        stored(&scratch.0)
            .iter()
            .map(|(sequence, _, _)| *sequence)
            .collect()
    };
    assert_eq!(vec![4, 6], sequences());
    each_ok(
        &mut runner,
        &[
            started(NOW),
            started(NOW),
            started(NOW),
            sql("DELETE FROM journal_events WHERE sequence IN (4, 6)"),
            started(NOW),
            started(NOW),
            json!({"do": "close"}),
        ],
    );
    assert_eq!(vec![7, 8, 9, 10, 11], sequences());
    runner.finish();
}

#[test]
fn a_rolled_back_append_leaves_no_bytes_counted() {
    let scratch = Scratch::new("rolled-back");
    let mut runner = Runner::new(&scratch.0);
    each_ok(
        &mut runner,
        &[open(DAY, 3 * STARTED_BYTES), started(NOW), started(NOW)],
    );
    let kept = stored(&scratch.0);
    assert_eq!(
        json!({"error": "journal", "message": "journal append failed"}),
        runner.run(&started(FIRST_MOMENT))
    );
    assert_eq!(kept, stored(&scratch.0));
    each_ok(&mut runner, &[started(NOW), json!({"do": "close"})]);
    assert_eq!(
        vec![
            (1, NOW, STARTED_BYTES),
            (2, NOW, STARTED_BYTES),
            (3, NOW, STARTED_BYTES),
        ],
        stored(&scratch.0)
    );
    runner.finish();
}

#[test]
fn a_page_load_whose_stored_time_is_unreadable_ends_its_transaction() {
    let scratch = Scratch::new("unreadable-time");
    let mut runner = Runner::new(&scratch.0);
    each_ok(&mut runner, &[open(DAY, 10_000), started(NOW)]);
    let kept = stored(&scratch.0);
    assert_eq!(
        json!({"error": "invalid"}),
        runner.run(&page_load(LAST_MOMENT))
    );
    assert_eq!(kept, stored(&scratch.0));
    assert_eq!(
        json!({"state": "healthy", "retained_range": [1, 1], "size": STARTED_BYTES, "pruning_occurred": false}),
        runner.run(&json!({"do": "health"}))
    );
    each_ok(
        &mut runner,
        &[
            sql("DELETE FROM site_breaker"),
            started(NOW),
            json!({"do": "close"}),
        ],
    );
    assert_eq!(2, stored(&scratch.0).len());
    runner.finish();
}

#[test]
fn a_held_byte_total_retains_what_measuring_before_every_append_retains() {
    let kinds = [
        json!({"event": "broker", "phase": "started"}),
        json!({"event": "warning", "kind": "popup_limit"}),
        json!({"event": "page_load", "site": "example.com", "page_class": "ok"}),
        json!({"event": "machine_identity", "field": "graphics", "new": "x".repeat(700)}),
    ];
    let (held, measured) = (Scratch::new("held"), Scratch::new("measured"));
    let mut holding = Runner::new(&held.0);
    let mut measuring = Runner::new(&measured.0);
    let opening = open(2 * DAY, 3_000);
    each_ok(&mut holding, std::slice::from_ref(&opening));
    each_ok(&mut measuring, &[opening]);
    let mut state: u64 = 1;
    let mut draw = |bound: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) % bound
    };
    let watcher = rusqlite::Connection::open_with_flags(
        measured
            .0
            .join("journal")
            .join(betake_journal::DATABASE_NAME),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let _: i64 = watcher
        .query_row("SELECT count(*) FROM journal_metadata", [], |row| {
            row.get(0)
        })
        .unwrap();
    let mut now = NOW;
    for step in 0..120 {
        now += match draw(8) {
            0 => -3 * DAY,
            1 => 3 * DAY,
            2 => -DAY,
            _ => DAY / 24,
        };
        let appending = append(now, &kinds[draw(4) as usize]);
        if step % 40 == 39 {
            let deleting = sql("DELETE FROM journal_events WHERE sequence % 3 = 0");
            each_ok(&mut holding, std::slice::from_ref(&deleting));
            each_ok(&mut measuring, &[deleting]);
        }
        let before_version: i64 = watcher
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .unwrap();
        let user_version = (step + 1) % 2;
        each_ok(
            &mut measuring,
            &[sql(&format!("PRAGMA user_version = {user_version}"))],
        );
        let after_version: i64 = watcher
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .unwrap();
        assert!(
            after_version > before_version,
            "step {step}: data_version did not advance ({before_version} -> {after_version})"
        );
        let appended = holding.run(&appending);
        assert!(
            appended.get("sequence").is_some(),
            "step {step}: {appended}"
        );
        assert_eq!(measuring.run(&appending), appended, "step {step}");
        let kept = stored(&held.0);
        assert_eq!(stored(&measured.0), kept, "step {step}");
        assert!(kept.iter().map(|(_, _, bytes)| bytes).sum::<i64>() <= 3_000);
    }
    drop(watcher);
    each_ok(&mut holding, &[json!({"do": "close"})]);
    each_ok(&mut measuring, &[json!({"do": "close"})]);
    assert_eq!(
        measuring.run(&json!({"do": "dump"})),
        holding.run(&json!({"do": "dump"}))
    );
    holding.finish();
    measuring.finish();
}
