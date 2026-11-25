from __future__ import annotations

import json
import os
import re
import sqlite3
import struct
import sys
import tempfile
from collections.abc import Callable, Sequence
from datetime import UTC, date, datetime, timedelta
from functools import cache
from pathlib import Path
from typing import Any, Final
from uuid import UUID

from betake.diagnostics import DiagnosticStage, SanitizedCause
from betake.driver import BrowserMode, LaunchConfiguration
from betake.journal import (
    _CHALLENGE_COLUMNS,
    _DETECTION_COLUMNS,
    _USAGE_COLUMNS,
    CHALLENGE_SCHEMA_VERSION,
    CONSUMER_SCHEMA_VERSION,
    DETECTION_SCHEMA_VERSION,
    MAX_EVENT_BYTES,
    MAX_QUERY_RECORDS,
    MAX_REPORT_DAYS,
    PACING_SCHEMA_VERSION,
    PRE_DETECTION_SCHEMA_VERSION,
    SCHEMA_VERSION,
    SELF_MANAGED_SCHEMA_VERSION,
    UNKNOWN_LAUNCH_CONFIG,
    USAGE_SCHEMA_VERSION,
    USAGE_TABLES,
    BrokerEvent,
    BrokerPhase,
    BrowserEvent,
    BrowserPhase,
    CaptureEvent,
    CapturePhase,
    CredentialAction,
    CredentialEvent,
    DriverFailureEvent,
    EventContext,
    EventOutcome,
    EventScope,
    HandoffEvent,
    HandoffPhase,
    JournalError,
    JournalEvent,
    JournalQuery,
    JournalValidationError,
    LaunchEvent,
    MachineIdentityEvent,
    OwnershipEvent,
    OwnershipKind,
    PageLoadEvent,
    PageLoadReport,
    QueryPage,
    QueryScope,
    RequestEvent,
    RequestPhase,
    RequestUsage,
    ResultFlag,
    RetentionEvent,
    RetentionPolicy,
    SQLiteJournal,
    StateValue,
    UsageCount,
    UsageTable,
    WarningEvent,
    WarningKind,
    project_record,
)
from betake.machine_identity import IdentityField
from betake.page_classifier import (
    FLAG_NAMES,
    LOOPBACK_SITE,
    MAX_SITE_LENGTH,
    PRIVATE_SITE,
    RULE_NAMES,
    ChallengeOutcome,
    PageClass,
)
from betake.protocol.errors import STABLE_ERROR_CODES
from betake.registry import RECOVERY_ARGUMENTS, REGISTRY, CommandKind
from betake.site_pacing import SiteBreaker

FIXTURES: Final = Path(__file__).resolve().parents[1] / "fixtures" / "journal"
VOCABULARY_PATH: Final = FIXTURES / "vocabulary.json"
WRITE_VARIABLE: Final = "BETAKE_WRITE_JOURNAL_VECTORS"
EPOCH: Final = datetime(1970, 1, 1, tzinfo=UTC)
DIRECTORY: Final = "journal"
DATABASE: Final = "journal/operational-journal.sqlite3"
PRAGMAS: Final = (
    "user_version",
    "application_id",
    "journal_mode",
    "page_size",
    "auto_vacuum",
    "encoding",
)
BROKER: Final = "11111111-1111-4111-8111-111111111111"
OTHER_BROKER: Final = "55555555-5555-4555-8555-555555555555"
TRACE: Final = "22222222-2222-4222-8222-222222222222"
OTHER_TRACE: Final = "66666666-6666-4666-8666-666666666666"
ARTIFACT: Final = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
WORKSPACE: Final = "workspace-33333333-3333-4333-8333-333333333333"
OTHER_WORKSPACE: Final = "workspace-44444444-4444-4444-8444-444444444444"
DIGEST: Final = "0123456789abcdef"
VERSION: Final = "0.1.0"
SKILL: Final = "fedcba9876543210"
DAY_US: Final = 86_400_000_000
TRIGGER: Final = (
    "CREATE TRIGGER journal_events_immutable "
    "BEFORE UPDATE ON journal_events "
    "BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END"
)

Step = dict[str, Any]
Result = dict[str, Any]


def micros(moment: datetime) -> int:
    return (moment - EPOCH) // timedelta(microseconds=1)


def moment(value: int) -> datetime:
    return EPOCH + timedelta(microseconds=value)


NOW: Final = micros(datetime(2026, 1, 2, 3, 4, 5, tzinfo=UTC))


def optional[E](kind: Callable[[Any], E], value: object) -> E | None:
    return None if value is None else kind(value)


def build_context(spec: dict[str, Any]) -> EventContext:
    scope = spec.get("scope")
    trace = spec.get("trace")
    return EventContext(
        broker_instance_id=UUID(spec["broker"]),
        scope=EventScope.system() if scope is None else EventScope.workspace(scope),
        trace_id=None if trace is None else UUID(trace),
        browser_generation=spec.get("generation"),
    )


def build_usage(spec: dict[str, Any]) -> RequestUsage:
    return RequestUsage(
        tab=spec.get("tab"),
        ref_origin=spec.get("ref_origin"),
        ref_age=spec.get("ref_age"),
        flags=frozenset(ResultFlag(flag) for flag in spec.get("flags", ())),
        late_download_after=tuple(spec.get("late_download_after", ())),
        hint=tuple(spec.get("hint", ())),
        followed_hint=spec.get("followed_hint"),
        gap_ms=spec.get("gap_ms"),
        stderr_discarded=spec.get("stderr_discarded"),
        skill_hash=spec.get("skill_hash"),
    )


def build_event(spec: dict[str, Any]) -> JournalEvent:
    context = build_context(spec["context"])
    kind = spec["event"]
    if kind == "request":
        usage = spec.get("usage")
        return RequestEvent(
            context,
            RequestPhase(spec["phase"]),
            spec["operation"],
            outcome=optional(EventOutcome, spec.get("outcome")),
            error_code=spec.get("error_code"),
            queue_duration_us=spec.get("queue_duration_us"),
            execution_duration_us=spec.get("execution_duration_us"),
            usage=None if usage is None else build_usage(usage),
        )
    if kind == "driver_failure":
        return DriverFailureEvent(
            context,
            spec["operation"],
            DiagnosticStage(spec["stage"]),
            SanitizedCause(spec["cause"]),
        )
    if kind == "broker":
        return BrokerEvent(context, BrokerPhase(spec["phase"]))
    if kind == "browser":
        return BrowserEvent(
            context,
            BrowserPhase(spec["phase"]),
            EventOutcome(spec.get("outcome", EventOutcome.SUCCEEDED.value)),
            spec.get("error_code"),
            optional(StateValue, spec.get("previous_state")),
        )
    if kind == "handoff":
        return HandoffEvent(context, HandoffPhase(spec["phase"]))
    if kind == "ownership":
        return OwnershipEvent(context, OwnershipKind(spec["kind"]))
    if kind == "credential":
        return CredentialEvent(
            context,
            CredentialAction(spec["action"]),
            EventOutcome(spec["outcome"]),
            spec.get("error_code"),
        )
    if kind == "warning":
        return WarningEvent(context, WarningKind(spec["kind"]))
    if kind == "retention":
        return RetentionEvent(context, spec["pruned_records"])
    if kind == "capture":
        return CaptureEvent(
            context,
            CapturePhase(spec["phase"]),
            spec["operation"],
            optional(UUID, spec.get("artifact_id")),
        )
    if kind == "page_load":
        return PageLoadEvent(
            context,
            spec.get("site"),
            PageClass(spec["page_class"]),
            vendor=spec.get("vendor"),
            rule=spec.get("rule"),
            http_status=spec.get("http_status"),
            flags=tuple(spec.get("flags", ())),
            launch_config=spec.get("launch_config", UNKNOWN_LAUNCH_CONFIG),
            challenge_outcome=optional(ChallengeOutcome, spec.get("challenge_outcome")),
        )
    if kind == "launch":
        configuration = spec["configuration"]
        return LaunchEvent(
            context,
            LaunchConfiguration(
                BrowserMode(configuration["browser_mode"]),
                configuration["browser_build"],
                tuple(configuration["addons"]),
                configuration["identity_digest"],
            ),
        )
    if kind == "machine_identity":
        return MachineIdentityEvent(
            context, IdentityField(spec["field"]), spec.get("old"), spec["new"]
        )
    raise AssertionError(f"unknown event kind {kind}")


