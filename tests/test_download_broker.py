from __future__ import annotations

import asyncio
import json
import stat
import subprocess
import tempfile
import threading
import time
import unittest
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import cast

from betake.broker import Broker
from betake.deadlines import EventLoopClock
from betake.downloads import (
    DOWNLOAD_MAX_BYTES,
    MAX_PENDING_DOWNLOADS_PER_TAB,
    DownloadedFile,
    DownloadFailure,
)
from betake.driver import (
    LOADING_KEY,
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverRenderedText,
    DriverSnapshotDocument,
    DriverTab,
    DriverTextChunk,
    LoadState,
)
from betake.journal import SQLiteJournal
from betake.protocol.errors import WAIT_TIMEOUT
from betake.registry import DOWNLOAD_START_WAIT_MS
from betake.uploads import UploadFile
from tests.broker_client import (
    run_cli,
)
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    bytes_under,
    exported_logs,
)
from tests.test_modals import waitlist

SENTINEL = b"download-sentinel-4b9e21"
NAME = "statement-sentinel.csv"
LOADING_URL = "http://127.0.0.1:9/slow"
WRITING_SECONDS = 1.0
FILE_URL = "https://example.test/statement.csv"
PAGE_URL = "https://example.test/statements"
RACED_WAIT_S = 1.0


class ArrivalAtExpiry(EventLoopClock):
    def __init__(self) -> None:
        self.at_expiry: Callable[[], None] | None = None
        self.fired = False

    async def sleep_until(self, deadline: float) -> None:
        raced = self.at_expiry is not None and (
            abs(deadline - self.time() - RACED_WAIT_S) < RACED_WAIT_S / 2
        )
        await super().sleep_until(deadline)
        if raced and self.at_expiry is not None:
            at_expiry, self.at_expiry = self.at_expiry, None
            at_expiry()
            self.fired = True


class FetchDownloadDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.downloads_on_load: dict[str, list[DownloadedFile]] = {}
        self.downloads_on_read: dict[str, list[DownloadedFile]] = {}
        self.script_results = self.no_article
        self.rendered_text = DriverRenderedText((DriverTextChunk("Statements\n"),))
        self.writing = threading.Event()
        self.writing.set()

    async def take_downloads(
        self, tab_id: str, *, timeout_ms: int
    ) -> tuple[DownloadedFile, ...]:
        await asyncio.to_thread(self.writing.wait)
        return await super().take_downloads(tab_id, timeout_ms=timeout_ms)

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        self.navigation_calls.append((tab_id, url, wait_until))
        if url in self.downloads_on_load:
            self.pending_downloads[tab_id] = list(self.downloads_on_load[url])
            tab = DriverTab(tab_id, "about:blank", "")
        else:
            tab = DriverTab(tab_id, url, "Statements")
        self.tabs[tab_id] = tab
        return tab

    async def no_article(
        self, tab_id: str, script: str, argument: object | None
    ) -> object:
        url = self.tabs[tab_id].url
        if url in self.downloads_on_read:
            self.pending_downloads[tab_id] = list(self.downloads_on_read[url])
        return None


