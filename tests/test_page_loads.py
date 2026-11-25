from __future__ import annotations

import asyncio
import itertools
import json
import tempfile
import unittest
from datetime import UTC, datetime
from pathlib import Path
from uuid import UUID

from betake.broker import Broker
from betake.challenges import ChallengeResolution
from betake.driver import DriverPageLoad, DriverTab, LoadState
from betake.journal import (
    UNKNOWN_LAUNCH_CONFIG,
    EventContext,
    EventScope,
    JournalEvent,
    JournalQuery,
    PageLoadEvent,
    QueryScope,
    SQLiteJournal,
)
from betake.page_classifier import (
    CLASSIFICATION_BUDGET_SECONDS,
    AbckState,
    ChallengeOutcome,
    PageClass,
    PageSignals,
    classify,
)
from betake.page_loads import (
    PageLoadRecorder,
)
from betake.session import session_identity
from tests.broker_test_support import (
    FIRST_RESTART_ONLY,
    FakeDriver,
    RunningBroker,
    open_command_request,
    receive_message,
    run_cli,
)
from tests.hang_guard import HANG_GUARD_SECONDS
from tests.test_detection_journal import (
    HEADED,
    Clock,
    write_version_four_journal,
)

BROKER_ID = UUID("11111111-1111-4111-8111-111111111111")
CONTEXT = EventContext(BROKER_ID, EventScope.workspace("workspace-1"))
SECRET_URL = "https://www.secret-host.example/private/path?token=abc"
SECRET_TITLE = "Just a moment..."
SECRET_BODY = "private body words"
SESSION = "page-load-session"
SESSION_SCOPE = QueryScope.workspace(session_identity(SESSION).workspace_id)


def signals(url: str, status: int | None, title: str = "") -> PageSignals:
    return PageSignals(url, title, status, (), (), AbckState.ABSENT, SECRET_BODY, 18)


class SteppedClock:
    def __init__(self) -> None:
        self.now = 0.0
        self._moved = asyncio.Event()

    def time(self) -> float:
        return self.now

    async def sleep_until(self, deadline: float) -> None:
        while self.now < deadline:
            await self._moved.wait()

    def advance_to(self, now: float) -> None:
        self.now = now
        moved, self._moved = self._moved, asyncio.Event()
        moved.set()