def build_count(spec: dict[str, Any]) -> UsageCount:
    return UsageCount(
        UsageTable(spec["table"]),
        tuple(spec["keys"]),
        spec["betake_version"],
        spec["skill_hash"],
    )


def pairs(document: dict[str, Any]) -> list[list[Any]]:
    return [[key, value] for key, value in document.items()]


def cell(value: object) -> object:
    if isinstance(value, float):
        return {"real": struct.pack(">d", value).hex()}
    if isinstance(value, bytes):
        return {"blob": value.hex()}
    return value


def dump(database: Path) -> Result:
    connection = sqlite3.connect(database, isolation_level=None)
    try:
        pragmas = [
            [name, connection.execute(f"PRAGMA {name}").fetchone()[0]]
            for name in PRAGMAS
        ]
        schema = [
            list(row)
            for row in connection.execute(
                "SELECT type, name, tbl_name, sql FROM sqlite_master "
                "ORDER BY type, name"
            )
        ]
        tables: list[Result] = []
        names = connection.execute(
            "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name"
        ).fetchall()
        for (name,) in names:
            columns = [
                row[1] for row in connection.execute(f'PRAGMA table_info("{name}")')
            ]
            order = ", ".join(str(index + 1) for index in range(len(columns)))
            rows = [
                [cell(value) for value in row]
                for row in connection.execute(
                    f'SELECT * FROM "{name}" ORDER BY {order}'
                )
            ]
            tables.append({"name": name, "columns": columns, "rows": rows})
    finally:
        connection.close()
    return {"pragmas": pragmas, "schema": schema, "tables": tables}


def query_result(page: QueryPage) -> Result:
    return {
        "records": [pairs(project_record(record)) for record in page.records],
        "retained_range": [
            page.retained_range.oldest_sequence,
            page.retained_range.newest_sequence,
        ],
        "size": page.approximate_size_bytes,
        "pruning_occurred": page.pruning_occurred,
        "health": page.health.value,
    }


def page_load_result(report: PageLoadReport) -> Result:
    rows: list[list[list[Any]]] = []
    for row in report.rows:
        rendered: list[list[Any]] = [["site", row.site]]
        if row.launch_config is not None:
            rendered.append(["launch", row.launch_config])
        flagged = sum(
            count
            for page_class, count in row.classes.items()
            if page_class not in {PageClass.OK, PageClass.UNCLASSIFIED}
        )
        rendered.extend(
            (
                ["loads", row.loads],
                ["flagged", flagged],
                [
                    "classes",
                    [
                        [page_class.value, count]
                        for page_class, count in row.classes.items()
                        if count
                    ],
                ],
                ["vendors", [[vendor, count] for vendor, count in row.vendors.items()]],
            )
        )
        rows.append(rendered)
    return {
        "days": report.days,
        "rows": rows,
        "launches": [
            [
                launch.config_id,
                launch.browser_mode.value,
                launch.browser_build,
                list(launch.addons),
                launch.identity_digest,
            ]
            for launch in report.launches
        ],
        "pacing": [[row.site, row.waits, row.wait_ms] for row in report.pacing],
    }


class Runner:
    def __init__(self, root: Path) -> None:
        self.root = root
        self.journal: SQLiteJournal | None = None
        self.now = moment(NOW)

    def clock(self) -> datetime:
        return self.now

    def path(self, name: str) -> Path:
        return self.root / name

    def opened(self) -> SQLiteJournal:
        if self.journal is None:
            raise AssertionError("the script uses a journal it has not opened")
        return self.journal

    def run(self, step: Step) -> Result:
        if "now" in step:
            self.now = moment(step["now"])
        try:
            return self.perform(step)
        except JournalError as error:
            return {"error": "journal", "message": str(error)}
        except (JournalValidationError, ValueError, TypeError, KeyError):
            return {"error": "invalid"}

    def perform(self, step: Step) -> Result:
        action = step["do"]
        if action == "open":
            if self.journal is not None:
                raise AssertionError("the script opens a journal twice")
            retention = step.get("retention")
            self.journal = SQLiteJournal.open(
                self.path(DIRECTORY),
                clock=self.clock,
                retention=None
                if retention is None
                else RetentionPolicy(
                    timedelta(microseconds=retention["max_age_us"]),
                    retention["max_bytes"],
                ),
            )
            return {"ok": True}
        if action == "close":
            if self.journal is None:
                return {"closed": False}
            self.journal.close()
            self.journal = None
            return {"ok": True}
        if action == "append":
            event = build_event(step["event"])
            counts = tuple(build_count(count) for count in step.get("usage", ()))
            return {"sequence": self.opened().append(event, usage=counts).sequence}
        if action == "query":
            since = step.get("since_us")
            trace = step.get("trace_id")
            query = JournalQuery(
                limit=step.get("limit", 100),
                before_sequence=step.get("before_sequence"),
                since=None if since is None else moment(since),
                operation=step.get("operation"),
                failed_only=step.get("failed_only", False),
                trace_id=None if trace is None else UUID(trace),
            )
            scope = QueryScope.workspace(step["workspace"])
            return query_result(self.opened().query(scope, query))
        if action == "health":
            health = self.opened().health()
            return {
                "state": health.state.value,
                "retained_range": [
                    health.retained_range.oldest_sequence,
                    health.retained_range.newest_sequence,
                ],
                "size": health.approximate_size_bytes,
                "pruning_occurred": health.pruning_occurred,
            }
        if action == "usage_report":
            report = self.opened().usage_report(step["days"])
            return {
                "days": report.days,
                "sections": [
                    [section.value, [pairs(dict(row)) for row in rows]]
                    for section, rows in report.sections.items()
                ],
            }
        if action == "page_load_report":
            return page_load_result(
                self.opened().page_load_report(
                    step["days"], split_by_launch=step.get("split_by_launch", False)
                )
            )
        if action == "exportable_rollups":
            rollups = self.opened().exportable_rollups(date.fromisoformat(step["day"]))
            return {
                "tables": [
                    [table, [pairs(row) for row in rows]]
                    for table, rows in rollups.items()
                ]
            }
        if action == "breaker_states":
            return {
                "breakers": [
                    [site, breaker.level, breaker.reopens_at]
                    for site, breaker in self.opened().breaker_states().items()
                ]
            }
        if action == "save_breaker":
            self.opened().save_breaker(
                step["site"], SiteBreaker(step["level"], step["reopens_at"])
            )
            return {"ok": True}
        if action == "record_pacing_wait":
            self.opened().record_pacing_wait(step["site"], step["wait_ms"])
            return {"ok": True}
        if action == "sql":
            return self.sql(step["statements"])
        if action == "dump":
            return dump(self.path(DATABASE))
        if action == "modes":
            return {
                "modes": [
                    [name, oct(self.path(name).lstat().st_mode & 0o7777)]
                    if os.path.lexists(self.path(name))
                    else [name, None]
                    for name in step["paths"]
                ]
            }
        if action == "mkdir":
            self.path(step["path"]).mkdir(mode=int(step["mode"], 8))
            self.path(step["path"]).chmod(int(step["mode"], 8))
            return {"ok": True}
        if action == "write_file":
            self.path(step["path"]).write_bytes(bytes.fromhex(step["hex"]))
            self.path(step["path"]).chmod(int(step["mode"], 8))
            return {"ok": True}
        if action == "chmod":
            self.path(step["path"]).chmod(int(step["mode"], 8))
            return {"ok": True}
        if action == "remove":
            target = self.path(step["path"])
            if target.is_dir() and not target.is_symlink():
                target.rmdir()
            else:
                target.unlink()
            return {"ok": True}
        if action == "symlink":
            self.path(step["path"]).symlink_to(self.path(step["target"]))
            return {"ok": True}
        raise AssertionError(f"unknown step {action}")

    def sql(self, statements: Sequence[str]) -> Result:
        connection = sqlite3.connect(self.path(DATABASE), isolation_level=None)
        try:
            for statement in statements:
                connection.execute(statement)
        except sqlite3.Error as error:
            return {"error": "sqlite", "message": str(error)}
        finally:
            connection.close()
        return {"ok": True}


