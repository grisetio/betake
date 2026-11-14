from __future__ import annotations

import asyncio
import base64
import json
import os
import queue
import signal
import stat
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Mapping, Sequence
from contextlib import ExitStack
from pathlib import Path
from typing import Final, cast

from benchmark.switch import broker_main
from benchmark.switch.cli import exit_on_termination
from benchmark.switch.client import Client, Reply, first_ref, parse_reply
from benchmark.switch.handoff import (
    PASSWORD,
    TOTP_SECRET,
    TOTP_STEP,
    USER,
    HandoffResult,
    SignInServer,
    SignInSite,
    accepts_totp,
    handoff_findings,
    handoff_order,
    scripted_user,
    totp,
)
from benchmark.switch.measures import measure_findings
from benchmark.switch.soak import (
    Phase,
    Sample,
    Soak,
    SoakPlan,
    SoakRun,
    growth_mb_per_hour,
    main_browser_pid,
    soak_findings,
    summary,
)
from betake.browser_processes import ProcessRecord
from betake.challenges import ChallengeHandler
from betake.handoff import Handoff, HandoffServer
from tests.broker_test_support import FakeDriver
from tests.handoff_viewer_support import ScriptedViewer

A = "camoufox"
B = "firefox-patched"


class FakeClock:
    def __init__(self) -> None:
        self.time = 0.0

    def now(self) -> float:
        return self.time

    def sleep(self, seconds: float) -> None:
        self.time += max(0.0, seconds)


class FakeBroker:
    def __init__(self, clock: FakeClock) -> None:
        self.clock = clock
        self.tabs: dict[str, list[str]] = {}
        self.calls: list[tuple[str, tuple[str, ...]]] = []
        self.killed_at: float | None = None
        self.reclaim_after = 30 * 60.0
        self.last_used: dict[str, float] = {}
        self.reclaimed: set[str] = set()

    def runner(self, session: str):
        def run(
            command: Sequence[str], environment: Mapping[str, str], timeout: float
        ) -> tuple[int, str]:
            arguments = tuple(command[1:-1])
            self.calls.append((session, arguments))
            self.clock.time += 0.2
            if self.killed_at is not None and self.clock.time - self.killed_at < 3:
                return 1, json.dumps(
                    {"status": "failed", "error": {"code": "browser_unavailable"}}
                )
            if arguments[0] == "wait" and self.killed_at is None:
                self.killed_at = self.clock.time + 2
                return 1, json.dumps(
                    {"status": "failed", "error": {"code": "browser_crashed"}}
                )
            for name, used in list(self.last_used.items()):
                if name != session and self.clock.time - used > self.reclaim_after:
                    self.reclaimed.add(name)
            self.last_used[session] = self.clock.time
            result: dict[str, object] = {}
            if arguments[:2] == ("tab", "new"):
                tab = f"{session}-t{len(self.tabs.get(session, []))}"
                self.tabs.setdefault(session, []).append(tab)
                result = {"tab_id": tab}
            elif arguments[:2] == ("tab", "list"):
                result = {"tabs": self.tabs.get(session, [])}
                if session in self.reclaimed:
                    self.reclaimed.discard(session)
                    return 0, json.dumps(
                        {
                            "status": "succeeded",
                            "result": result,
                            "warnings": [{"code": "tabs_reclaimed"}],
                        }
                    )
            elif arguments[0] == "find":
                result = {"matches": [{"ref": "@e3", "name": "next"}]}
            return 0, json.dumps({"status": "succeeded", "result": result})

        return run


