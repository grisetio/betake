from __future__ import annotations

import asyncio
import dataclasses
import io
import json
import tempfile
import unittest
from collections.abc import Mapping
from datetime import UTC, date, datetime, timedelta
from pathlib import Path
from typing import cast
from unittest import mock

from live_web.camoufox_driver import CamoufoxTransport
from live_web.cli import main
from live_web.client import ClientResult
from live_web.firefox_driver import (
    APPLICATION_INI_IN_APP,
    EXECUTABLE_IN_APP,
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    find_app,
    read_release,
)
from live_web.firefox_releases import FirefoxVersion, ReleaseLine, UpstreamRelease
from live_web.installation import InstallationPaths, create_production_broker
from live_web.launch_failures import LaunchCheckError, LaunchFailureCause
from live_web.security_hold import (
    TOLERANCE,
    AdvisoryVerdict,
    SecurityHold,
    WatchedRelease,
    WatchState,
    patched_build_hold,
    watch_state_path,
    write_watch_state,
)
from tests.broker_test_support import RunningBroker
from tests.test_browser_supervision import (
    BACKOFF,
    FIRST_SESSION,
    _FailingDriver,
    _ManualClock,
    _SupervisionTestCase,
)
from tests.test_camoufox_driver import VALID_IDENTITY, FakeTransport, make_browser_dir
from tests.test_installation import run_cli

RUNNING = "159.0"
BUILD_ID = "20261101031749"
CURRENT = date(2026, 10, 27)
NEXT = date(2026, 10, 30)
NEXT_AT = datetime(2026, 10, 30, tzinfo=UTC)


class _WallClock:
    def __init__(self, now: datetime) -> None:
        self.now = now

    def __call__(self) -> datetime:
        return self.now


def watched(
    version: str,
    published_on: date,
    verdict: AdvisoryVerdict = AdvisoryVerdict.NOT_EXPLOITED,
    exploited: tuple[str, ...] = (),
) -> WatchedRelease:
    return WatchedRelease(
        UpstreamRelease(FirefoxVersion.parse(version), published_on),
        verdict,
        advisory="mfsa2026-121",
        exploited=exploited,
    )


def write_releases(
    data_dir: Path, *releases: WatchedRelease, checked_at: datetime
) -> None:
    write_watch_state(
        watch_state_path(data_dir),
        WatchState(ReleaseLine.RAPID, releases, releases_checked_at=checked_at),
    )


def write_current(data_dir: Path, checked_at: datetime) -> None:
    write_releases(data_dir, watched(RUNNING, CURRENT), checked_at=checked_at)


def write_exploited(data_dir: Path, checked_at: datetime) -> None:
    write_releases(
        data_dir,
        watched(RUNNING, CURRENT),
        watched(
            "159.0.1", NEXT, AdvisoryVerdict.EXPLOITED, exploited=("CVE-2026-0001",)
        ),
        checked_at=checked_at,
    )


def write_behind(data_dir: Path, checked_at: datetime) -> None:
    write_releases(
        data_dir,
        watched(RUNNING, CURRENT),
        watched("159.0.1", NEXT),
        checked_at=checked_at,
    )


def make_firefox_app(root: Path, version: str) -> Path:
    browser_dir = root / f"firefox-{version}"
    app = browser_dir / "Firefox.app"
    (app / EXECUTABLE_IN_APP).parent.mkdir(parents=True)
    (app / EXECUTABLE_IN_APP).write_bytes(b"")
    (app / APPLICATION_INI_IN_APP).parent.mkdir(parents=True, exist_ok=True)
    (app / APPLICATION_INI_IN_APP).write_text(
        f"[App]\nVersion={version}\nBuildID={BUILD_ID}\n", encoding="utf-8"
    )
    return browser_dir


def firefox_config(
    root: Path, browser_dir: Path, build: FirefoxBuild = FirefoxBuild.PATCHED
) -> FirefoxDriverConfig:
    return FirefoxDriverConfig(
        profile_dir=root / "profile",
        browser_dir=browser_dir,
        build=build,
        release=read_release(find_app(browser_dir)),
        profile_authority_path=root / "profile-authority.json",
    )