def run(steps: Sequence[Step], root: Path) -> list[Result]:
    runner = Runner(root)
    results = [runner.run(step) for step in steps]
    if runner.journal is not None:
        raise AssertionError("a script segment must end with its journal closed")
    return results


def context(
    scope: str | None = WORKSPACE,
    trace: str | None = TRACE,
    generation: int | None = None,
    broker: str = BROKER,
) -> dict[str, Any]:
    spec: dict[str, Any] = {"broker": broker, "scope": scope}
    if trace is not None:
        spec["trace"] = trace
    if generation is not None:
        spec["generation"] = generation
    return spec


SYSTEM: Final = context(scope=None, trace=None)


def event(name: str, spec: dict[str, Any] | None = None, **fields: Any) -> Step:
    return {"event": name, "context": context() if spec is None else spec, **fields}


def request(
    phase: str = "accepted", operation: str = "page.snapshot", **fields: Any
) -> Step:
    return event("request", phase=phase, operation=operation, **fields)


def load(site: str | None, page_class: str = "ok", **fields: Any) -> Step:
    spec = event("page_load", page_class=page_class, **fields)
    if site is not None:
        spec["site"] = site
    return spec


def launch(
    browser_build: str = "build-1",
    addons: Sequence[str] = ("a@1",),
    identity_digest: str = DIGEST,
    browser_mode: str = "headed",
) -> Step:
    return event(
        "launch",
        SYSTEM,
        configuration={
            "browser_mode": browser_mode,
            "browser_build": browser_build,
            "addons": list(addons),
            "identity_digest": identity_digest,
        },
    )


def count(table: str, *keys: str, version: str = VERSION, skill: str = SKILL) -> Step:
    return {
        "table": table,
        "keys": list(keys),
        "betake_version": version,
        "skill_hash": skill,
    }


class Script:
    def __init__(self, name: str) -> None:
        self.name = name
        self.now = NOW
        self.steps: list[Step] = []

    def step(self, action: str, **fields: Any) -> Script:
        self.steps.append({"do": action, **fields})
        return self

    def at(self, now: int) -> Script:
        self.now = now
        return self

    def open(
        self, max_age_us: int | None = None, max_bytes: int | None = None
    ) -> Script:
        fields: dict[str, Any] = {"now": self.now}
        if max_age_us is not None or max_bytes is not None:
            fields["retention"] = {
                "max_age_us": 30 * DAY_US if max_age_us is None else max_age_us,
                "max_bytes": 100 * 1024 * 1024 if max_bytes is None else max_bytes,
            }
        return self.step("open", **fields)

    def close(self) -> Script:
        return self.step("close")

    def attempt(self) -> Script:
        return self.open().close()

    def append(self, spec: Step, *usage: Step) -> Script:
        fields: dict[str, Any] = {"now": self.now, "event": spec}
        if usage:
            fields["usage"] = list(usage)
        return self.step("append", **fields)

    def query(self, workspace: str = WORKSPACE, **fields: Any) -> Script:
        return self.step("query", workspace=workspace, **fields)

    def reports(self, days: int = 1) -> Script:
        self.step("usage_report", now=self.now, days=days)
        self.step("page_load_report", now=self.now, days=days)
        return self.step(
            "page_load_report", now=self.now, days=days, split_by_launch=True
        )

    def sql(self, *statements: str) -> Script:
        return self.step("sql", statements=list(statements))

    def dump(self) -> Script:
        return self.step("dump")

    def downgrade(self, version: int, *statements: str) -> Script:
        return self.sql(
            "DROP TRIGGER journal_events_immutable",
            *statements,
            TRIGGER,
            f"UPDATE journal_metadata SET schema_version = {version} WHERE singleton = 1",
        )


def restore_site_column(sites: dict[int, str] | None = None) -> tuple[str, ...]:
    table, indexes, names = fresh_schema()
    columns = ", ".join(names)
    return (
        (
            "CREATE TEMP TABLE saved_sequence AS "
            "SELECT seq FROM sqlite_sequence WHERE name = 'journal_events'"
        ),
        "ALTER TABLE journal_events RENAME TO journal_events_current",
        "DROP INDEX journal_events_scope_sequence",
        "DROP INDEX journal_events_trace_sequence",
        table.replace("page_class TEXT", "site TEXT, page_class TEXT"),
        (
            f"INSERT INTO journal_events ({columns}) "
            f"SELECT {columns} FROM journal_events_current"
        ),
        "DROP TABLE journal_events_current",
        "DELETE FROM sqlite_sequence WHERE name = 'journal_events'",
        (
            "INSERT INTO sqlite_sequence (name, seq) "
            "SELECT 'journal_events', seq FROM saved_sequence"
        ),
        "DROP TABLE saved_sequence",
        *indexes,
        *(
            f"UPDATE journal_events SET site = '{site}', "
            f"record_bytes = record_bytes + {len(site.encode())} "
            f"WHERE sequence = {sequence}"
            for sequence, site in (sites or {}).items()
        ),
    )


def drop_usage_schema(sites: dict[int, str] | None = None) -> tuple[str, ...]:
    return (
        *restore_site_column(sites),
        *(
            f"ALTER TABLE journal_events DROP COLUMN {name}"
            for name, _ in _USAGE_COLUMNS
        ),
        *(f"DROP TABLE {table}" for table in USAGE_TABLES),
    )