class SoakScheduleTests(unittest.TestCase):
    def run_soak(self) -> tuple[SoakRun, FakeBroker, list[bool]]:
        clock = FakeClock()
        broker = FakeBroker(clock)
        plan = SoakPlan(active_minutes=10, reclaim_minutes=32, idle_minutes=32)
        clients = [
            Client(
                Path("/bin/betake"),
                {},
                f"soak-{index}",
                runner=broker.runner(f"soak-{index}"),
                clock=clock.now,
            )
            for index in range(plan.sessions)
        ]
        kills: list[bool] = []

        def kill_browser() -> bool:
            kills.append(True)
            return True

        def sampler() -> tuple[float, int]:
            return 400.0 + clock.time / 60, 0 if clock.time > 60 * 60 else 6

        run = Soak(
            plan, B, "http://127.0.0.1:1", clients, sampler, kill_browser, clock
        )()
        return run, broker, kills

    def test_drives_every_session_then_lets_one_go_idle_for_the_reclaim(self) -> None:
        run, broker, _kills = self.run_soak()

        sessions = {session for session, _arguments in broker.calls}
        self.assertEqual({f"soak-{index}" for index in range(4)}, sessions)
        self.assertEqual(2, run.tabs_before_reclaim)
        self.assertEqual(2, run.tabs_after_reclaim)
        self.assertTrue(run.reclaim_warned)

    def test_samples_on_schedule_and_records_idle_and_recovery(self) -> None:
        run, _broker, kills = self.run_soak()

        phases = [sample.phase for sample in run.samples]
        self.assertEqual(Phase.ACTIVE, phases[0])
        self.assertIn(Phase.IDLE, phases)
        self.assertEqual(0, run.idle_processes)
        self.assertEqual([True], kills)
        self.assertEqual("browser_crashed", run.killed_code)
        self.assertTrue(run.recovered)
        self.assertGreater(run.recovery_seconds, 0)

    def test_the_summary_keeps_counts_and_timings_only(self) -> None:
        run, _broker, _kills = self.run_soak()

        record = summary(run)

        self.assertTrue(record["reclaimed"])
        self.assertTrue(record["idle_stopped"])
        self.assertTrue(record["recovered"])
        self.assertNotIn("http", json.dumps(record))

    def test_the_summary_keeps_each_commands_p95_per_phase(self) -> None:
        run, _broker, _kills = self.run_soak()

        by_command = summary(run)["p95_by_command"]

        assert isinstance(by_command, dict)
        self.assertIn("active:open", by_command)
        self.assertIn("recovery:tab", by_command)
        self.assertTrue(all(seconds >= 0 for seconds in by_command.values()))


class SoakFindingTests(unittest.TestCase):
    def healthy(self, **changes: object) -> dict[str, object]:
        record: dict[str, object] = {
            "reclaimed": True,
            "idle_stopped": True,
            "recovered": True,
            "leaked_processes": 0,
            "p95_drift": 1.0,
            "growth_mb_per_hour": 10.0,
            "errors": {},
        }
        return record | changes

    def test_equal_engines_raise_nothing(self) -> None:
        self.assertEqual([], soak_findings(self.healthy(), self.healthy()))

    def test_each_regression_has_its_own_key(self) -> None:
        found = soak_findings(
            self.healthy(),
            self.healthy(
                recovered=False,
                leaked_processes=2,
                p95_drift=1.6,
                growth_mb_per_hour=120.0,
                errors={"active:read:timeout": 3, "recovery:tab:browser_crashed": 9},
            ),
        )

        self.assertEqual(
            [
                "soak:recovered",
                "soak:leaked_processes",
                "soak:p95_drift",
                "soak:growth",
                "soak:errors",
            ],
            [finding.key for finding in found],
        )

    def test_errors_after_the_deliberate_kill_are_expected(self) -> None:
        found = soak_findings(
            self.healthy(),
            self.healthy(errors={"recovery:tab:browser_crashed": 4}),
        )
        self.assertEqual([], found)

    def test_growth_below_the_floor_is_not_flagged(self) -> None:
        found = soak_findings(
            self.healthy(growth_mb_per_hour=5.0),
            self.healthy(growth_mb_per_hour=40.0),
        )
        self.assertEqual([], found)

    def test_growth_is_the_slope_over_active_samples(self) -> None:
        samples = [
            Sample(Phase.ACTIVE, 0, 100, 4),
            Sample(Phase.ACTIVE, 30, 150, 4),
            Sample(Phase.RECLAIM, 60, 200, 4),
            Sample(Phase.IDLE, 90, 0, 0),
        ]
        self.assertAlmostEqual(100.0, growth_mb_per_hour(samples))

    def test_the_main_browser_is_the_root_of_the_browser_family(self) -> None:
        browser = Path("/opt/firefox")
        records = [
            ProcessRecord(10, 1, "", "python broker"),
            ProcessRecord(11, 10, "", "/opt/firefox/firefox -profile x"),
            ProcessRecord(12, 11, "", "/opt/firefox/plugin-container tab"),
            ProcessRecord(13, 11, "", "/opt/firefox/plugin-container gpu"),
            ProcessRecord(20, 1, "", "/opt/firefox/firefox other agent"),
        ]

        self.assertEqual(11, main_browser_pid(records, 10, browser))
        self.assertIsNone(main_browser_pid(records, 99, browser))


