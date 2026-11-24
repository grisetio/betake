from __future__ import annotations

import asyncio
import concurrent.futures
import dataclasses
import io
import tempfile
import threading
import unittest
from collections.abc import Mapping
from datetime import UTC, date, datetime, timedelta
from pathlib import Path
from typing import cast
from unittest import mock

from betake.broker import _EncodedTerminal
from betake.cli import main
from betake.client import ClientResult
from betake.firefox_driver import (
    APPLICATION_INI_IN_APP,
    EXECUTABLE_IN_APP,
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    find_app,
    read_release,
)
from betake.firefox_releases import FirefoxVersion, ReleaseLine, UpstreamRelease
from betake.launch_failures import LaunchCheckError, LaunchFailureCause
from betake.protocol import encode_frame
from betake.protocol.framing import FrameTooLargeError
from betake.security_hold import (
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

RUNNING = "159.0"
SECOND_SESSION = "session-second"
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


def write_exploited(
    data_dir: Path,
    checked_at: datetime,
    *,
    version: str = "159.0.1",
    exploited: tuple[str, ...] = ("CVE-2026-0001",),
) -> None:
    write_releases(
        data_dir,
        watched(RUNNING, CURRENT),
        watched(version, NEXT, AdvisoryVerdict.EXPLOITED, exploited=exploited),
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


class _SecurityWarningTestCase(_SupervisionTestCase):
    def setUp(self) -> None:
        self._directory = tempfile.TemporaryDirectory()
        self.addCleanup(self._directory.cleanup)
        self.root = Path(self._directory.name)
        self.data_dir = self.root / "data"
        self.wall = _WallClock(NEXT_AT + timedelta(hours=2))

    def hold(self, version: str = RUNNING) -> SecurityHold:
        return SecurityHold(watch_state_path(self.data_dir), version, ReleaseLine.RAPID)

    def watched_broker(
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

    def assert_warned(
        self,
        response: Mapping[str, object],
        reason: str,
        *,
        newest: str = "159.0.1",
        running: str = RUNNING,
    ) -> None:
        self.assertEqual("succeeded", response["status"], response)
        self.assertEqual(
            [
                {
                    "code": "security_update_pending",
                    "detail": (
                        f"a security update to Firefox {newest} is pending "
                        f"(running {running}) because {reason}; "
                        "betake security status shows it"
                    ),
                }
            ],
            response.get("warnings"),
        )

    def security_status(self) -> dict[str, object]:
        response = self.request(self.root, FIRST_SESSION, "security.status")
        return cast("dict[str, object]", response["result"])


class WarningBrowsingTests(_SecurityWarningTestCase):
    def test_an_exploited_flaw_warns_once_per_session_and_keeps_browsing(self) -> None:
        driver = _FailingDriver()
        write_exploited(self.data_dir, self.wall.now)
        with self.watched_broker(driver):
            first = self.request(self.root, FIRST_SESSION, "tab.list")
            opened = self.request(
                self.root, FIRST_SESSION, "tab.new", {"url": "https://example.org/"}
            )
            title = self.request(self.root, FIRST_SESSION, "page.get_title")
            other_session = self.request(self.root, SECOND_SESSION, "tab.list")
            state = self.status()
            stops_while_open = list(driver.stop_calls)

        reason = "Mozilla reports a flaw it fixes as exploited in the wild"
        self.assert_warned(first, reason)
        self.assertEqual("succeeded", opened["status"], opened)
        self.assertNotIn("warnings", opened)
        self.assertEqual("succeeded", title["status"], title)
        self.assertNotIn("warnings", title)
        self.assert_warned(other_session, reason)
        self.assertEqual("running", state)
        self.assertEqual(1, len(driver.start_calls))
        self.assertEqual([], stops_while_open)

    def test_an_exploited_update_keeps_the_running_browser_and_tabs_open(self) -> None:
        driver = _FailingDriver()
        write_current(self.data_dir, self.wall.now)
        with self.watched_broker(driver):
            opened = self.request(
                self.root, FIRST_SESSION, "tab.new", {"url": "https://example.org/"}
            )
            write_exploited(self.data_dir, self.wall.now)
            warned = self.request(self.root, FIRST_SESSION, "tab.list")
            again = self.request(self.root, FIRST_SESSION, "tab.list")
            state = self.status()
            stops_while_open = list(driver.stop_calls)
            open_tabs = len(driver.tabs)

        self.assertEqual("succeeded", opened["status"], opened)
        self.assertNotIn("warnings", opened)
        self.assert_warned(
            warned, "Mozilla reports a flaw it fixes as exploited in the wild"
        )
        self.assertEqual("succeeded", again["status"], again)
        self.assertNotIn("warnings", again)
        self.assertEqual("running", state)
        self.assertEqual(1, len(driver.start_calls))
        self.assertEqual([], stops_while_open)
        self.assertEqual(1, open_tabs)

    def test_escalating_the_security_standing_warns_the_session_again(self) -> None:
        driver = _FailingDriver()
        self.wall.now = NEXT_AT + TOLERANCE
        write_behind(self.data_dir, self.wall.now)
        with self.watched_broker(driver):
            behind = self.request(self.root, FIRST_SESSION, "tab.list")
            write_exploited(self.data_dir, self.wall.now)
            exploited = self.request(self.root, FIRST_SESSION, "tab.list")
            write_exploited(
                self.data_dir,
                self.wall.now + timedelta(seconds=1),
                version="159.0.2",
            )
            newer = self.request(self.root, FIRST_SESSION, "tab.list")

        self.assert_warned(behind, "the running build has been behind for 7 days")
        self.assert_warned(
            exploited, "Mozilla reports a flaw it fixes as exploited in the wild"
        )
        self.assert_warned(
            newer,
            "Mozilla reports a flaw it fixes as exploited in the wild",
            newest="159.0.2",
        )

    def test_the_watchdog_keeps_an_idle_browser_running_past_seven_days(self) -> None:
        driver = _FailingDriver()
        clock = _ManualClock()
        self.wall.now = NEXT_AT + TOLERANCE - timedelta(seconds=1)
        write_behind(self.data_dir, self.wall.now)
        with self.watched_broker(driver, clock=clock) as running:
            running.launch_browser()
            self.advance(running, clock, 15.0)
            self.wait_until(lambda: driver.health_calls == 1)
            self.wall.now = NEXT_AT + TOLERANCE
            self.advance(running, clock, 30.0)
            self.wait_until(lambda: driver.health_calls == 2)
            state = self.status()
            warned = self.request(self.root, FIRST_SESSION, "tab.list")
            stops_while_open = list(driver.stop_calls)

        self.assertEqual("running", state)
        self.assert_warned(warned, "the running build has been behind for 7 days")
        self.assertEqual(2, driver.health_calls)
        self.assertEqual([], stops_while_open)

    def test_a_failed_browser_recovers_while_a_security_update_is_pending(self) -> None:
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
            self.wait_until(lambda: self.status() == "running")
            state = self.status()

        self.assertEqual("failed", failed)
        self.assertEqual("running", state)
        self.assertEqual(1, len(driver.recover_calls))
        self.assertEqual(1, len(driver.start_calls))

    def test_an_unknown_state_reports_unknown_and_keeps_browsing(self) -> None:
        driver = _FailingDriver()
        with self.watched_broker(driver):
            listed = self.request(self.root, FIRST_SESSION, "tab.list")
            status = self.security_status()

        self.assertEqual("succeeded", listed["status"], listed)
        self.assertNotIn("warnings", listed)
        self.assertEqual(["watch_state"], status["unknown"])
        self.assertFalse(status["warning"])
        self.assertEqual(1, len(driver.start_calls))

    def test_a_failed_response_write_does_not_consume_the_warning(self) -> None:
        driver = _FailingDriver()
        write_exploited(self.data_dir, self.wall.now)
        with self.watched_broker(driver) as running:
            original_send = running.broker._send_terminal
            failed_once = False

            async def flaky_send(
                writer: asyncio.StreamWriter,
                recorded: _EncodedTerminal,
                *,
                include_debug: bool,
                workspace_id: str | None,
            ) -> None:
                nonlocal failed_once
                if not failed_once:
                    failed_once = True
                    with (
                        mock.patch.object(writer, "write"),
                        mock.patch.object(
                            writer,
                            "drain",
                            side_effect=ConnectionResetError("peer reset during drain"),
                        ),
                    ):
                        await original_send(
                            writer,
                            recorded,
                            include_debug=include_debug,
                            workspace_id=workspace_id,
                        )
                await original_send(
                    writer,
                    recorded,
                    include_debug=include_debug,
                    workspace_id=workspace_id,
                )

            with mock.patch.object(
                running.broker, "_send_terminal", side_effect=flaky_send
            ):
                with self.assertRaises((OSError, RuntimeError)):
                    self.request(self.root, FIRST_SESSION, "tab.list")
                recovered = self.request(self.root, FIRST_SESSION, "tab.list")
                following = self.request(self.root, FIRST_SESSION, "tab.list")

        self.assert_warned(
            recovered, "Mozilla reports a flaw it fixes as exploited in the wild"
        )
        self.assertEqual("succeeded", following["status"], following)
        self.assertNotIn("warnings", following)

    def test_a_frame_size_failure_does_not_leak_a_cleared_warning_onto_status(
        self,
    ) -> None:
        driver = _FailingDriver()
        write_exploited(self.data_dir, self.wall.now)
        with self.watched_broker(driver):
            oversize_once = True

            def fail_first_result(message: Mapping[str, object]) -> bytes:
                nonlocal oversize_once
                if (
                    oversize_once
                    and message.get("type") == "result"
                    and message.get("status") == "succeeded"
                ):
                    oversize_once = False
                    raise FrameTooLargeError("simulated oversize result")
                return encode_frame(message)

            with mock.patch(
                "betake.broker.encode_frame", side_effect=fail_first_result
            ):
                failed = self.request(self.root, FIRST_SESSION, "tab.list")
            pending_status = self.request(self.root, FIRST_SESSION, "security.status")
            write_current(self.data_dir, self.wall.now + timedelta(seconds=1))
            cleared_status = self.request(self.root, FIRST_SESSION, "security.status")
            next_list = self.request(self.root, FIRST_SESSION, "tab.list")

        self.assertEqual("output_too_large", self.error_code(failed))
        self.assertEqual("succeeded", pending_status["status"], pending_status)
        self.assertNotIn("warnings", pending_status)
        self.assertTrue(cast("dict[str, object]", pending_status["result"])["warning"])
        self.assertEqual("succeeded", cleared_status["status"], cleared_status)
        self.assertNotIn("warnings", cleared_status)
        self.assertFalse(cast("dict[str, object]", cleared_status["result"])["warning"])
        self.assertEqual("succeeded", next_list["status"], next_list)
        self.assertNotIn("warnings", next_list)

    def test_another_session_seeing_a_clear_resets_delivery_for_all_sessions(
        self,
    ) -> None:
        driver = _FailingDriver()
        write_exploited(self.data_dir, self.wall.now)
        with self.watched_broker(driver):
            first = self.request(self.root, FIRST_SESSION, "tab.list")
            write_current(self.data_dir, self.wall.now + timedelta(seconds=1))
            other_clear = self.request(self.root, SECOND_SESSION, "tab.list")
            write_exploited(self.data_dir, self.wall.now + timedelta(seconds=2))
            again = self.request(self.root, FIRST_SESSION, "tab.list")

        reason = "Mozilla reports a flaw it fixes as exploited in the wild"
        self.assert_warned(first, reason)
        self.assertEqual("succeeded", other_clear["status"], other_clear)
        self.assertNotIn("warnings", other_clear)
        self.assert_warned(again, reason)

    def test_reordering_cves_does_not_rewarn_but_adding_one_does(self) -> None:
        driver = _FailingDriver()
        write_exploited(
            self.data_dir,
            self.wall.now,
            exploited=("CVE-2026-0001", "CVE-2026-0002"),
        )
        with self.watched_broker(driver):
            first = self.request(self.root, FIRST_SESSION, "tab.list")
            write_exploited(
                self.data_dir,
                self.wall.now + timedelta(seconds=1),
                exploited=("CVE-2026-0002", "CVE-2026-0001"),
            )
            reordered = self.request(self.root, FIRST_SESSION, "tab.list")
            write_exploited(
                self.data_dir,
                self.wall.now + timedelta(seconds=2),
                exploited=("CVE-2026-0002", "CVE-2026-0001", "CVE-2026-0003"),
            )
            added = self.request(self.root, FIRST_SESSION, "tab.list")

        reason = "Mozilla reports a flaw it fixes as exploited in the wild"
        self.assert_warned(first, reason)
        self.assertEqual("succeeded", reordered["status"], reordered)
        self.assertNotIn("warnings", reordered)
        self.assert_warned(added, reason)

    def test_concurrent_requests_in_one_session_do_not_warn_twice(self) -> None:
        driver = _FailingDriver()
        write_exploited(self.data_dir, self.wall.now)
        with self.watched_broker(driver) as running:
            original_send = running.broker._send_terminal
            entered = threading.Event()
            release: asyncio.Event | None = None
            held_once = False

            async def hold_first_drain(
                writer: asyncio.StreamWriter,
                recorded: _EncodedTerminal,
                *,
                include_debug: bool,
                workspace_id: str | None,
            ) -> None:
                nonlocal held_once, release
                if not held_once:
                    held_once = True
                    gate = asyncio.Event()
                    release = gate
                    original_drain = writer.drain

                    async def paused_drain() -> None:
                        entered.set()
                        await gate.wait()
                        await original_drain()

                    with mock.patch.object(writer, "drain", side_effect=paused_drain):
                        await original_send(
                            writer,
                            recorded,
                            include_debug=include_debug,
                            workspace_id=workspace_id,
                        )
                    return
                await original_send(
                    writer,
                    recorded,
                    include_debug=include_debug,
                    workspace_id=workspace_id,
                )

            with (
                mock.patch.object(
                    running.broker, "_send_terminal", side_effect=hold_first_drain
                ),
                concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool,
            ):
                first_future = pool.submit(
                    self.request, self.root, FIRST_SESSION, "tab.list"
                )
                self.assertTrue(entered.wait(timeout=5.0))
                second = self.request(self.root, FIRST_SESSION, "tab.list")
                assert release is not None
                running.loop.call_soon_threadsafe(release.set)
                first = first_future.result(timeout=5.0)

        self.assert_warned(
            first, "Mozilla reports a flaw it fixes as exploited in the wild"
        )
        self.assertEqual("succeeded", second["status"], second)
        self.assertNotIn("warnings", second)

    def test_a_failing_newer_standing_claim_does_not_overwrite_an_in_flight_claim(
        self,
    ) -> None:
        driver = _FailingDriver()
        write_exploited(self.data_dir, self.wall.now)
        with self.watched_broker(driver) as running:
            original_send = running.broker._send_terminal
            entered = threading.Event()
            release: asyncio.Event | None = None
            calls = 0

            async def staged_send(
                writer: asyncio.StreamWriter,
                recorded: _EncodedTerminal,
                *,
                include_debug: bool,
                workspace_id: str | None,
            ) -> None:
                nonlocal calls, release
                calls += 1
                if calls == 1:
                    gate = asyncio.Event()
                    release = gate
                    original_drain = writer.drain

                    async def paused_drain() -> None:
                        entered.set()
                        await gate.wait()
                        await original_drain()

                    with mock.patch.object(writer, "drain", side_effect=paused_drain):
                        await original_send(
                            writer,
                            recorded,
                            include_debug=include_debug,
                            workspace_id=workspace_id,
                        )
                    return
                if calls == 2:
                    with (
                        mock.patch.object(writer, "write"),
                        mock.patch.object(
                            writer,
                            "drain",
                            side_effect=ConnectionResetError("peer reset during drain"),
                        ),
                    ):
                        await original_send(
                            writer,
                            recorded,
                            include_debug=include_debug,
                            workspace_id=workspace_id,
                        )
                    return
                await original_send(
                    writer,
                    recorded,
                    include_debug=include_debug,
                    workspace_id=workspace_id,
                )

            with (
                mock.patch.object(
                    running.broker, "_send_terminal", side_effect=staged_send
                ),
                concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool,
            ):
                first_future = pool.submit(
                    self.request, self.root, FIRST_SESSION, "tab.list"
                )
                self.assertTrue(entered.wait(timeout=5.0))
                write_exploited(
                    self.data_dir,
                    self.wall.now + timedelta(seconds=1),
                    version="159.0.2",
                )
                with self.assertRaises((OSError, RuntimeError)):
                    self.request(self.root, FIRST_SESSION, "tab.list")
                write_exploited(self.data_dir, self.wall.now + timedelta(seconds=2))
                third = self.request(self.root, FIRST_SESSION, "tab.list")
                assert release is not None
                running.loop.call_soon_threadsafe(release.set)
                first = first_future.result(timeout=5.0)

        self.assert_warned(
            first, "Mozilla reports a flaw it fixes as exploited in the wild"
        )
        self.assertEqual("succeeded", third["status"], third)
        self.assertNotIn("warnings", third)

    def test_idle_cleanup_on_a_busy_session_preserves_its_warning_claim(self) -> None:
        driver = _FailingDriver()
        write_exploited(self.data_dir, self.wall.now)
        with self.watched_broker(driver) as running:
            original_send = running.broker._send_terminal
            entered = threading.Event()
            release: asyncio.Event | None = None
            held_once = False

            async def hold_first_drain(
                writer: asyncio.StreamWriter,
                recorded: _EncodedTerminal,
                *,
                include_debug: bool,
                workspace_id: str | None,
            ) -> None:
                nonlocal held_once, release
                if not held_once:
                    held_once = True
                    gate = asyncio.Event()
                    release = gate
                    original_drain = writer.drain

                    async def paused_drain() -> None:
                        entered.set()
                        await gate.wait()
                        await original_drain()

                    with mock.patch.object(writer, "drain", side_effect=paused_drain):
                        await original_send(
                            writer,
                            recorded,
                            include_debug=include_debug,
                            workspace_id=workspace_id,
                        )
                    return
                await original_send(
                    writer,
                    recorded,
                    include_debug=include_debug,
                    workspace_id=workspace_id,
                )

            with (
                mock.patch.object(
                    running.broker, "_send_terminal", side_effect=hold_first_drain
                ),
                concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool,
            ):
                first_future = pool.submit(
                    self.request, self.root, FIRST_SESSION, "tab.list"
                )
                self.assertTrue(entered.wait(timeout=5.0))
                cleanup_done = threading.Event()

                def run_cleanup() -> None:
                    running.broker._drop_session_state(FIRST_SESSION)
                    cleanup_done.set()

                running.loop.call_soon_threadsafe(run_cleanup)
                self.assertTrue(cleanup_done.wait(timeout=5.0))
                second = self.request(self.root, FIRST_SESSION, "tab.list")
                assert release is not None
                running.loop.call_soon_threadsafe(release.set)
                first = first_future.result(timeout=5.0)

        self.assert_warned(
            first, "Mozilla reports a flaw it fixes as exploited in the wild"
        )
        self.assertEqual("succeeded", second["status"], second)
        self.assertNotIn("warnings", second)

    def test_a_same_id_retry_after_write_failure_and_clear_carries_no_warning(
        self,
    ) -> None:
        driver = _FailingDriver()
        write_exploited(self.data_dir, self.wall.now)
        with self.watched_broker(driver) as running:
            original_send = running.broker._send_terminal
            failed_once = False

            async def fail_first_send(
                writer: asyncio.StreamWriter,
                recorded: _EncodedTerminal,
                *,
                include_debug: bool,
                workspace_id: str | None,
            ) -> None:
                nonlocal failed_once
                if not failed_once:
                    failed_once = True
                    with (
                        mock.patch.object(writer, "write"),
                        mock.patch.object(
                            writer,
                            "drain",
                            side_effect=ConnectionResetError("peer reset during drain"),
                        ),
                    ):
                        await original_send(
                            writer,
                            recorded,
                            include_debug=include_debug,
                            workspace_id=workspace_id,
                        )
                await original_send(
                    writer,
                    recorded,
                    include_debug=include_debug,
                    workspace_id=workspace_id,
                )

            with (
                mock.patch.object(
                    running.broker, "_send_terminal", side_effect=fail_first_send
                ),
                self.assertRaises((OSError, RuntimeError)),
            ):
                self.request(
                    self.root,
                    FIRST_SESSION,
                    "tab.list",
                    request_id="retry-cleared-warning",
                )
            write_current(self.data_dir, self.wall.now + timedelta(seconds=1))
            status = self.security_status()
            retried = self.request(
                self.root,
                FIRST_SESSION,
                "tab.list",
                request_id="retry-cleared-warning",
            )

        self.assertFalse(status["warning"])
        self.assertEqual("succeeded", retried["status"], retried)
        self.assertNotIn("warnings", retried)

    def test_a_fitting_reply_succeeds_without_the_warning_when_adding_it_overflows(
        self,
    ) -> None:
        driver = _FailingDriver()
        write_exploited(self.data_dir, self.wall.now)
        with self.watched_broker(driver):
            reject_warning_once = True

            def tight_encode(message: Mapping[str, object]) -> bytes:
                nonlocal reject_warning_once
                if (
                    reject_warning_once
                    and message.get("type") == "result"
                    and message.get("warnings")
                ):
                    reject_warning_once = False
                    raise FrameTooLargeError("warning pushed frame over limit")
                return encode_frame(message)

            with mock.patch("betake.broker.encode_frame", side_effect=tight_encode):
                fitting = self.request(self.root, FIRST_SESSION, "tab.list")
            later = self.request(self.root, FIRST_SESSION, "tab.list")

        self.assertEqual("succeeded", fitting["status"], fitting)
        self.assertNotIn("warnings", fitting)
        self.assert_warned(
            later, "Mozilla reports a flaw it fixes as exploited in the wild"
        )


class SecurityStatusTests(_SecurityWarningTestCase):
    def test_status_reports_the_warning_and_the_versions_behind_it(self) -> None:
        driver = _FailingDriver()
        write_exploited(self.data_dir, self.wall.now)
        with self.watched_broker(driver):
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
                "warning": True,
                "warning_reason": "exploited_in_the_wild",
                "exploited": ["CVE-2026-0001"],
                "unknown": [],
                "checked_at": self.wall.now.isoformat(),
            },
            status,
        )
        self.assertEqual([], driver.start_calls)

    def test_a_broker_without_a_hold_reports_that_the_warning_does_not_apply(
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
            "warning": True,
            "warning_reason": "exploited_in_the_wild",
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
                    "warning: yes\n"
                    "warning_reason: exploited_in_the_wild\n"
                    "exploited: CVE-2026-0001\n"
                    "unknown: -\n"
                    "checked_at: unknown\n"
                ),
            ),
            (
                {"applies": False},
                "the security warning applies only to the patched Firefox engine\n",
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


class PromotionTests(_SecurityWarningTestCase):
    def test_promoting_the_patched_build_clears_the_warning(self) -> None:
        write_exploited(self.data_dir, self.wall.now)
        gated = firefox_config(self.root, make_firefox_app(self.root, "159.0.1"))
        warned_driver = _FailingDriver()
        with self.watched_broker(warned_driver):
            warned = self.request(self.root, FIRST_SESSION, "tab.list")

        promoted = patched_build_hold(gated, self.data_dir, ReleaseLine.RAPID)
        assert promoted is not None
        resumed_driver = _FailingDriver()
        with self.watched_broker(resumed_driver, hold=promoted):
            listed = self.request(self.root, FIRST_SESSION, "tab.list")
            status = self.security_status()

        self.assert_warned(
            warned, "Mozilla reports a flaw it fixes as exploited in the wild"
        )
        self.assertEqual(1, len(warned_driver.start_calls))
        self.assertEqual("succeeded", listed["status"], listed)
        self.assertNotIn("warnings", listed)
        self.assertEqual(1, len(resumed_driver.start_calls))
        self.assertEqual("159.0.1", status["running_version"])
        self.assertFalse(status["warning"])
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


class OnlyThePromotedBuildLaunchesTests(_SecurityWarningTestCase):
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

    def test_warning_and_clearing_keep_the_one_configured_driver(self) -> None:
        driver = _FailingDriver()
        write_current(self.data_dir, self.wall.now)
        with self.watched_broker(driver) as running:
            self.request(self.root, FIRST_SESSION, "tab.list")
            write_exploited(self.data_dir, self.wall.now)
            warned = self.request(self.root, FIRST_SESSION, "tab.list")
            write_current(self.data_dir, self.wall.now + timedelta(seconds=1))
            cleared = self.request(self.root, FIRST_SESSION, "tab.list")
            kept = running.broker._driver
            stops_while_open = list(driver.stop_calls)

        self.assertIs(driver, kept)
        self.assert_warned(
            warned, "Mozilla reports a flaw it fixes as exploited in the wild"
        )
        self.assertEqual("succeeded", cleared["status"], cleared)
        self.assertNotIn("warnings", cleared)
        self.assertEqual(1, len(driver.start_calls))
        self.assertEqual([], stops_while_open)


class OtherBuildTests(unittest.TestCase):
    def test_other_engines_carry_no_hold(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = firefox_config(
                root, make_firefox_app(root, RUNNING), FirefoxBuild.SIGNED
            )

            self.assertIsNone(
                patched_build_hold(config, root / "data", ReleaseLine.RAPID)
            )


if __name__ == "__main__":
    unittest.main()