@cache
def fresh_schema() -> tuple[str, tuple[str, ...], tuple[str, ...]]:
    with tempfile.TemporaryDirectory() as temporary:
        directory = Path(temporary) / DIRECTORY
        SQLiteJournal.open(directory, clock=lambda: moment(NOW)).close()
        connection = sqlite3.connect(directory / "operational-journal.sqlite3")
        try:
            table = connection.execute(
                "SELECT sql FROM sqlite_master WHERE name = 'journal_events'"
            ).fetchone()[0]
            indexes = tuple(
                row[0]
                for row in connection.execute(
                    "SELECT sql FROM sqlite_master WHERE type = 'index' "
                    "AND tbl_name = 'journal_events' AND sql IS NOT NULL ORDER BY name"
                )
            )
            names = tuple(
                row[1]
                for row in connection.execute("PRAGMA table_info(journal_events)")
            )
        finally:
            connection.close()
    return table, indexes, names


def config_id(
    browser_build: str = "build-1",
    addons: Sequence[str] = ("a@1",),
    identity_digest: str = DIGEST,
    browser_mode: str = "headed",
) -> str:
    return LaunchConfiguration(
        BrowserMode(browser_mode), browser_build, tuple(addons), identity_digest
    ).config_id


HEADED: Final = config_id()
RULES: Final = {
    "challenge": "cloudflare_challenge_title",
    "blocked": "cloudflare_blocked_text",
    "consent": "google_consent_url",
    "verification": "account_verification_url",
    "error": "http_403_title",
}


def matched(
    site: str, page_class: str, vendor: str = "cloudflare", **fields: Any
) -> Step:
    return load(
        site,
        page_class,
        vendor=vendor,
        rule=RULES[page_class],
        launch_config=HEADED,
        **fields,
    )


EVERY_COUNT: Final = (
    count("usage_command_daily", "page.open", "succeeded", "", "1-5s", "no"),
    count("usage_flag_daily", "page.click", "late_download"),
    count("usage_ref_daily", "page.click", "page.snapshot", "2", "succeeded", ""),
    count(
        "usage_after_error_daily",
        "page.click",
        "stale_ref",
        "page.snapshot",
        "succeeded",
        "",
        "yes",
    ),
    count(
        "usage_recovery_daily",
        "action",
        "stale_ref",
        "2",
        "page.snapshot",
        "page.click",
    ),
    count("usage_loop_daily", "action", "stale_ref"),
    count("usage_handoff_daily", "page.click", "5-30s", "0"),
    count(
        "usage_site_daily", "example.com", "page.open", "failed", "navigation_failed"
    ),
)
FULL_USAGE: Final = {
    "tab": "t1",
    "ref_origin": "page.snapshot",
    "ref_age": 2,
    "flags": ["no_effect", "loading", "downloads"],
    "late_download_after": ["page.click", ""],
    "hint": ["fresh_snapshot", "open_url"],
    "followed_hint": True,
    "gap_ms": 1500,
    "stderr_discarded": False,
    "skill_hash": SKILL,
}


def every_event_kind() -> Script:
    workspace = context(generation=4)
    script = Script("every-event-kind").open()
    for spec in (
        request("accepted", spec=workspace),
        request("queued", spec=workspace),
        request("execution_started", queue_duration_us=1200),
        request(
            "terminal",
            outcome="failed",
            error_code="wait_timeout",
            queue_duration_us=1200,
            execution_duration_us=3400,
        ),
        request("terminal", "<unrecognized>", outcome="rejected"),
        request(
            "terminal",
            "admin.workspace.rotate",
            outcome="unknown",
            error_code="unknown_outcome",
        ),
        request("terminal", "page.read", outcome="succeeded", usage={}),
        event(
            "driver_failure",
            operation="page.click",
            stage="element_ref_resolution",
            cause="unresolved_target",
        ),
        *(event("broker", SYSTEM, phase=phase.value) for phase in BrokerPhase),
        *(
            event("browser", context(None, None, 2), phase=phase.value)
            for phase in BrowserPhase
            if phase is not BrowserPhase.FAILED
        ),
        event("browser", SYSTEM, phase="starting", previous_state="failed"),
        event("browser", SYSTEM, phase="starting", previous_state="stopped"),
        event(
            "browser",
            SYSTEM,
            phase="failed",
            outcome="failed",
            error_code="browser_crashed",
        ),
        event(
            "browser",
            SYSTEM,
            phase="failed",
            outcome="unknown",
            previous_state="recovering",
        ),
        *(event("handoff", phase=phase.value) for phase in HandoffPhase),
        *(event("ownership", kind=kind.value) for kind in OwnershipKind),
        event("ownership", SYSTEM, kind="workspace_created"),
        event("credential", SYSTEM, action="created", outcome="succeeded"),
        event(
            "credential",
            SYSTEM,
            action="rotated",
            outcome="failed",
            error_code="invalid_session",
        ),
        event("credential", SYSTEM, action="closed", outcome="rejected"),
        *(event("warning", kind=kind.value) for kind in WarningKind),
        event("retention", SYSTEM, pruned_records=7),
        *(
            event("capture", phase=phase.value, operation="diagnostics.capture.start")
            for phase in CapturePhase
        ),
        event(
            "capture",
            phase="completed",
            operation="diagnostics.capture.stop",
            artifact_id=ARTIFACT,
        ),
        load("example.com", http_status=200, launch_config=HEADED),
        load("example.com", "unclassified"),
        load("example.com", flags=["login_wall", "http_403_title"]),
        matched("example.com", "challenge", http_status=403),
        matched(
            "example.com",
            "challenge",
            challenge_outcome="cleared_by_click",
            flags=["recaptcha_challenge"],
        ),
        matched("other.org", "blocked", vendor="datadome"),
        matched("other.org", "consent"),
        matched("bücher.example", "verification", http_status=599),
        matched(LOOPBACK_SITE, "error", http_status=100),
        load(PRIVATE_SITE),
        launch(),
        launch(addons=()),
        launch(
            "build-2",
            ("uBlock0@raymondhill.net", "gdpr@cavi.au.dk"),
            browser_mode="headless",
        ),
        event("machine_identity", SYSTEM, field="screen", new="1920x1080"),
        event("machine_identity", SYSTEM, field="fonts", old="", new="Arial,Helvetica"),
        event("machine_identity", field="time_zone", old="Europe/Paris", new="UTC"),
        *(
            event("machine_identity", SYSTEM, field=field, new=value)
            for field, value in (
                ("available", "1920x1050"),
                ("pixel_ratio", "2"),
                ("colour_depth", "24"),
                ("hdr", "false"),
                ("refresh_rate", "60"),
                ("graphics", "Apple M2"),
                ("logical_cores", "8"),
                ("languages", "en-GB,en"),
            )
        ),
    ):
        script.append(spec)
    script.append(
        request("terminal", "page.open", outcome="succeeded", usage=FULL_USAGE),
        *EVERY_COUNT,
    )
    script.append(
        request("terminal", "page.click", outcome="failed", error_code="stale_ref"),
        count("usage_command_daily", "page.open", "succeeded", "", "1-5s", "no"),
        count(
            "usage_command_daily",
            "page.click",
            "failed",
            "stale_ref",
            "first",
            "unknown",
            version="unknown",
            skill="unknown",
        ),
    )
    script.query().query(OTHER_WORKSPACE).step("health").reports()
    script.step("exportable_rollups", day="2026-01-02")
    script.step("exportable_rollups", day="2026-01-03")
    script.close().dump().open().query(limit=MAX_QUERY_RECORDS)
    script.append(matched("example.com", "challenge"), *EVERY_COUNT)
    script.append(launch()).close().dump()
    return script