class ClientTests(unittest.TestCase):
    def test_reads_the_last_json_line_and_the_error_code(self) -> None:
        reply = parse_reply(
            ("read",),
            'noise\n{"status":"failed","error":{"code":"timeout"}}\n',
            1.5,
        )

        self.assertEqual(("failed", "timeout", 1.5), (reply.status, reply.code, 1.5))
        warned = parse_reply(
            ("tab", "list"),
            '{"status":"succeeded","result":{},"warnings":[{"code":"tabs_reclaimed"}]}',
            0.1,
        )
        self.assertEqual(("tabs_reclaimed",), warned.warnings)
        self.assertFalse(reply.ok)
        self.assertEqual("unreadable", parse_reply(("x",), "", 0).status)

    def test_finds_the_first_ref_anywhere_in_a_result(self) -> None:
        nested = Reply(
            ("find",), "succeeded", {"matches": [{"name": "a", "ref": "e7"}]}
        )
        self.assertEqual("@e7", first_ref(nested))
        self.assertIsNone(first_ref(Reply(("find",), "succeeded", {"matches": []})))

    def test_appends_json_and_the_session(self) -> None:
        seen: list[tuple[Sequence[str], Mapping[str, str]]] = []

        def runner(
            command: Sequence[str], environment: Mapping[str, str], timeout: float
        ) -> tuple[int, str]:
            seen.append((command, environment))
            return 0, '{"status":"succeeded","result":{}}'

        Client(Path("/x/betake"), {"A": "1"}, "s1", runner=runner)("tab", "list")

        self.assertEqual(["/x/betake", "tab", "list", "--json"], list(seen[0][0]))
        self.assertEqual("s1", seen[0][1]["BETAKE_SESSION"])


class TerminationTests(unittest.TestCase):
    def test_termination_unwinds_so_brokers_close(self) -> None:
        previous = signal.getsignal(signal.SIGTERM)
        closed: list[bool] = []
        try:
            signal.signal(signal.SIGTERM, exit_on_termination)
            with self.assertRaises(SystemExit) as raised:
                try:
                    os.kill(os.getpid(), signal.SIGTERM)
                    time.sleep(1)
                finally:
                    closed.append(True)
        finally:
            signal.signal(signal.SIGTERM, previous)

        self.assertEqual([True], closed)
        self.assertEqual(128 + signal.SIGTERM, raised.exception.code)