class RecorderHarness(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        self.driver = FakeDriver()
        self.events: list[JournalEvent] = []
        self.owners: dict[str, str | None] = {"tab-1": "workspace-1"}

        async def owner_of(tab_id: str) -> str | None:
            return self.owners.get(tab_id)

        self.clock = SteppedClock()
        self.recorder = PageLoadRecorder(
            self.driver, owner_of, self.events.append, clock=self.clock
        )

        async def scripted(load: DriverPageLoad) -> PageSignals:
            return signals(load.url, load.status, SECRET_TITLE)

        self.driver.page_signals = scripted

    def recorded(self) -> list[PageLoadEvent]:
        return [event for event in self.events if isinstance(event, PageLoadEvent)]

    async def record_past_the_budget(self, reading: asyncio.Event) -> None:
        recording = asyncio.ensure_future(
            self.recorder.record_pending(CONTEXT, "workspace-1")
        )
        await asyncio.wait_for(reading.wait(), HANG_GUARD_SECONDS)
        self.clock.advance_to(CLASSIFICATION_BUDGET_SECONDS)
        await asyncio.wait_for(recording, HANG_GUARD_SECONDS)


class PageLoadRecorderTests(RecorderHarness):
    async def test_a_challenge_page_is_recorded_with_vendor_rule_and_domain(
        self,
    ) -> None:
        self.driver.queue_page_load("tab-1", SECRET_URL, 403)
        await self.recorder.record_pending(CONTEXT, "workspace-1")
        (event,) = self.recorded()
        self.assertEqual("secret-host.example", event.site)
        self.assertIs(PageClass.CHALLENGE, event.page_class)
        self.assertEqual("cloudflare", event.vendor)
        self.assertEqual("cloudflare_challenge_title", event.rule)
        self.assertEqual(403, event.http_status)
        self.assertEqual(CONTEXT, event.context)
        self.assertEqual(UNKNOWN_LAUNCH_CONFIG, event.launch_config)

    async def test_a_normal_page_is_ok_without_vendor_or_rule(self) -> None:
        async def plain(load: DriverPageLoad) -> PageSignals:
            return signals(load.url, load.status, "Home")

        self.driver.page_signals = plain
        self.recorder.launch_config = HEADED.config_id
        self.driver.queue_page_load("tab-1", "http://127.0.0.1:9/", 200)
        await self.recorder.record_pending(CONTEXT, "workspace-1")
        (event,) = self.recorded()
        self.assertEqual("<loopback>", event.site)
        self.assertEqual(
            (PageClass.OK, None, None, HEADED.config_id),
            (event.page_class, event.vendor, event.rule, event.launch_config),
        )

    async def test_a_landing_without_a_status_is_still_recorded(self) -> None:
        async def plain(load: DriverPageLoad) -> PageSignals:
            return signals(load.url, load.status, "Home")

        self.driver.page_signals = plain
        self.driver.queue_page_load("tab-1", "http://127.0.0.1:9/", None)
        await self.recorder.record_pending(CONTEXT, "workspace-1")
        (event,) = self.recorded()
        self.assertEqual(
            ("<loopback>", PageClass.OK, None),
            (event.site, event.page_class, event.http_status),
        )

    async def test_a_read_that_exceeds_the_budget_records_unclassified(self) -> None:
        reading = asyncio.Event()
        abandoned = asyncio.Event()

        async def slow(load: DriverPageLoad) -> PageSignals:
            reading.set()
            try:
                await asyncio.Event().wait()
            except asyncio.CancelledError:
                abandoned.set()
                raise
            raise AssertionError("the read should have been abandoned")

        self.driver.page_signals = slow
        self.driver.queue_page_load("tab-1", SECRET_URL, 403)
        await self.record_past_the_budget(reading)
        self.assertTrue(abandoned.is_set())
        (event,) = self.recorded()
        self.assertIs(PageClass.UNCLASSIFIED, event.page_class)
        self.assertEqual(403, event.http_status)

    async def test_a_failing_read_records_unclassified(self) -> None:
        async def failing(load: DriverPageLoad) -> PageSignals:
            raise RuntimeError("page is gone")

        self.driver.page_signals = failing
        self.driver.queue_page_load("tab-1", SECRET_URL, 200)
        await self.recorder.record_pending(CONTEXT, "workspace-1")
        (event,) = self.recorded()
        self.assertIs(PageClass.UNCLASSIFIED, event.page_class)

    async def test_the_remaining_budget_is_shared_across_loads(self) -> None:
        reading = asyncio.Event()
        reads: list[str] = []

        async def slow(load: DriverPageLoad) -> PageSignals:
            reads.append(load.url)
            reading.set()
            await asyncio.Event().wait()
            raise AssertionError("the read should have been abandoned")

        self.driver.page_signals = slow
        for index in range(5):
            self.owners[f"tab-{index}"] = "workspace-1"
            self.driver.queue_page_load(f"tab-{index}", f"{SECRET_URL}/{index}", 200)
        await self.record_past_the_budget(reading)
        self.assertEqual(1, len(reads))
        self.assertEqual(5, len(self.recorded()))
        self.assertTrue(
            all(event.page_class is PageClass.UNCLASSIFIED for event in self.recorded())
        )

    async def test_recording_failures_never_propagate(self) -> None:
        def broken(event: JournalEvent) -> None:
            raise RuntimeError("journal is gone")

        self.recorder = PageLoadRecorder(self.driver, self.recorder._owner_of, broken)
        self.driver.queue_page_load("tab-1", SECRET_URL, 200)
        await self.recorder.record_pending(CONTEXT, "workspace-1")

    async def test_non_http_schemes_are_not_recorded(self) -> None:
        for url in ("about:blank", "data:text/html,hi", "file:///tmp/x", "blob:x"):
            self.driver.queue_page_load("tab-1", url, 200)
        await self.recorder.record_pending(CONTEXT, "workspace-1")
        self.assertEqual([], self.recorded())

    async def test_only_tabs_owned_by_the_requesting_scope_are_drained(self) -> None:
        self.owners["tab-2"] = "workspace-2"
        self.owners["tab-3"] = None
        for tab in ("tab-1", "tab-2", "tab-3"):
            self.driver.queue_page_load(tab, SECRET_URL, 200)
        await self.recorder.record_pending(CONTEXT, "workspace-1")
        self.assertEqual(1, len(self.recorded()))
        self.assertEqual(("tab-2", "tab-3"), self.driver.page_load_tab_ids())
        await self.recorder.record_pending(CONTEXT, None)
        self.assertEqual(("tab-2",), self.driver.page_load_tab_ids())


class ReplacedDocumentTests(RecorderHarness):
    async def test_a_replaced_document_is_classified_from_its_own_status_only(
        self,
    ) -> None:
        reads: list[DriverPageLoad] = []

        async def cleared_page(load: DriverPageLoad) -> PageSignals:
            reads.append(load)
            return PageSignals(
                load.url,
                "Home",
                load.status,
                (),
                ("cf_clearance",),
                AbckState.ABSENT,
                SECRET_BODY,
                18,
            )

        self.driver.page_signals = cleared_page
        self.driver.queue_page_load("tab-1", SECRET_URL, 403)
        self.driver.queue_page_load("tab-1", SECRET_URL, 200)

        await self.recorder.record_pending(CONTEXT, "workspace-1")

        self.assertEqual([DriverPageLoad(SECRET_URL, 200)], reads)
        self.assertEqual(
            [("http_403_status", 403), (None, 200)],
            [(event.rule, event.http_status) for event in self.recorded()],
        )


class ChallengeResolutionRecordingTests(RecorderHarness):
    def resolution(
        self, url: str, outcome: ChallengeOutcome = ChallengeOutcome.CLEARED_BY_CLICK
    ) -> ChallengeResolution:
        return ChallengeResolution(
            url, classify(signals(url, 403, SECRET_TITLE)), outcome
        )

    async def test_a_resolved_load_records_the_landing_classification_and_outcome(
        self,
    ) -> None:
        async def cleared(load: DriverPageLoad) -> PageSignals:
            return signals(load.url, load.status, "Home")

        self.driver.page_signals = cleared
        self.driver.queue_page_load("tab-1", SECRET_URL, 403)
        self.recorder.resolved("tab-1", self.resolution(SECRET_URL))

        await self.recorder.record_pending(CONTEXT, "workspace-1")

        (event,) = self.recorded()
        self.assertIs(PageClass.CHALLENGE, event.page_class)
        self.assertEqual("cloudflare_challenge_title", event.rule)
        self.assertEqual(403, event.http_status)
        self.assertIs(ChallengeOutcome.CLEARED_BY_CLICK, event.challenge_outcome)

    async def test_a_resolution_is_claimed_by_one_load_only(self) -> None:
        self.driver.queue_page_load("tab-1", SECRET_URL, 403)
        self.driver.queue_page_load("tab-1", SECRET_URL, 403)
        self.recorder.resolved("tab-1", self.resolution(SECRET_URL))

        await self.recorder.record_pending(CONTEXT, "workspace-1")

        self.assertEqual(
            [ChallengeOutcome.CLEARED_BY_CLICK, None],
            [event.challenge_outcome for event in self.recorded()],
        )

    async def test_a_resolution_without_a_matching_load_is_still_recorded(self) -> None:
        self.recorder.resolved(
            "tab-1", self.resolution(SECRET_URL, ChallengeOutcome.UNRESOLVED)
        )

        await self.recorder.record_pending(CONTEXT, "workspace-1")
        await self.recorder.record_pending(CONTEXT, "workspace-1")

        (event,) = self.recorded()
        self.assertIs(ChallengeOutcome.UNRESOLVED, event.challenge_outcome)
        self.assertIsNone(event.http_status)

    async def test_a_cleared_challenge_is_journaled_once_and_never_as_a_block(
        self,
    ) -> None:
        async def cleared(load: DriverPageLoad) -> PageSignals:
            return signals(load.url, load.status, "Home")

        self.driver.page_signals = cleared
        self.driver.queue_page_load("tab-1", SECRET_URL, 403)
        landing = self.recorder.landed("tab-1")
        self.driver.queue_page_load("tab-1", SECRET_URL, 403)
        self.driver.queue_page_load("tab-1", SECRET_URL, 200)
        self.recorder.resolved(
            "tab-1",
            self.resolution(
                f"{SECRET_URL}&__cf_chl_rt_tk=x",
                ChallengeOutcome.CLEARED_AUTOMATICALLY,
            ),
        )

        await self.recorder.record_pending(CONTEXT, "workspace-1")

        self.assertEqual(DriverPageLoad(SECRET_URL, 403), landing)
        self.assertEqual(
            [
                (PageClass.CHALLENGE, 403, ChallengeOutcome.CLEARED_AUTOMATICALLY),
                (PageClass.OK, 200, None),
            ],
            [
                (event.page_class, event.http_status, event.challenge_outcome)
                for event in self.recorded()
            ],
        )

    async def test_an_unresolved_challenge_keeps_every_later_load(self) -> None:
        self.driver.queue_page_load("tab-1", SECRET_URL, 403)
        self.recorder.landed("tab-1")
        self.driver.queue_page_load("tab-1", f"{SECRET_URL}&round=2", 403)
        self.driver.queue_page_load("tab-1", f"{SECRET_URL}&round=3", 403)
        self.recorder.resolved(
            "tab-1", self.resolution(SECRET_URL, ChallengeOutcome.UNRESOLVED)
        )

        await self.recorder.record_pending(CONTEXT, "workspace-1")

        self.assertEqual(
            [ChallengeOutcome.UNRESOLVED, None, None],
            [event.challenge_outcome for event in self.recorded()],
        )

    async def test_a_landing_without_a_load_leaves_the_resolution_to_its_url(
        self,
    ) -> None:
        self.assertIsNone(self.recorder.landed("tab-1"))
        self.driver.queue_page_load("tab-1", SECRET_URL, 403)
        self.recorder.resolved("tab-1", self.resolution(SECRET_URL))

        await self.recorder.record_pending(CONTEXT, "workspace-1")

        (event,) = self.recorded()
        self.assertIs(ChallengeOutcome.CLEARED_BY_CLICK, event.challenge_outcome)

    async def test_resolutions_wait_for_the_scope_that_owns_the_tab(self) -> None:
        self.owners["tab-2"] = "workspace-2"
        self.recorder.resolved("tab-2", self.resolution(SECRET_URL))

        await self.recorder.record_pending(CONTEXT, "workspace-1")
        self.assertEqual([], self.recorded())
        await self.recorder.record_pending(CONTEXT, "workspace-2")

        self.assertEqual(1, len(self.recorded()))


class BrokerPageLoadTests(unittest.TestCase):
    request_ids = itertools.count()

    def broker(self, root: Path, driver: FakeDriver, directory: Path) -> Broker:
        return Broker(
            root / "broker.sock",
            driver=driver,
            journal_factory=lambda: SQLiteJournal.open(directory),
            supervision=FIRST_RESTART_ONLY,
            wall_clock=lambda: datetime(2026, 3, 1, 12, 0, 0, tzinfo=UTC),
        )

    def request(
        self,
        root: Path,
        operation: str,
        arguments: dict[str, object] | None = None,
    ) -> dict[str, object]:
        with open_command_request(
            root / "broker.sock",
            session=SESSION,
            request_id=f"request-{next(self.request_ids)}",
            operation=operation,
            arguments={} if arguments is None else arguments,
        ) as connection:
            self.assertEqual("accepted", receive_message(connection)["type"])
            return receive_message(connection)

    def navigating_driver(self) -> FakeDriver:
        class NavigatingDriver(FakeDriver):
            async def navigate(
                self, tab_id: str, url: str, *, wait_until: LoadState
            ) -> DriverTab:
                tab = await super().navigate(tab_id, url, wait_until=wait_until)
                self.queue_page_load(tab_id, url, 200 if "ok=1" in url else 403)
                return tab

        driver = NavigatingDriver()
        driver.launch = HEADED

        async def scripted(load: DriverPageLoad) -> PageSignals:
            title = SECRET_TITLE if load.status == 403 else "Home"
            return signals(load.url, load.status, title)

        driver.page_signals = scripted
        return driver

    def test_version_four_journal_starts_and_records_page_loads(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            directory = root / "journal"
            write_version_four_journal(directory, Clock(datetime.now(UTC)))
            with RunningBroker(self.broker(root, self.navigating_driver(), directory)):
                terminal = self.request(root, "page.open", {"url": SECRET_URL})
                self.assertEqual("succeeded", terminal["status"])
            journal = SQLiteJournal.open(directory)
            records = journal.query(SESSION_SCOPE, JournalQuery(limit=500)).records
            report = journal.page_load_report(1, split_by_launch=True)
            journal.close()

        loads = [r.event for r in records if isinstance(r.event, PageLoadEvent)]
        self.assertEqual(1, len(loads))
        self.assertEqual(
            (None, PageClass.CHALLENGE, "cloudflare", 403),
            (loads[0].site, loads[0].page_class, loads[0].vendor, loads[0].http_status),
        )
        self.assertEqual(HEADED.config_id, loads[0].launch_config)
        self.assertEqual(1, loads[0].context.browser_generation)
        self.assertIsNotNone(loads[0].context.trace_id)
        self.assertEqual((HEADED,), report.launches)
        self.assertEqual(
            ("secret-host.example", 1, HEADED.config_id),
            (report.rows[0].site, report.rows[0].loads, report.rows[0].launch_config),
        )

    def test_detection_report_shows_counts_per_site_and_launch_configuration(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            directory = root / "journal"
            with RunningBroker(self.broker(root, self.navigating_driver(), directory)):
                for url in (
                    "https://www.secret-host.example/a?ok=1",
                    "https://shop.secret-host.example/b?ok=1",
                    SECRET_URL,
                    "https://quiet.example.org/?ok=1",
                ):
                    self.request(root, "page.open", {"url": url})
                plain = run_cli(root, ["detection", "report"])
                split = run_cli(root, ["detection", "report", "--by-launch", "--json"])

        self.assertEqual(0, plain.returncode, plain.stderr)
        lines = plain.stdout.splitlines()
        self.assertEqual(
            [
                "secret-host.example\t3\t33.3%\tok=2,challenge=1\tcloudflare=1\t-",
                "example.org\t1\t0.0%\tok=1\t-\t-",
                "cooldown\tsecret-host.example\t1\t2026-03-01T12:10:00Z",
            ],
            lines,
        )
        payload = json.loads(split.stdout)["result"]
        self.assertEqual(
            {HEADED.config_id},
            {row["launch"] for row in payload["rows"]},
        )
        self.assertEqual(
            [{"mode": "headed", "build": HEADED.browser_build}],
            [
                {"mode": l["browser_mode"], "build": l["browser_build"]}
                for l in payload["launches"]
            ],
        )

    def test_no_stored_column_log_export_or_output_carries_page_data(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            directory = root / "journal"
            outputs: list[str] = []
            with RunningBroker(self.broker(root, self.navigating_driver(), directory)):
                calls: tuple[tuple[str, dict[str, object]], ...] = (
                    ("page.open", {"url": SECRET_URL}),
                    ("logs.list", {}),
                    ("logs.export", {}),
                )
                for operation, arguments in calls:
                    outputs.append(json.dumps(self.request(root, operation, arguments)))
            stored = b"".join(path.read_bytes() for path in directory.iterdir())

        for index, output in enumerate(outputs[1:], 1):
            for needle in ("secret-host", "private/path", "token=abc", SECRET_TITLE):
                with self.subTest(output=index, needle=needle):
                    self.assertNotIn(needle, output.replace("\\/", "/"))
        for needle in ("/private/path", "token=abc", SECRET_TITLE, SECRET_BODY):
            with self.subTest(stored=needle):
                self.assertNotIn(needle.encode(), stored)
        self.assertIn("page.load", outputs[1])
        self.assertIn("cloudflare", outputs[1])
        self.assertIn(b"secret-host.example", stored)


if __name__ == "__main__":
    unittest.main()