def refused_values() -> Script:
    script = Script("refused-values").open()
    long_site = "é" * MAX_SITE_LENGTH
    fill = (
        MAX_EVENT_BYTES
        - 64
        - len("machine_identity.screen")
        - len(BROKER)
        - len("system")
    )
    refused = (
        request(spec=context(scope="")),
        request(spec=context(trace=None)),
        request("bogus"),
        request(operation="page.unknown"),
        request(operation=""),
        request(operation="admin.status"),
        request("terminal", outcome="failed", error_code="made_up"),
        request("terminal", outcome="bogus"),
        request("accepted", error_code="wait_timeout"),
        request("queued", outcome="failed"),
        request("terminal"),
        request("terminal", outcome="succeeded", error_code="wait_timeout"),
        request("accepted", queue_duration_us=1),
        request("queued", execution_duration_us=1),
        request("execution_started", execution_duration_us=1),
        request("execution_started", queue_duration_us=-1),
        request("execution_started", queue_duration_us=1 << 63),
        request("execution_started", queue_duration_us=True),
        request("execution_started", queue_duration_us=1.5),
        request(spec=context(generation=-1)),
        request(spec=context(generation=False)),
        request("accepted", usage={}),
        *(
            request("terminal", outcome="succeeded", usage=usage)
            for usage in (
                {"tab": "t0"},
                {"tab": "t10000"},
                {"tab": "tab1"},
                {"tab": "t١"},
                {"ref_origin": "page.snapshot"},
                {"ref_age": 1},
                {"ref_origin": "page.unknown", "ref_age": 1},
                {"ref_origin": "page.snapshot", "ref_age": -1},
                {"flags": ["late_download"]},
                {"flags": ["bogus"]},
                {"late_download_after": ["page.unknown"]},
                {"hint": ["open_url", "open_url"]},
                {"hint": ["bogus"]},
                {"followed_hint": 1},
                {"stderr_discarded": 0},
                {"gap_ms": -1},
                {"skill_hash": "ABCDEF0123456789"},
                {"skill_hash": "unknown"},
            )
        ),
        event(
            "driver_failure",
            context(trace=None),
            operation="page.click",
            stage="parsing",
            cause="invalid_line_shape",
        ),
        event(
            "driver_failure",
            operation="page.unknown",
            stage="parsing",
            cause="invalid_line_shape",
        ),
        event(
            "driver_failure",
            operation="page.click",
            stage="bogus",
            cause="invalid_line_shape",
        ),
        event("broker", SYSTEM, phase="bogus"),
        event("browser", SYSTEM, phase="started", outcome="failed"),
        event("browser", SYSTEM, phase="failed"),
        event(
            "browser", SYSTEM, phase="failed", outcome="failed", error_code="made_up"
        ),
        event("browser", SYSTEM, phase="starting", previous_state="running"),
        event(
            "browser",
            SYSTEM,
            phase="failed",
            outcome="failed",
            previous_state="stopped",
        ),
        event("browser", SYSTEM, phase="stopped", error_code="browser_crashed"),
        event("browser", SYSTEM, phase="recovered", previous_state="failed"),
        event("browser", SYSTEM, phase="started", previous_state="bogus"),
        event("handoff", SYSTEM, phase="started"),
        event("ownership", kind="tab_claimed"),
        event(
            "credential",
            SYSTEM,
            action="created",
            outcome="succeeded",
            error_code="invalid_session",
        ),
        event(
            "credential",
            SYSTEM,
            action="created",
            outcome="failed",
            error_code="made_up",
        ),
        event("warning", kind="bogus"),
        event("retention", SYSTEM, pruned_records=-1),
        event(
            "capture",
            phase="armed",
            operation="diagnostics.capture.start",
            artifact_id=ARTIFACT,
        ),
        event("capture", phase="armed", operation="page.unknown"),
        load(None),
        load(""),
        load("a b"),
        load("a\u1680b"),
        load("a\x1cb"),
        load("a\x85b"),
        load("a\u3000b"),
        load("é" * (MAX_SITE_LENGTH + 1)),
        load("example.com", vendor="cloudflare"),
        load("example.com", rule="cloudflare_challenge_title"),
        load("example.com", "unclassified", vendor="cloudflare", rule="http_403_title"),
        load("example.com", "challenge", rule="cloudflare_challenge_title"),
        load("example.com", "challenge", vendor="", rule="cloudflare_challenge_title"),
        load("example.com", "challenge", vendor="cloudflare"),
        load("example.com", "challenge", vendor="cloudflare", rule="made_up"),
        load("example.com", "bogus"),
        load("example.com", http_status=99),
        load("example.com", http_status=600),
        load("example.com", http_status=True),
        load("example.com", flags=["made_up"]),
        load("example.com", flags=["login_wall", "login_wall"]),
        load("example.com", flags=["http_5xx_status"]),
        load("example.com", launch_config="0123456789ABCDEF"),
        load("example.com", launch_config=""),
        load("example.com", challenge_outcome="cleared_by_click"),
        matched("example.com", "blocked", challenge_outcome="unresolved"),
        matched("example.com", "challenge", challenge_outcome="bogus"),
        launch(browser_build=""),
        launch(addons=("",)),
        launch(addons=("a@1", "")),
        launch(identity_digest="0123456789abcde"),
        launch(identity_digest="0123456789abcdeg"),
        launch(browser_mode="bogus"),
        event("machine_identity", SYSTEM, field="bogus", new="x"),
        event("machine_identity", SYSTEM, field="screen", new="x" * (fill + 1)),
    )
    for spec in refused:
        script.append(spec)
    accepted = (
        request(spec=context(scope=" ")),
        load(long_site),
        load("a\u200bb"),
        load("a\u180eb"),
        load("a\x1bb"),
        matched("example.com", "challenge", vendor="  any vendor\n"),
        launch(browser_build="any build\twith spaces"),
        launch(addons=(" ", "é")),
        event("machine_identity", SYSTEM, field="screen", old="", new=""),
        event("machine_identity", SYSTEM, field="screen", new="x" * fill),
        request("execution_started", queue_duration_us=(1 << 63) - 1),
    )
    for spec in accepted:
        script.append(spec)
    for usage in (
        (count("usage_bogus_daily", "x"),),
        (count("usage_loop_daily", "action"),),
        (count("usage_loop_daily", "action", "stale_ref", "extra"),),
        (count("usage_loop_daily", "bogus", "stale_ref"),),
        (count("usage_loop_daily", "action", "made_up"),),
        (count("usage_loop_daily", "action", "stale_ref", version="1.0"),),
        (count("usage_loop_daily", "action", "stale_ref", version="١.٢.٣"),),
        (count("usage_loop_daily", "action", "stale_ref", skill="0123"),),
        (count("usage_site_daily", "Example.com", "page.open", "failed", ""),),
        (count("usage_site_daily", "example", "page.open", "failed", ""),),
        (count("usage_command_daily", "page.open", "succeeded", "", "1s", "no"),),
        (count("usage_handoff_daily", "", "first", "4"),),
        (count("usage_recovery_daily", "action", "", "unknown", "", "page.unknown"),),
        (count("usage_after_error_daily", "", "", "", "unknown", "", "maybe"),),
    ):
        script.append(request("accepted"), *usage)
    for usage in (
        (count("usage_loop_daily", "action", "stale_ref", version="1.2.3rc4+abc"),),
        (count("usage_loop_daily", "observation", "", version="10.20.30.post1"),),
        (count("usage_site_daily", "::1", "", "unknown", ""),),
        (
            count(
                "usage_site_daily", "<loopback>", "page.open", "rejected", "not_found"
            ),
        ),
        (count("usage_site_daily", "a-b.example.co.uk", "", "succeeded", ""),),
        (count("usage_handoff_daily", "", "first", "31+"),),
        (count("usage_recovery_daily", "action", "", "unknown", "", ""),),
        (count("usage_after_error_daily", "", "", "", "unknown", "", "n/a"),),
    ):
        script.append(request("accepted"), *usage)
    fields: dict[str, Any]
    for fields in (
        {"limit": 0},
        {"limit": MAX_QUERY_RECORDS + 1},
        {"before_sequence": 0},
        {"before_sequence": -1},
        {"operation": "page.unknown"},
        {"operation": "<unrecognized>"},
        {"limit": True},
    ):
        script.query(**fields)
    script.query("")
    for days in (0, MAX_REPORT_DAYS + 1):
        script.step("usage_report", now=script.now, days=days)
        script.step("page_load_report", now=script.now, days=days)
    script.reports(MAX_REPORT_DAYS)
    script.step("exportable_rollups", day="2026-02-30")
    return script.close().dump()