class BrokerMainTests(unittest.TestCase):
    def test_records_each_admitted_handoff_in_a_private_file(self) -> None:
        admit = HandoffServer.admit
        with tempfile.TemporaryDirectory() as directory, ExitStack() as stack:
            path = Path(directory) / "notice" / "handoff.json"
            viewer = Path(directory) / "viewer" / "handoff-url.json"
            path.parent.mkdir()
            viewer.parent.mkdir()
            broker_main.patched(stack, path, strict=False, viewer_file=viewer)
            server = HandoffServer(FakeDriver())

            async def admitted() -> str:
                try:
                    return await server.admit(Handoff("tab-1", "example.test", "r"))
                finally:
                    await server.close()

            url = asyncio.run(admitted())

            self.assertEqual(
                {"count": 1, "site": "example.test"}, json.loads(path.read_text())
            )
            self.assertEqual({"url": url}, json.loads(viewer.read_text()))
            self.assertEqual(0o600, stat.S_IMODE(path.stat().st_mode))
        self.assertIs(admit, HandoffServer.admit)

    def test_strict_mode_never_clicks_a_challenge(self) -> None:
        original = ChallengeHandler._click
        with ExitStack() as stack:
            broker_main.patched(stack, None, strict=True)
            self.assertIs(broker_main.never_click, ChallengeHandler._click)
        self.assertIs(original, ChallengeHandler._click)

    def test_the_command_carries_only_the_requested_flags(self) -> None:
        self.assertEqual(
            ["-m", "benchmark.switch.broker_main"], broker_main.broker_command()[1:]
        )
        self.assertEqual(
            ["--handoff-file", "/h", "--strict-challenges"],
            broker_main.broker_command(Path("/h"), strict=True)[3:],
        )


def rfc6238_secret() -> str:
    return base64.b32encode(b"12345678901234567890").decode()


TYPING_SECONDS: Final = 0.3


class SerialViewer:
    def __init__(self, site: SignInSite) -> None:
        self.site = site
        self.inputs: queue.Queue[dict[str, object]] = queue.Queue()
        self.downs = 0
        threading.Thread(target=self.apply, daemon=True).start()

    def send(self, payload: dict[str, object]) -> None:
        self.inputs.put(payload)

    def report(self, value: str) -> None:
        with self.site.lock:
            self.site.events.append((time.monotonic(), value))

    def apply(self) -> None:
        while True:
            payload = self.inputs.get()
            if payload["type"] == "text":
                time.sleep(TYPING_SECONDS)
                self.report(f"filled:{len(str(payload['text']))}:")
            elif payload["type"] == "down":
                self.downs += 1
                self.report("down:true")
                if self.downs == 3:
                    self.report("ready:code")
            elif payload == {"type": "keyup", "key": "Enter"}:
                self.report("ready:done")
                return