class BrokerDownloadTests(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)
        self.target = object()
        self.driver = FetchDownloadDriver()
        self.driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/statements",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "link", "Download statement", target=self.target
                    ),
                )
            ),
        )

    def tearDown(self) -> None:
        self._temporary.cleanup()

    @contextmanager
    def running(
        self,
        clock: EventLoopClock | None = None,
        driver: FakeDriver | None = None,
        wall_clock: Callable[[], datetime] | None = None,
    ) -> Iterator[None]:
        self.broker = Broker(
            self.root / "broker.sock",
            driver=self.driver if driver is None else driver,
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
            clock=clock,
            wall_clock=wall_clock,
        )
        with RunningBroker(self.broker) as running:
            self.loop = running.loop
            run_cli(self.root, ("snapshot", "-i"))
            yield

    def result(self, *arguments: str, session: str | None = None) -> dict[str, object]:
        completed = run_cli(self.root, (*arguments, "--json"), session=session)
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        return json.loads(completed.stdout)["result"]

    def start_late(self, tab_id: str, *downloads: DownloadedFile) -> None:
        async def start() -> None:
            self.driver.start_download(tab_id, *downloads)
            await asyncio.sleep(0)
            await asyncio.gather(*self.broker._late_download_tasks)

        asyncio.run_coroutine_threadsafe(start(), self.loop).result(5)

    def late(self, report: dict[str, object]) -> list[dict[str, object]]:
        return cast("list[dict[str, object]]", report.get("late_downloads", []))

    def pending(self, *downloads: DownloadedFile) -> None:
        self.driver.pending_downloads["tab-1"] = list(downloads)

    def test_a_click_stores_the_file_owner_only_and_reports_it(self) -> None:
        with self.running():
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            report = self.result("click", "@e1")

        (download,) = cast("list[dict[str, object]]", report["downloads"])
        path = Path(cast("str", download.pop("path")))
        self.assertEqual({"name": NAME, "type": "text/csv", "size": 24}, download)
        self.assertEqual(True, report["changed"])
        self.assertEqual(self.root / "downloads", path.parent)
        self.assertRegex(path.name, rf"\A[0-9a-f]{{32}}-{NAME}\Z")
        self.assertEqual(SENTINEL, path.read_bytes())
        self.assertEqual(0o600, stat.S_IMODE(path.lstat().st_mode))
        self.assertEqual(0o700, stat.S_IMODE(path.parent.lstat().st_mode))

    def test_neither_contents_nor_names_reach_the_journal(self) -> None:
        with self.running():
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            self.result("click", "@e1")
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            self.result("open", FILE_URL)
            self.driver.downloads_on_load[FILE_URL] = [
                DownloadedFile(NAME, "text/csv", SENTINEL)
            ]
            self.result("fetch", FILE_URL)

        journal = b"".join(
            path.read_bytes()
            for path in (self.root / "journal").rglob("*")
            if path.is_file()
        )
        self.assertNotIn(SENTINEL, journal)
        self.assertNotIn(NAME.encode(), journal)

    def test_downloaded_contents_and_names_appear_nowhere_but_the_downloads_dir(
        self,
    ) -> None:
        with self.running():
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            self.result("click", "@e1")
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            self.result("open", FILE_URL)
            self.driver.downloads_on_load[FILE_URL] = [
                DownloadedFile(NAME, "text/csv", SENTINEL)
            ]
            self.result("fetch", FILE_URL)
            self.start_late("tab-1", DownloadedFile(NAME, "text/csv", SENTINEL))
            self.result("read")
            exported = exported_logs(self.root)

        records = exported + bytes_under(
            self.root, excluding=(self.root / "downloads",)
        )
        self.assertIn(b"web.fetch", exported)
        self.assertEqual(4, len(list((self.root / "downloads").iterdir())))
        self.assertNotIn(SENTINEL, records)
        self.assertNotIn(NAME.encode(), records)

    def test_open_reports_the_download_beside_the_tab(self) -> None:
        with self.running():
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            shown = run_cli(self.root, ("open", "https://example.test/statement.csv"))

        self.assertEqual(0, shown.returncode, shown.stderr)
        lines = shown.stdout.splitlines()
        self.assertEqual("tab_id: tab-1", lines[0])
        self.assertRegex(
            lines[-1],
            rf'\Adownloaded: {self.root}/downloads/[0-9a-f]{{32}}-{NAME} "{NAME}" '
            r"text/csv 24 bytes\Z",
        )

    def test_fetch_reports_a_download_in_place_of_the_page_and_keeps_it(
        self,
    ) -> None:
        self.driver.downloads_on_load[FILE_URL] = [
            DownloadedFile(NAME, "text/csv", SENTINEL)
        ]
        with self.running():
            reads_before = len(self.driver.read_text_calls)
            (page,) = cast(
                "list[dict[str, object]]", self.result("fetch", FILE_URL)["pages"]
            )
            shown = run_cli(self.root, ("fetch", FILE_URL))

        (download,) = cast("list[dict[str, object]]", page.pop("downloads"))
        path = Path(cast("str", download.pop("path")))
        self.assertEqual({"url": FILE_URL}, page)
        self.assertEqual({"name": NAME, "type": "text/csv", "size": 24}, download)
        self.assertEqual(self.root / "downloads", path.parent)
        self.assertEqual(SENTINEL, path.read_bytes())
        self.assertEqual(0o600, stat.S_IMODE(path.lstat().st_mode))
        self.assertEqual(reads_before, len(self.driver.read_text_calls))
        self.assertEqual(0, shown.returncode, shown.stderr)
        self.assertRegex(
            shown.stdout,
            rf"\A== {FILE_URL}\n"
            rf'downloaded: {self.root}/downloads/[0-9a-f]{{32}}-{NAME} "{NAME}" '
            r"text/csv 24 bytes\n\Z",
        )
        self.assertEqual(2, len(list((self.root / "downloads").iterdir())))

    def test_fetch_reports_a_failed_download_without_a_file(self) -> None:
        self.driver.downloads_on_load[FILE_URL] = [
            DownloadedFile(
                "big.bin", "application/octet-stream", failure=DownloadFailure.TOO_LARGE
            )
        ]
        with self.running():
            shown = run_cli(self.root, ("fetch", FILE_URL))

        self.assertEqual(0, shown.returncode, shown.stderr)
        self.assertEqual(
            f"== {FILE_URL}\n"
            'download failed: "big.bin" application/octet-stream: '
            f"larger than {DOWNLOAD_MAX_BYTES // (1024 * 1024)} MiB; cancelled\n",
            shown.stdout,
        )
        self.assertEqual([], list((self.root / "downloads").iterdir()))

    def test_fetch_reports_a_download_the_page_starts_after_its_content(
        self,
    ) -> None:
        self.driver.downloads_on_read[PAGE_URL] = [
            DownloadedFile(NAME, "text/csv", SENTINEL)
        ]
        with self.running():
            (page,) = cast(
                "list[dict[str, object]]", self.result("fetch", PAGE_URL)["pages"]
            )
            (reused,) = cast(
                "list[dict[str, object]]", self.result("fetch", PAGE_URL)["pages"]
            )

        self.assertEqual("Statements", page["content"])
        (download,) = cast("list[dict[str, object]]", page["downloads"])
        self.assertEqual(SENTINEL, Path(cast("str", download["path"])).read_bytes())
        self.assertNotIn("downloads", reused)
        self.assertIn("loaded_seconds_ago", reused)

    def test_a_failed_download_is_reported_without_a_file(self) -> None:
        with self.running():
            self.pending(
                DownloadedFile(
                    "big.bin",
                    "application/octet-stream",
                    failure=DownloadFailure.TOO_LARGE,
                )
            )
            report = self.result("click", "@e1")

        self.assertEqual(
            [
                {
                    "name": "big.bin",
                    "type": "application/octet-stream",
                    "error": "too_large",
                }
            ],
            report["downloads"],
        )
        self.assertEqual([], list((self.root / "downloads").iterdir()))

    def test_a_download_is_unstored_when_storage_is_unavailable(self) -> None:
        (self.root / "downloads").write_bytes(b"")
        with self.running():
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            report = self.result("click", "@e1")

        self.assertEqual(
            [{"name": NAME, "type": "text/csv", "error": "unstored"}],
            report["downloads"],
        )

    def test_a_download_expires_a_day_after_it_was_stored_like_a_capture(
        self,
    ) -> None:
        stored_at = datetime(2026, 1, 1, tzinfo=UTC)
        wall = [stored_at]

        def stored(name: str) -> Path:
            self.pending(DownloadedFile(name, "text/csv", SENTINEL))
            (download,) = cast(
                "list[dict[str, object]]", self.result("click", "@e1")["downloads"]
            )
            return Path(cast("str", download["path"]))

        with self.running(wall_clock=lambda: wall[0]):
            older = stored(NAME)
            wall[0] = stored_at + timedelta(hours=1)
            younger = stored("younger.csv")
            wall[0] = stored_at + timedelta(hours=24) - timedelta(seconds=1)
            self.result("tab", "list")
            kept_until_a_day = older.exists()
            wall[0] = stored_at + timedelta(hours=24)
            self.result("tab", "list")

        self.assertTrue(kept_until_a_day)
        self.assertFalse(older.exists())
        self.assertTrue(younger.exists())

    def test_a_downloaded_file_cannot_be_uploaded_back_out(self) -> None:
        with self.running():
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            report = self.result("click", "@e1")
            (download,) = cast("list[dict[str, object]]", report["downloads"])
            refused = run_cli(self.root, ("upload", "@e1", str(download["path"])))

        self.assertEqual(1, refused.returncode)
        self.assertIn("sensitive_input", refused.stderr)

    def test_a_download_the_agent_copied_somewhere_of_its_own_can_be_uploaded(
        self,
    ) -> None:
        with self.running():
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            report = self.result("click", "@e1")
            (download,) = cast("list[dict[str, object]]", report["downloads"])
            copy = self.root / "mine" / NAME
            copy.parent.mkdir()
            copy.write_bytes(Path(cast("str", download["path"])).read_bytes())
            uploaded = run_cli(self.root, ("upload", "@e1", str(copy)))

        self.assertEqual(0, uploaded.returncode, uploaded.stdout + uploaded.stderr)
        self.assertEqual(
            [("upload", "tab-1", self.target, UploadFile(NAME, SENTINEL))],
            [call for call in self.driver.action_calls if call[0] == "upload"],
        )

    def test_the_wait_for_downloads_takes_at_most_half_the_time_left(self) -> None:
        with self.running():
            self.result("click", "@e1", "--timeout", "8s")

        ((tab_id, timeout_ms),) = self.driver.download_waits
        self.assertEqual("tab-1", tab_id)
        self.assertTrue(3000 < timeout_ms <= 4000, timeout_ms)

    def test_a_download_starting_while_the_click_waits_is_the_clicks_own(
        self,
    ) -> None:
        with self.running():
            self.driver.downloads_starting["tab-1"] = [
                DownloadedFile(NAME, "text/csv", SENTINEL)
            ]
            clicked = self.result("click", "@e1")
            next_click = self.result("click", "@e1")

        (download,) = cast("list[dict[str, object]]", clicked["downloads"])
        self.assertEqual(SENTINEL, Path(cast("str", download["path"])).read_bytes())
        self.assertEqual(True, clicked["changed"])
        self.assertNotIn("late_downloads", clicked)
        self.assertNotIn("downloads", next_click)
        self.assertNotIn("late_downloads", next_click)

    def test_the_wait_for_a_download_to_start_is_bounded_and_measured_from_the_action(
        self,
    ) -> None:
        with self.running():
            self.result("click", "@e1", "--timeout", "60s")
            self.result("click", "@e1", "--timeout", "6s")

        (_, since_long, wait_long), (_, since_short, wait_short) = (
            self.driver.download_start_waits
        )
        self.assertEqual(DOWNLOAD_START_WAIT_MS, wait_long)
        self.assertTrue(1500 < wait_short <= 2000, wait_short)
        self.assertTrue(0 <= since_long < 5000, since_long)
        self.assertTrue(0 <= since_short < 5000, since_short)

    def test_a_download_starting_after_its_action_reported_arrives_late_once(
        self,
    ) -> None:
        with self.running():
            clicked = self.result("click", "@e1")
            self.start_late("tab-1", DownloadedFile(NAME, "text/csv", SENTINEL))
            stored = list((self.root / "downloads").iterdir())
            read = self.result("read")
            again = self.result("read")

        self.assertNotIn("downloads", clicked)
        (path,) = stored
        self.assertEqual(SENTINEL, path.read_bytes())
        self.assertEqual(
            [
                {
                    "path": str(path),
                    "name": NAME,
                    "type": "text/csv",
                    "size": len(SENTINEL),
                    "tab_id": "tab-1",
                    "after": "click",
                }
            ],
            self.late(read),
        )
        self.assertNotIn("downloads", read)
        self.assertNotIn("late_downloads", again)

    def test_a_late_download_never_counts_as_the_next_actions_effect(self) -> None:
        with self.running():
            self.result("click", "@e1")
            self.start_late("tab-1", DownloadedFile(NAME, "text/csv", SENTINEL))
            clicked = self.result("click", "@e1")

        self.assertEqual(1, len(self.late(clicked)))
        self.assertNotIn("downloads", clicked)
        self.assertEqual(False, clicked["changed"])

    def test_a_late_download_comes_with_the_sessions_next_command_on_any_tab(
        self,
    ) -> None:
        with self.running():
            self.result("click", "@e1")
            other = cast("str", self.result("tab", "new")["tab_id"])
            self.result("read", "--tab", "tab-1")
            self.start_late("tab-1", DownloadedFile(NAME, "text/csv", SENTINEL))
            elsewhere = self.result("get", "url", "--tab", other)

        ((tab_id, after),) = [
            (entry["tab_id"], entry.get("after")) for entry in self.late(elsewhere)
        ]
        self.assertEqual("tab-1", tab_id)
        self.assertEqual("click", after)

    def test_a_late_download_names_no_earlier_command_when_its_tab_had_no_action(
        self,
    ) -> None:
        with self.running():
            self.result("read")
            self.start_late("tab-1", DownloadedFile(NAME, "text/csv", SENTINEL))
            looked = self.result("get", "title")

        (entry,) = self.late(looked)
        self.assertNotIn("after", entry)

    def test_a_late_download_stays_with_the_session_that_owns_its_tab(self) -> None:
        with self.running():
            self.start_late("tab-1", DownloadedFile(NAME, "text/csv", SENTINEL))
            stranger = self.result("tab", "list", session="other-agent")
            owner = self.result("tab", "list")

        self.assertNotIn("late_downloads", stranger)
        self.assertEqual(1, len(self.late(owner)))

    def test_a_late_download_outlives_its_tab_and_keeps_the_per_tab_bound(
        self,
    ) -> None:
        with self.running():
            other = cast("str", self.result("tab", "new")["tab_id"])
            self.start_late(
                other,
                *(
                    DownloadedFile(f"part{index}.csv", "text/csv", SENTINEL)
                    for index in range(MAX_PENDING_DOWNLOADS_PER_TAB + 2)
                ),
            )
            asyncio.run_coroutine_threadsafe(
                self.driver.emit_page_closed(other), self.loop
            ).result(5)
            listed = self.result("tab", "list")

        self.assertNotIn(other, str(listed["tabs"]))
        late = self.late(listed)
        self.assertEqual(MAX_PENDING_DOWNLOADS_PER_TAB, len(late))
        self.assertEqual({other}, {entry["tab_id"] for entry in late})
        self.assertEqual(
            MAX_PENDING_DOWNLOADS_PER_TAB,
            len(list((self.root / "downloads").iterdir())),
        )

    def test_a_late_download_is_kept_when_the_command_carrying_it_fails(
        self,
    ) -> None:
        with self.running():
            self.start_late("tab-1", DownloadedFile(NAME, "text/csv", SENTINEL))
            failed = run_cli(self.root, ("click", "@e99", "--json"))
            listed = self.result("tab", "list")

        self.assertEqual(1, failed.returncode)
        self.assertNotIn("late_downloads", failed.stdout)
        self.assertEqual(1, len(self.late(listed)))

    def test_plain_output_says_a_late_download_arrived_after_an_earlier_command(
        self,
    ) -> None:
        with self.running():
            self.result("click", "@e1")
            self.start_late("tab-1", DownloadedFile(NAME, "text/csv", SENTINEL))
            self.start_late(
                "tab-1",
                DownloadedFile(
                    "big.bin",
                    "application/octet-stream",
                    failure=DownloadFailure.TOO_LARGE,
                ),
            )
            completed = run_cli(self.root, ("get", "title"))

        self.assertEqual(0, completed.returncode, completed.stderr)
        self.assertRegex(
            completed.stderr,
            rf"\Alate download on tab-1, started after an earlier click: "
            rf'{self.root}/downloads/[0-9a-f]{{32}}-{NAME} "{NAME}" text/csv '
            rf"{len(SENTINEL)} bytes\n"
            r"late download on tab-1, started after an earlier click, failed: "
            r'"big.bin" application/octet-stream: [^\n]+\n\Z',
        )

    def waited(self, *arguments: str) -> tuple[subprocess.CompletedProcess[str], float]:
        began = time.monotonic()
        completed = run_cli(self.root, ("wait", "--download", *arguments))
        return completed, time.monotonic() - began

    def test_wait_download_returns_a_late_download_that_is_saved_while_it_waits(
        self,
    ) -> None:
        with self.running():
            self.result("click", "@e1")
            self.driver.writing.clear()
            self.loop.call_soon_threadsafe(
                self.driver.start_download,
                "tab-1",
                DownloadedFile(NAME, "text/csv", SENTINEL),
            )
            waiting: list[tuple[subprocess.CompletedProcess[str], float]] = []
            waiter = threading.Thread(
                target=lambda: waiting.append(self.waited("--json"))
            )
            waiter.start()
            waiter.join(WRITING_SECONDS)
            still_waiting = waiter.is_alive()
            self.driver.writing.set()
            waiter.join(5)
            after = self.result("get", "title")

        self.assertTrue(still_waiting)
        ((completed, elapsed),) = waiting
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        (entry,) = json.loads(completed.stdout)["result"]["late_downloads"]
        self.assertEqual(
            (NAME, "tab-1", "click"), (entry["name"], entry["tab_id"], entry["after"])
        )
        self.assertEqual(SENTINEL, Path(entry["path"]).read_bytes())
        self.assertLess(elapsed, WRITING_SECONDS + 5)
        self.assertNotIn("late_downloads", after)

    def test_wait_download_returns_one_that_already_arrived_once_on_stdout(
        self,
    ) -> None:
        with self.running():
            self.result("click", "@e1")
            self.start_late("tab-1", DownloadedFile(NAME, "text/csv", SENTINEL))
            completed, elapsed = self.waited()
            after = self.result("get", "title")
            again, _ = self.waited("--timeout", "1s")

        self.assertEqual(0, completed.returncode, completed.stderr)
        self.assertRegex(
            completed.stdout,
            rf"\Alate download on tab-1, started after an earlier click: "
            rf'{self.root}/downloads/[0-9a-f]{{32}}-{NAME} "{NAME}" text/csv '
            rf"{len(SENTINEL)} bytes\n\Z",
        )
        self.assertEqual("", completed.stderr)
        self.assertLess(elapsed, 5)
        self.assertNotIn("late_downloads", after)
        self.assertEqual(1, again.returncode)
        self.assertEqual("", again.stdout)
        self.assertTrue(again.stderr.startswith("wait_timeout: "), again.stderr)

    def test_wait_download_times_out_when_none_comes(self) -> None:
        with self.running():
            self.result("click", "@e1")
            completed, elapsed = self.waited("--timeout", "1s", "--json")
            plain, _ = self.waited("--timeout", "1s")

        self.assertEqual(1, completed.returncode)
        self.assertEqual(WAIT_TIMEOUT, json.loads(completed.stdout)["error"]["code"])
        self.assertGreaterEqual(elapsed, 1)
        self.assertEqual("", plain.stdout)
        self.assertRegex(
            plain.stderr,
            r"\Await_timeout: no late download was saved within the wait\n",
        )

    def test_wait_download_reports_an_arrival_racing_its_deadline_once(self) -> None:
        clock = ArrivalAtExpiry()
        with self.running(clock):
            self.result("click", "@e1")
            self.start_late("tab-1", DownloadedFile(NAME, "text/csv", SENTINEL))
            claims = self.broker._claims
            (workspace_id,) = tuple(claims._arrivals)
            (stashed,) = claims.deliver(workspace_id)
            clock.at_expiry = lambda: claims.arrived(workspace_id, stashed)
            completed, _ = self.waited("--timeout", f"{RACED_WAIT_S:g}s", "--json")
            after = self.result("get", "title")

        self.assertTrue(clock.fired)
        response = json.loads(completed.stdout)
        returned = self.late(response.get("result") or {})
        if not returned:
            self.assertEqual(WAIT_TIMEOUT, response["error"]["code"])
            self.assertEqual(
                "no late download was saved within the wait",
                response["error"]["detail"],
            )
        self.assertEqual(
            [stashed["path"]], [entry["path"] for entry in returned + self.late(after)]
        )

    def test_wait_download_leaves_another_sessions_download_alone(self) -> None:
        with self.running():
            self.start_late("tab-1", DownloadedFile(NAME, "text/csv", SENTINEL))
            stranger = run_cli(
                self.root,
                ("wait", "--download", "--timeout", "1s", "--json"),
                session="other-agent",
            )
            owner, _ = self.waited("--json")

        self.assertEqual(1, stranger.returncode)
        self.assertEqual(0, owner.returncode, owner.stderr)
        self.assertEqual(1, len(json.loads(owner.stdout)["result"]["late_downloads"]))

    def test_wait_download_does_not_name_a_modal_on_the_tab_a_tab_wait_names(
        self,
    ) -> None:
        with self.running(driver=waitlist()):
            text = run_cli(self.root, ("wait", "--text", "Absent", "--timeout", "1s"))
            download, _ = self.waited("--timeout", "1s")

        self.assertEqual(1, text.returncode)
        self.assertRegex(text.stderr, r"\Await_timeout: .*Join the waitlist")
        self.assertEqual(1, download.returncode)
        self.assertEqual(
            "wait_timeout: no late download was saved within the wait\n",
            download.stderr,
        )

    def test_a_click_whose_page_is_still_loading_says_so_and_not_unchanged(
        self,
    ) -> None:
        self.driver.loading_after_action["tab-1"] = LOADING_URL
        with self.running():
            clicked = self.result("click", "@e1")
            plain = run_cli(self.root, ("click", "@e1"))

        self.assertEqual({"url": LOADING_URL}, clicked[LOADING_KEY])
        self.assertIs(True, clicked["changed"])
        self.assertNotIn("no_effect", clicked)
        self.assertEqual(0, plain.returncode, plain.stderr)
        self.assertIn(
            f"loading: {LOADING_URL} (the page has not answered yet)\n", plain.stdout
        )
        self.assertNotIn("no interactive changes", plain.stdout)

    def test_a_click_that_started_a_download_is_not_reported_as_loading(
        self,
    ) -> None:
        self.driver.loading_after_action["tab-1"] = LOADING_URL
        self.driver.downloads_starting["tab-1"] = [
            DownloadedFile(NAME, "text/csv", SENTINEL)
        ]
        with self.running():
            clicked = self.result("click", "@e1")

        self.assertEqual(1, len(cast("list[object]", clicked["downloads"])))
        self.assertNotIn(LOADING_KEY, clicked)

    def test_late_download_names_and_contents_stay_out_of_the_journal(self) -> None:
        with self.running():
            self.start_late("tab-1", DownloadedFile(NAME, "text/csv", SENTINEL))
            self.result("read")

        journal = b"".join(
            path.read_bytes()
            for path in (self.root / "journal").rglob("*")
            if path.is_file()
        )
        self.assertNotIn(SENTINEL, journal)
        self.assertNotIn(NAME.encode(), journal)


if __name__ == "__main__":
    unittest.main()