def queries() -> Script:
    script = Script("queries").open()
    other = context(OTHER_WORKSPACE, OTHER_TRACE)
    for offset, spec in enumerate(
        (
            request("accepted"),
            request("accepted", "page.open", spec=context(trace=OTHER_TRACE)),
            request("terminal", outcome="failed", error_code="wait_timeout"),
            request("terminal", "page.open", outcome="rejected", spec=other),
            request("terminal", "page.open", outcome="unknown"),
            event("credential", SYSTEM, action="rotated", outcome="failed"),
            event("capture", phase="armed", operation="page.open"),
            event(
                "driver_failure",
                operation="page.snapshot",
                stage="parsing",
                cause="invalid_line_shape",
            ),
            event("browser", context(trace=None), phase="failed", outcome="rejected"),
            event("handoff", other, phase="started"),
            request("terminal", outcome="succeeded"),
        )
    ):
        script.at(NOW + offset * 60_000_000).append(spec)
    script.query()
    script.query(OTHER_WORKSPACE)
    script.query("workspace-nobody")
    script.query(limit=1)
    script.query(limit=2, before_sequence=5)
    script.query(before_sequence=1)
    script.query(since_us=NOW + 4 * 60_000_000)
    script.query(since_us=NOW + 4 * 60_000_000 - 1)
    script.query(operation="page.open")
    script.query(operation="page.snapshot", failed_only=True)
    script.query(failed_only=True)
    script.query(trace_id=OTHER_TRACE)
    script.query(OTHER_WORKSPACE, trace_id=TRACE)
    script.query(trace_id=TRACE, failed_only=True, before_sequence=9, limit=1)
    return script.step("health").close()


def retention() -> Script:
    script = Script("retention").open(max_age_us=30 * DAY_US, max_bytes=10_000)
    script.append(request("accepted"))
    script.append(matched("example.com", "blocked"))
    script.append(request("terminal", outcome="succeeded"), *EVERY_COUNT)
    script.at(NOW + 31 * DAY_US).append(request("accepted", spec=context(generation=9)))
    script.query().step("health").reports(40).close().dump()
    script.at(NOW + 80 * DAY_US).open(max_age_us=30 * DAY_US, max_bytes=10_000)
    script.step("health").query().close().dump()
    script.open(max_age_us=DAY_US, max_bytes=500)
    for _ in range(3):
        script.append(request("accepted"))
    script.query().step("health").close().dump()
    script.open(max_age_us=DAY_US, max_bytes=350)
    script.append(request("accepted"))
    script.close().dump()
    script.open(max_age_us=1, max_bytes=100)
    script.append(event("warning", kind="popup_limit"))
    script.step("health").query()
    script.append(request("accepted", spec=context(scope="w" * 3000)))
    script.step("health").close().dump()
    return script


def pacing() -> Script:
    script = Script("pacing").open()
    script.step("breaker_states")
    script.step("save_breaker", site="example.com", level=1, reopens_at=NOW + 1)
    script.step("save_breaker", site="bücher.example", level=2, reopens_at=-5)
    script.step("save_breaker", site="example.com", level=3, reopens_at=NOW + 2)
    script.step("record_pacing_wait", now=NOW, site="example.com", wait_ms=1500)
    script.step("record_pacing_wait", now=NOW + 1, site="example.com", wait_ms=500)
    script.step("record_pacing_wait", now=NOW, site="other.org", wait_ms=0)
    script.at(NOW + DAY_US)
    script.step("record_pacing_wait", now=script.now, site="other.org", wait_ms=2500)
    script.append(matched("example.com", "challenge"))
    script.reports(1).reports(2).step("breaker_states").close()
    script.at(NOW + 90 * DAY_US).open().step("breaker_states").reports(
        91
    ).close().dump()
    return script


def timestamps() -> Script:
    age = 900 * 365 * DAY_US
    year_1000 = micros(datetime(1000, 2, 28, 23, 59, 59, 999_999, tzinfo=UTC))
    script = Script("timestamps").at(year_1000).open(max_age_us=age)
    for moment_us in (
        year_1000,
        -1,
        -1_500_001,
        0,
        NOW + 123_457,
        micros(datetime(2300, 7, 1, 1, 2, 3, 999_999, tzinfo=UTC)),
    ):
        script.at(moment_us).append(
            request("accepted"), count("usage_loop_daily", "action", "")
        )
    script.query().close().dump()
    script.at(micros(datetime(9999, 12, 30, 0, 0, 0, 1, tzinfo=UTC)))
    script.open(max_age_us=age).append(request("accepted"))
    script.at(micros(datetime(9999, 12, 31, 23, 59, 59, 999_999, tzinfo=UTC)))
    script.append(request("queued")).query().close().attempt()
    return script.dump()


def legacy(name: str, *events: Step) -> Script:
    script = Script(name).open()
    for spec in events:
        script.append(spec)
    return script.close()


def migrated(script: Script) -> Script:
    script.dump().at(NOW + DAY_US).open().query().step("health")
    script.append(
        request("terminal", outcome="succeeded", usage={"tab": "t2"}), *EVERY_COUNT
    )
    return script.reports(2).close().dump()


DETECTION_DROPS: Final = tuple(
    f"ALTER TABLE journal_events DROP COLUMN {name}"
    for name in (
        *(name for name, _ in _CHALLENGE_COLUMNS),
        *(name for name, _ in _DETECTION_COLUMNS),
    )
)
DETECTION_TABLES: Final = (
    "DROP TABLE page_load_daily",
    "DROP TABLE launch_configurations",
)
PACING_TABLES: Final = ("DROP TABLE site_breaker", "DROP TABLE pacing_wait_daily")
CHALLENGE_DROP: Final = "ALTER TABLE journal_events DROP COLUMN challenge_outcome"