class _PauseTestCase(_SupervisionTestCase):
    def setUp(self) -> None:
        self._directory = tempfile.TemporaryDirectory()
        self.addCleanup(self._directory.cleanup)
        self.root = Path(self._directory.name)
        self.data_dir = self.root / "data"
        self.wall = _WallClock(NEXT_AT + timedelta(hours=2))

    def hold(self, version: str = RUNNING) -> SecurityHold:
        return SecurityHold(watch_state_path(self.data_dir), version, ReleaseLine.RAPID)

    def paused_broker(
        self,
        driver: _FailingDriver,
        *,
        hold: SecurityHold | None = None,
        clock: _ManualClock | None = None,
    ) -> RunningBroker:
        self.broker(
            self.root,
            driver,
            supervision=BACKOFF,
            clock=clock,
            wall_clock=self.wall,
            security_hold=self.hold() if hold is None else hold,
        )
        return RunningBroker(self.built, start_browser=False)

    def security_stopped(self) -> bool:
        task = self.built._security_stop
        return task is not None and task.done() and self.status() == "stopped"

    def assert_paused(self, response: Mapping[str, object], reason: str) -> None:
        self.assertEqual("security_update_pending", self.error_code(response))
        self.assertEqual(
            "the browser is waiting for a security update to Firefox 159.0.1 "
            f"because {reason}; retry in about 60 minutes",
            self.error_detail(response),
        )

    def security_status(self) -> dict[str, object]:
        response = self.request(self.root, FIRST_SESSION, "security.status")
        return cast("dict[str, object]", response["result"])


class PausedBrowsingTests(_PauseTestCase):
    def test_an_exploited_flaw_fails_every_browsing_command_without_a_launch(
        self,
    ) -> None:
        driver = _FailingDriver()
        write_exploited(self.data_dir, self.wall.now)
        with self.paused_broker(driver) as running:
            responses = [
                self.request(self.root, FIRST_SESSION, operation, arguments)
                for operation, arguments in (
                    ("tab.list", {}),
                    ("tab.new", {"url": "https://example.org/"}),
                    ("page.get_title", {}),
                )
            ]
            with self.assertRaisesRegex(Exception, "security update"):
                running.launch_browser()
            state = self.status()

        for response in responses:
            self.assert_paused(
                response, "Mozilla reports a flaw it fixes as exploited in the wild"
            )
        self.assertEqual("stopped", state)
        self.assertEqual([], driver.start_calls)
        self.assertEqual([], driver.recover_calls)

    def test_a_pause_stops_the_running_browser_and_closes_its_tabs(self) -> None:
        driver = _FailingDriver()
        write_current(self.data_dir, self.wall.now)
        with self.paused_broker(driver) as running:
            opened = self.request(
                self.root, FIRST_SESSION, "tab.new", {"url": "https://example.org/"}
            )
            write_exploited(self.data_dir, self.wall.now)
            refused = self.request(self.root, FIRST_SESSION, "tab.list")
            self.wait_until(self.security_stopped)
            again = self.request(self.root, FIRST_SESSION, "tab.list")
            desired = running.broker._desired_running

        self.assertEqual("succeeded", opened["status"], opened)
        self.assertEqual("security_update_pending", self.error_code(refused))
        self.assertEqual("security_update_pending", self.error_code(again))
        self.assertEqual(1, len(driver.start_calls))
        self.assertEqual(1, len(driver.stop_calls))
        self.assertEqual({}, driver.tabs)
        self.assertFalse(desired)

    def test_the_watchdog_stops_an_idle_browser_at_exactly_seven_days(self) -> None:
        driver = _FailingDriver()
        clock = _ManualClock()
        self.wall.now = NEXT_AT + TOLERANCE - timedelta(seconds=1)
        write_behind(self.data_dir, self.wall.now)
        with self.paused_broker(driver, clock=clock) as running:
            running.launch_browser()
            self.advance(running, clock, 15.0)
            self.wait_until(lambda: driver.health_calls == 1)
            inside = self.status()
            self.wall.now = NEXT_AT + TOLERANCE
            self.advance(running, clock, 30.0)
            self.wait_until(self.security_stopped)
            refused = self.request(self.root, FIRST_SESSION, "tab.list")

        self.assertEqual("running", inside)
        self.assert_paused(refused, "the running build has been behind for 7 days")
        self.assertEqual(1, driver.health_calls)
        self.assertEqual(1, len(driver.stop_calls))
        self.assertEqual([], driver.recover_calls)

    def test_a_failed_browser_is_stopped_instead_of_recovered(self) -> None:
        driver = _FailingDriver()
        clock = _ManualClock()
        write_current(self.data_dir, self.wall.now)
        self.broker(
            self.root,
            driver,
            supervision=dataclasses.replace(BACKOFF, initial_delay=10.0),
            clock=clock,
            wall_clock=self.wall,
            security_hold=self.hold(),
        )
        with RunningBroker(self.built) as running:
            driver.title_failure = RuntimeError("private engine failure")
            driver.title_kills_browser = True
            self.request(self.root, FIRST_SESSION, "page.get_title")
            failed = self.status()
            write_exploited(self.data_dir, self.wall.now)
            self.advance(running, clock, 10.0)
            self.wait_until(self.security_stopped)
            self.advance(running, clock, 1000.0)
            state = self.status()

        self.assertEqual("failed", failed)
        self.assertEqual("stopped", state)
        self.assertEqual([], driver.recover_calls)
        self.assertEqual(1, len(driver.start_calls))

    def test_an_unknown_state_reports_unknown_and_keeps_browsing(self) -> None:
        driver = _FailingDriver()
        with self.paused_broker(driver):
            listed = self.request(self.root, FIRST_SESSION, "tab.list")
            status = self.security_status()

        self.assertEqual("succeeded", listed["status"], listed)
        self.assertEqual(["watch_state"], status["unknown"])
        self.assertFalse(status["paused"])
        self.assertEqual(1, len(driver.start_calls))