class HandoffTests(unittest.TestCase):
    def test_totp_matches_the_rfc_6238_vector(self) -> None:
        self.assertEqual("287082", totp(rfc6238_secret(), 59))
        self.assertEqual("081804", totp(rfc6238_secret(), 1111111109))

    def test_accepts_one_step_of_drift_and_no_more(self) -> None:
        now = 1_000_000.0
        self.assertTrue(accepts_totp(totp(TOTP_SECRET, now - TOTP_STEP), now))
        self.assertFalse(accepts_totp(totp(TOTP_SECRET, now - 3 * TOTP_STEP), now))

    def test_the_site_needs_the_password_then_a_valid_code(self) -> None:
        site = SignInSite(clock=lambda: 1_000_000.0)
        form = f"user={USER}&password=wrong".encode()
        self.assertEqual((303, "", "/sign-in"), site.handle("POST", "/sign-in", form))
        self.assertFalse(site.signed_in)
        good = urllib_form(user=USER, password=PASSWORD)
        self.assertEqual("/code", site.handle("POST", "/sign-in", good)[2])
        self.assertEqual(200, site.handle("POST", "/code", b"code=000000")[0])
        self.assertEqual(404, site.handle("GET", "/done", b"")[0])
        code = urllib_form(code=totp(TOTP_SECRET, 1_000_000.0))
        self.assertEqual("/done", site.handle("POST", "/code", code)[2])
        self.assertTrue(site.verified)
        self.assertEqual(2, site.rejected)

    def test_records_untrusted_events_reported_by_the_page(self) -> None:
        with SignInServer() as server:
            for value in ("down:true", "key:false"):
                urllib.request.urlopen(f"{server.base_url}/event?value={value}")
            with self.assertRaises(urllib.error.HTTPError):
                urllib.request.urlopen(f"{server.base_url}/done")
            page = urllib.request.urlopen(f"{server.base_url}/sign-in").read()

        self.assertIn(b"isTrusted", page)
        self.assertIn(b"keepalive:true", page)
        self.assertEqual(1, server.site.untrusted())
        self.assertIsNotNone(server.site.wait_for("down:", 0, timeout=0.1))

    def test_click_latency_excludes_typing_still_in_flight(self) -> None:
        site = SignInSite()

        run = scripted_user(cast("ScriptedViewer", SerialViewer(site)), site)

        self.assertEqual(4, len(run.latencies))
        self.assertLess(max(run.latencies), TYPING_SECONDS / 2)
        self.assertEqual([], run.missed)

    def test_every_wait_that_runs_out_is_named_in_the_record(self) -> None:
        class SilentViewer:
            def send(self, _message: object) -> None:
                pass

        run = scripted_user(
            cast("ScriptedViewer", SilentViewer()), SignInSite(), timeout=0.01
        )
        record = HandoffResult(
            A, 1, "done", True, 0.4, (), 10.0, 0, 0, 20.0, tuple(run.missed)
        ).record()

        self.assertEqual([], run.latencies)
        self.assertEqual(
            [
                "click:user",
                "type:user",
                "click:password",
                "type:password",
                "click:submit",
                "ready:code",
                "click:code",
                "type:code",
                "ready:done",
            ],
            record["missed_waits"],
        )

    def test_alternates_engines_abba(self) -> None:
        self.assertEqual(
            [(1, 0), (1, 1), (2, 1), (2, 0), (3, 0), (3, 1)], handoff_order(3)
        )

    def test_findings_flag_fewer_completions_and_slower_input(self) -> None:
        def result(engine: str, completed: bool, latency: float) -> dict[str, object]:
            return HandoffResult(
                engine, 1, "done", completed, 0.4, (latency,), 10.0, 0, 0, 20.0
            ).record()

        records = [result(A, True, 0.05) for _ in range(5)]
        same = records + [result(B, True, 0.05) for _ in range(5)]
        worse = records + [result(B, index > 0, 0.2) for index in range(5)]

        self.assertEqual([], handoff_findings(same, A, B))
        self.assertEqual(
            ["handoff:completed", "handoff:click_latency_median"],
            [finding.key for finding in handoff_findings(worse, A, B)],
        )


class MeasureTests(unittest.TestCase):
    def soak(self, engine: str, **changes: object) -> dict[str, object]:
        return {
            "measure": "soak",
            "engine": engine,
            "reclaimed": True,
            "idle_stopped": True,
            "recovered": True,
            "leaked_processes": 0,
            "p95_drift": 1.0,
            "growth_mb_per_hour": 0.0,
            "errors": {},
        } | changes

    def handoff(self, engine: str, completed: bool = True) -> dict[str, object]:
        return HandoffResult(
            engine, 1, "done", completed, 0.4, (0.05,), 10.0, 0, 0, 20.0
        ).record()

    def test_both_measures_are_required_on_both_engines(self) -> None:
        found = measure_findings([self.soak(A), self.handoff(A), self.handoff(B)])

        self.assertEqual(("soak:missing",), tuple(f.key for f in found.agentic))

    def test_failures_go_to_gate_three_and_slowdowns_to_gate_four(self) -> None:
        found = measure_findings(
            [
                self.soak(A),
                self.soak(B, recovered=False, p95_drift=2.0),
                self.handoff(A),
                self.handoff(B, completed=False),
            ]
        )

        self.assertEqual(
            ["soak:recovered", "handoff:completed"],
            [finding.key for finding in found.agentic],
        )
        self.assertEqual(["soak:p95_drift"], [f.key for f in found.efficiency])

    def test_the_latest_soak_per_engine_counts(self) -> None:
        found = measure_findings(
            [
                self.soak(A),
                self.soak(B, recovered=False),
                self.soak(B),
                self.handoff(A),
                self.handoff(B),
            ]
        )
        self.assertEqual((), found.agentic)


def urllib_form(**fields: str) -> bytes:
    return urllib.parse.urlencode(fields).encode()


if __name__ == "__main__":
    unittest.main()