def migrations() -> tuple[Script, ...]:
    v4 = legacy(
        "migrate-v4", request("accepted"), request("terminal", outcome="succeeded")
    )
    v4.downgrade(
        PRE_DETECTION_SCHEMA_VERSION,
        *drop_usage_schema(),
        *DETECTION_DROPS,
        *DETECTION_TABLES,
        *PACING_TABLES,
    )
    v5 = legacy("migrate-v5", matched("example.com", "challenge", http_status=403))
    v5.downgrade(
        DETECTION_SCHEMA_VERSION,
        *drop_usage_schema({1: "example.com"}),
        CHALLENGE_DROP,
        *PACING_TABLES,
    )
    v6 = legacy("migrate-v6", matched("example.com", "challenge", http_status=403))
    v6.downgrade(
        PACING_SCHEMA_VERSION,
        *drop_usage_schema({1: "example.com"}),
        CHALLENGE_DROP,
    )
    workspace = context()
    rotated = event("credential", SYSTEM, action="rotated", outcome="succeeded")
    ownership = event("ownership", workspace, kind="tab_opened")
    v7 = legacy(
        "migrate-v7",
        request("accepted"),
        rotated,
        ownership,
        ownership,
        ownership,
        ownership,
        event("handoff", workspace, phase="started"),
        request("accepted"),
        rotated,
        request("terminal", "page.read", outcome="succeeded"),
        ownership,
    )
    v7.downgrade(
        CHALLENGE_SCHEMA_VERSION,
        *drop_usage_schema(),
        *(
            f"UPDATE journal_events SET {assignment} WHERE sequence = {sequence}"
            for sequence, assignment in (
                (2, "scope_kind = 'administrator', workspace_id = NULL"),
                (3, "event_type = 'ownership.tab_claimed'"),
                (4, "event_type = 'ownership.tab_released'"),
                (5, "event_type = 'ownership.unowned_tab_opened'"),
                (6, "event_type = 'ownership.unowned_tab_closed'"),
                (7, "event_type = 'takeover.started', state_domain = 'takeover'"),
                (8, "operation = 'admin.status'"),
            )
        ),
    )
    v8 = legacy("migrate-v8", load("example.com", launch_config=HEADED), launch())
    v8.downgrade(SELF_MANAGED_SCHEMA_VERSION, *drop_usage_schema({1: "example.com"}))
    v9 = legacy("migrate-v9", launch())
    v9.sql(
        "DROP TABLE launch_configurations",
        "CREATE TABLE launch_configurations (\n"
        "            config_id TEXT PRIMARY KEY,\n"
        "            browser_mode TEXT NOT NULL,\n"
        "            browser_build TEXT NOT NULL,\n"
        "            addons TEXT NOT NULL,\n"
        "            identity_digest TEXT NOT NULL,\n"
        "            first_seen_us INTEGER NOT NULL\n"
        "        )",
        "INSERT INTO launch_configurations VALUES "
        f"('{HEADED}', 'headed', 'build-1', 'a@1', '{DIGEST}', 1700000000000000)",
        f"UPDATE journal_metadata SET schema_version = {USAGE_SCHEMA_VERSION} "
        "WHERE singleton = 1",
    )
    v10 = legacy(
        "migrate-v10",
        launch(),
        matched("example.com", "challenge", http_status=403),
        load("other.org", launch_config=HEADED),
        request("terminal", "page.open", outcome="succeeded", usage={"tab": "t1"}),
    )
    v10.downgrade(
        CONSUMER_SCHEMA_VERSION,
        *restore_site_column({2: "example.com", 3: "bücher.example"}),
    )
    return tuple(migrated(script) for script in (v4, v5, v6, v7, v8, v9, v10))


def refused_schemas() -> Script:
    script = legacy(
        "refused-schemas",
        event(
            "browser",
            SYSTEM,
            phase="failed",
            outcome="failed",
            error_code="browser_crashed",
        ),
        event("credential", SYSTEM, action="rotated", outcome="failed"),
    )
    version = "UPDATE journal_metadata SET schema_version = {} WHERE singleton = 1"
    for statements in (
        (version.format(99),),
        (version.format(3),),
        (
            "DROP TRIGGER journal_events_immutable",
            "ALTER TABLE journal_events DROP COLUMN artifact_id",
            TRIGGER,
            version.format(2),
        ),
        (version.format(PRE_DETECTION_SCHEMA_VERSION),),
        (version.format(SELF_MANAGED_SCHEMA_VERSION),),
        (version.format(USAGE_SCHEMA_VERSION),),
        (version.format(CONSUMER_SCHEMA_VERSION),),
        (version.format(DETECTION_SCHEMA_VERSION),),
    ):
        script.sql(*statements).attempt().dump()
    return script


def storage() -> Script:
    paths = [
        DIRECTORY,
        DATABASE,
        f"{DATABASE}-wal",
        f"{DATABASE}-shm",
        f"{DATABASE}-journal",
    ]
    script = Script("storage").open().step("modes", paths=paths)
    script.append(request("accepted")).close().step("modes", paths=paths)
    for path, mode in (
        (DIRECTORY, "755"),
        (DIRECTORY, "500"),
        (DATABASE, "644"),
        (DATABASE, "400"),
    ):
        script.step("chmod", path=path, mode=mode).attempt().step("modes", paths=paths)
        script.step("chmod", path=path, mode="700" if path == DIRECTORY else "600")
    for sidecar in paths[2:]:
        script.step("write_file", path=sidecar, hex=b"unsafe".hex(), mode="644")
        script.attempt().step("remove", path=sidecar)
    script.step("remove", path=DATABASE)
    script.step(
        "write_file", path="target.sqlite3", hex=b"not a database".hex(), mode="600"
    )
    script.step("symlink", path=DATABASE, target="target.sqlite3").attempt()
    script.step("remove", path=DATABASE)
    script.step("write_file", path=DATABASE, hex="", mode="600").attempt()
    corrupt = b"SQLite format 3\x00" + b"broken" * 20
    script.step("write_file", path=DATABASE, hex=corrupt.hex(), mode="600").attempt()
    script.step("remove", path=DATABASE).open().append(request("accepted")).close()
    script.sql("UPDATE journal_events SET event_type = 'request.queued'")
    script.sql("DELETE FROM journal_events").open().append(request("accepted")).close()
    script.sql(
        "DROP TRIGGER journal_events_immutable",
        "INSERT INTO journal_events (timestamp_us, event_type, broker_instance_id, "
        "trace_id, scope_kind, workspace_id, operation, record_bytes) "
        "SELECT timestamp_us, event_type, upper(replace(broker_instance_id, '-', '')), "
        "'{' || trace_id || '}', scope_kind, workspace_id, operation, "
        "record_bytes FROM journal_events",
        "INSERT INTO journal_events (timestamp_us, event_type, broker_instance_id, "
        "trace_id, scope_kind, workspace_id, operation, record_bytes) "
        "SELECT timestamp_us, event_type, 'urn:uuid:' || broker_instance_id, "
        "' 0x' || substr(replace(trace_id, '-', ''), 4), scope_kind, workspace_id, "
        "operation, record_bytes FROM journal_events WHERE sequence = 1",
        TRIGGER,
    )
    script.open().query().step("health").close()
    script.step("remove", path=DATABASE).open().append(request("accepted")).close()
    for tamper in (
        "event_type = 'unknown'",
        "event_type = 'request.bogus'",
        "operation = 'page.unknown'",
        "operation = 5",
        "outcome = 'succeeded'",
        "record_bytes = record_bytes + 1",
        "record_bytes = 5000",
        "timestamp_us = 1.5",
        "timestamp_us = '1'",
        "broker_instance_id = 'not-a-uuid'",
        "broker_instance_id = '-' || broker_instance_id",
        "trace_id = NULL",
        "scope_kind = 'system'",
        "workspace_id = ''",
        "browser_generation = -1",
        "browser_generation = 1.5",
        "browser_generation = X'01'",
        "workspace_id = X'00'",
        "state_domain = 'broker'",
        "queue_duration_us = 5",
    ):
        script.sql(
            "DROP TRIGGER journal_events_immutable",
            f"UPDATE journal_events SET {tamper} WHERE sequence = 1",
        )
        script.sql(TRIGGER).attempt()
        script.step("remove", path=DATABASE).open().append(request("accepted")).close()
    script.sql("DROP TRIGGER journal_events_immutable").attempt()
    script.sql(
        TRIGGER.replace("journal records are immutable", "x").replace(
            "BEFORE UPDATE", "AFTER UPDATE"
        )
    ).attempt()
    script.sql(
        "DROP TRIGGER journal_events_immutable", TRIGGER, "DROP TABLE pacing_wait_daily"
    ).attempt()
    script.sql("DROP TABLE journal_metadata").attempt()
    script.step("remove", path=DATABASE)
    script.step("remove", path=DIRECTORY)
    script.step("write_file", path=DIRECTORY, hex="", mode="600").attempt()
    return script