class SecurityStatusTests(_PauseTestCase):
    def test_status_reports_the_pause_and_the_versions_behind_it(self) -> None:
        driver = _FailingDriver()
        write_exploited(self.data_dir, self.wall.now)
        with self.paused_broker(driver):
            status = self.security_status()

        self.assertEqual(
            {
                "applies": True,
                "line": "rapid",
                "running_version": RUNNING,
                "newest_version": "159.0.1",
                "behind_since": NEXT_AT.isoformat(),
                "hours_behind": 2.0,
                "tolerance_hours_left": 166.0,
                "paused": True,
                "pause_reason": "exploited_in_the_wild",
                "exploited": ["CVE-2026-0001"],
                "unknown": [],
                "checked_at": self.wall.now.isoformat(),
            },
            status,
        )
        self.assertEqual([], driver.start_calls)

    def test_a_broker_without_a_hold_reports_that_the_pause_does_not_apply(
        self,
    ) -> None:
        driver = _FailingDriver()
        self.broker(self.root, driver, supervision=BACKOFF, wall_clock=self.wall)
        with RunningBroker(self.built, start_browser=False):
            status = self.security_status()

        self.assertEqual({"applies": False}, status)

    def test_the_cli_renders_each_status_field(self) -> None:
        status = {
            "applies": True,
            "line": "rapid",
            "running_version": RUNNING,
            "newest_version": "159.0.1",
            "behind_since": NEXT_AT.isoformat(),
            "hours_behind": 2.0,
            "tolerance_hours_left": 166.0,
            "paused": True,
            "pause_reason": "exploited_in_the_wild",
            "exploited": ["CVE-2026-0001"],
            "unknown": [],
            "checked_at": None,
        }
        for result, expected in (
            (
                status,
                (
                    "line: rapid\n"
                    "running_version: 159.0\n"
                    "newest_version: 159.0.1\n"
                    "behind_since: 2026-10-30T00:00:00+00:00\n"
                    "hours_behind: 2.0\n"
                    "tolerance_hours_left: 166.0\n"
                    "paused: yes\n"
                    "pause_reason: exploited_in_the_wild\n"
                    "exploited: CVE-2026-0001\n"
                    "unknown: -\n"
                    "checked_at: unknown\n"
                ),
            ),
            (
                {"applies": False},
                "the security pause applies only to the patched Firefox engine\n",
            ),
        ):
            with self.subTest(applies=result["applies"]):
                stdout = io.StringIO()
                code = main(
                    ["security", "status"],
                    dispatch=lambda _parsed, result=result: ClientResult(
                        "request-1", result
                    ),
                    stdout=stdout,
                    stderr=io.StringIO(),
                )

                self.assertEqual(0, code)
                self.assertEqual(expected, stdout.getvalue())