def failures() -> Script:
    script = Script("failures").open()
    script.append(request("accepted")).step("health")
    script.sql(
        "INSERT INTO journal_events (timestamp_us, event_type, broker_instance_id, "
        "scope_kind, workspace_id, record_bytes) "
        f"VALUES (0, 'unknown', '{BROKER}', 'workspace', '{WORKSPACE}', 100)"
    )
    script.query().step("health").query(OTHER_WORKSPACE)
    script.append(request("queued")).step("health").close().attempt()
    script.sql("DELETE FROM journal_events WHERE event_type = 'unknown'").open()
    script.sql(
        "INSERT INTO usage_command_daily VALUES "
        f"('2026-01-02', '{VERSION}', '{SKILL}', 'bogus', 'succeeded', '', 'first', 'no', 1)"
    )
    script.step("exportable_rollups", day="2026-01-02").step("health")
    script.step("save_breaker", site="example.com", level=0, reopens_at=1)
    script.step("health").close().open()
    script.step("record_pacing_wait", now=NOW, site="example.com", wait_ms=-1)
    script.step("health").close().open()
    script.sql("DROP TABLE usage_loop_daily")
    script.step("usage_report", now=NOW, days=1)
    script.append(request("accepted"), count("usage_loop_daily", "action", ""))
    script.step("health").step("exportable_rollups", day="2026-01-02")
    script.sql("DROP TABLE page_load_daily").step("page_load_report", now=NOW, days=1)
    script.append(load("example.com"))
    script.sql("DROP TABLE site_breaker").step("breaker_states")
    script.step("save_breaker", site="example.com", level=1, reopens_at=1)
    script.sql("DROP TABLE pacing_wait_daily")
    script.step("record_pacing_wait", now=NOW, site="example.com", wait_ms=1)
    script.query().step("health").close().attempt().dump()
    return script


def addon_comma() -> Script:
    script = Script("addon-comma").open()
    script.append(launch(addons=("a,b",))).append(launch(browser_build="b,c"))
    return script.query().close().attempt().dump()


def scripts() -> tuple[Script, ...]:
    return (
        Script("fresh-schema").open().close().dump(),
        every_event_kind(),
        refused_values(),
        queries(),
        retention(),
        pacing(),
        timestamps(),
        *migrations(),
        refused_schemas(),
        storage(),
        failures(),
        addon_comma(),
    )


def fixture_path(name: str) -> Path:
    return FIXTURES / f"{name}.json"


def recorded(script: Script) -> dict[str, Any]:
    steps = json.loads(json.dumps(script.steps))
    with tempfile.TemporaryDirectory() as temporary:
        results = run(steps, Path(temporary))
    return {"name": script.name, "steps": steps, "results": results}


def _decimal_digit_ranges() -> list[list[int]]:
    ranges: list[list[int]] = []
    for code in range(sys.maxunicode + 1):
        if re.fullmatch(r"\d", chr(code)) is None:
            continue
        if ranges and ranges[-1][1] == code - 1:
            ranges[-1][1] = code
        else:
            ranges.append([code, code])
    return ranges


def vocabulary() -> dict[str, Any]:
    return {
        "schema_versions": [
            PRE_DETECTION_SCHEMA_VERSION,
            DETECTION_SCHEMA_VERSION,
            PACING_SCHEMA_VERSION,
            CHALLENGE_SCHEMA_VERSION,
            SELF_MANAGED_SCHEMA_VERSION,
            USAGE_SCHEMA_VERSION,
            CONSUMER_SCHEMA_VERSION,
            SCHEMA_VERSION,
        ],
        "max_event_bytes": MAX_EVENT_BYTES,
        "max_query_records": MAX_QUERY_RECORDS,
        "max_report_days": MAX_REPORT_DAYS,
        "max_site_length": MAX_SITE_LENGTH,
        "operations": sorted(command.operation for command in REGISTRY),
        "error_codes": sorted(STABLE_ERROR_CODES),
        "recovery_tags": sorted(RECOVERY_ARGUMENTS),
        "command_kinds": [kind.value for kind in CommandKind],
        "rule_names": sorted(RULE_NAMES),
        "flag_names": sorted(FLAG_NAMES),
        "diagnostic_stages": [stage.value for stage in DiagnosticStage],
        "sanitized_causes": [cause.value for cause in SanitizedCause],
        "page_classes": [page_class.value for page_class in PageClass],
        "challenge_outcomes": [outcome.value for outcome in ChallengeOutcome],
        "browser_modes": [mode.value for mode in BrowserMode],
        "identity_fields": [field.value for field in IdentityField],
        "python_whitespace": [
            code for code in range(sys.maxunicode + 1) if chr(code).isspace()
        ],
        "decimal_digits": _decimal_digit_ranges(),
    }


def render(value: object, depth: int = 0) -> str:
    inner = "  " * (depth + 1)
    if isinstance(value, dict) and value:
        items = [
            f"{inner}{json.dumps(key)}: {render(item, depth + 1)}"
            for key, item in value.items()
        ]
        return "{\n" + ",\n".join(items) + "\n" + "  " * depth + "}"
    if isinstance(value, list) and any(
        isinstance(item, dict | list) and item for item in value
    ):
        items = [inner + render(item, depth + 1) for item in value]
        return "[\n" + ",\n".join(items) + "\n" + "  " * depth + "]"
    return json.dumps(value)


def main() -> None:
    for line in sys.stdin:
        request_line = json.loads(line)
        steps = json.loads(Path(request_line["fixture"]).read_text(encoding="utf-8"))[
            "steps"
        ]
        results = run(
            steps[request_line["start"] : request_line["stop"]],
            Path(request_line["root"]),
        )
        print(json.dumps(results), flush=True)


if __name__ == "__main__":
    main()