class PromotionTests(_PauseTestCase):
    def test_promoting_the_patched_build_resumes_browsing(self) -> None:
        write_exploited(self.data_dir, self.wall.now)
        gated = firefox_config(self.root, make_firefox_app(self.root, "159.0.1"))
        paused_driver = _FailingDriver()
        with self.paused_broker(paused_driver):
            refused = self.request(self.root, FIRST_SESSION, "tab.list")

        promoted = patched_build_hold(gated, self.data_dir, ReleaseLine.RAPID)
        assert promoted is not None
        resumed_driver = _FailingDriver()
        with self.paused_broker(resumed_driver, hold=promoted):
            listed = self.request(self.root, FIRST_SESSION, "tab.list")
            status = self.security_status()

        self.assertEqual("security_update_pending", self.error_code(refused))
        self.assertEqual([], paused_driver.start_calls)
        self.assertEqual("succeeded", listed["status"], listed)
        self.assertEqual(1, len(resumed_driver.start_calls))
        self.assertEqual("159.0.1", status["running_version"])
        self.assertFalse(status["paused"])
        self.assertIsNone(status["behind_since"])

    def test_the_hold_reads_the_running_version_from_the_builds_application_ini(
        self,
    ) -> None:
        config = firefox_config(self.root, make_firefox_app(self.root, "159.0"))

        hold = patched_build_hold(config, self.data_dir, ReleaseLine.ESR)

        assert hold is not None
        self.assertEqual(FirefoxVersion.parse("159.0"), hold.running)
        self.assertIs(ReleaseLine.ESR, hold.line)
        self.assertEqual(watch_state_path(self.data_dir), hold.state_path)


class OnlyThePromotedBuildLaunchesTests(_PauseTestCase):
    def test_the_driver_refuses_any_build_but_the_promoted_one_before_spawning(
        self,
    ) -> None:
        browser_dir = make_firefox_app(self.root, RUNNING)
        config = firefox_config(self.root, browser_dir)
        (find_app(browser_dir) / APPLICATION_INI_IN_APP).write_text(
            f"[App]\nVersion=159.0.1\nBuildID={BUILD_ID}\n", encoding="utf-8"
        )
        driver = FirefoxDriver(config)

        with (
            mock.patch(
                "asyncio.create_subprocess_exec",
                side_effect=AssertionError("a browser was spawned"),
            ) as spawn,
            self.assertRaises(LaunchCheckError) as refused,
        ):
            asyncio.run(driver.start())

        self.assertIs(
            LaunchFailureCause.BROWSER_VERSION_MISMATCH, refused.exception.cause
        )
        spawn.assert_not_called()

    def test_pausing_and_resuming_keep_the_one_configured_driver(self) -> None:
        driver = _FailingDriver()
        write_current(self.data_dir, self.wall.now)
        with self.paused_broker(driver) as running:
            self.request(self.root, FIRST_SESSION, "tab.list")
            write_exploited(self.data_dir, self.wall.now)
            self.request(self.root, FIRST_SESSION, "tab.list")
            self.wait_until(self.security_stopped)
            write_current(self.data_dir, self.wall.now + timedelta(seconds=1))
            resumed = self.request(self.root, FIRST_SESSION, "tab.list")
            kept = running.broker._driver

        self.assertIs(driver, kept)
        self.assertEqual("succeeded", resumed["status"], resumed)
        self.assertEqual(2, len(driver.start_calls))


class CamoufoxUnchangedTests(unittest.TestCase):
    def test_other_engines_carry_no_hold(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = firefox_config(
                root, make_firefox_app(root, RUNNING), FirefoxBuild.SIGNED
            )

            self.assertIsNone(
                patched_build_hold(config, root / "data", ReleaseLine.RAPID)
            )

    def test_camoufox_browses_while_an_exploited_release_is_on_record(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = InstallationPaths(
                data_dir=root / "data",
                runtime_dir=root / "runtime",
                browser_dir=make_browser_dir(root),
            )
            write_exploited(paths.data_dir, datetime.now(UTC))
            transport = FakeTransport()
            broker = create_production_broker(
                root / "broker.sock",
                paths,
                transport=cast("CamoufoxTransport", transport),
            )

            with (
                mock.patch(
                    "live_web.camoufox_driver._generate_identity",
                    return_value=VALID_IDENTITY,
                ),
                RunningBroker(broker, start_browser=False),
            ):
                listed = run_cli(root, ("tab", "list", "--json"))
                status = run_cli(root, ("security", "status", "--json"))

            self.assertIsNone(broker._security_hold)
            self.assertEqual(0, listed.returncode, listed.stdout + listed.stderr)
            self.assertEqual(1, len(transport.launches))
            self.assertEqual({"applies": False}, json.loads(status.stdout)["result"])


if __name__ == "__main__":
    unittest.main()
