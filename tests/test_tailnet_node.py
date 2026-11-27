from __future__ import annotations

import asyncio
import io
import json
import logging
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from collections.abc import Iterator, Mapping
from contextlib import ExitStack, contextmanager
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import cast

from betake.broker import Broker
from betake.handoff import Handoff, ViewEntry
from betake.journal import SQLiteJournal
from betake.registry import VIEW_SETUP_OPERATION, command_for_operation
from betake.tailnet_node import (
    KEY_EXPIRY_WARNING,
    NODE_KEY_EXPIRED,
    NODE_NEEDS_LOGIN,
    NODE_NEEDS_SETUP,
    NODE_NOT_SET_UP,
    NODE_OFFLINE,
    NODE_TAGGED,
    STATE_UNSAFE,
    NodeReport,
    NodeState,
    UnsafeStateError,
    check_state_directory,
)
from betake.tailnet_view import (
    BitrateCaps,
    HelperConnection,
    HelperSpawner,
    TailnetView,
    helper_spawner,
)
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    open_command_request,
    open_initial_tab,
    receive_message,
    result_of,
    run_cli,
)
from tests.hang_guard import HANG_GUARD_SECONDS, wait_until
from tests.tailnet_helper_support import (
    HOST,
    READY,
    RUNNING,
    FakeHelper,
    InProcessHelpers,
    serving,
)

CAPS = BitrateCaps(150_000, 2_500_000, 8_000_000)
NOW = datetime(2026, 11, 12, 9, 30, tzinfo=UTC)
LOGIN_SECRET = "n0d3l0g1nS3cr3t"
LOGIN_URL = f"https://login.tailscale.com/a/{LOGIN_SECRET}"
LSOF = shutil.which("lsof") or next(
    (path for path in ("/usr/sbin/lsof", "/usr/bin/lsof") if Path(path).is_file()),
    None,
)


def node(state: str, **fields: object) -> dict[str, object]:
    return {
        "type": "node",
        "state": state,
        "tagged": False,
        **fields,
    }


def expiring(delta: timedelta) -> str:
    return (NOW + delta).isoformat()


class StateDirectoryTests(unittest.TestCase):
    def setUp(self) -> None:
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.root.chmod(0o700)

    def state(self, mode: int, parent: Path | None = None) -> Path:
        path = (parent or self.root) / f"tailnet-{mode:o}"
        path.mkdir()
        path.chmod(mode)
        return path

    def test_an_owner_only_directory_is_accepted(self) -> None:
        state = self.state(0o700)
        self.assertEqual(state, check_state_directory(state))

    def test_a_directory_open_to_group_or_others_is_refused(self) -> None:
        for mode in (0o750, 0o705, 0o770, 0o701, 0o755):
            with (
                self.subTest(mode=oct(mode)),
                self.assertRaisesRegex(UnsafeStateError, "open to group"),
            ):
                check_state_directory(self.state(mode))

    def test_a_parent_writable_by_group_or_others_is_refused(self) -> None:
        for mode in (0o770, 0o707, 0o777):
            with self.subTest(mode=oct(mode)):
                parent = self.root / f"parent-{mode:o}"
                parent.mkdir()
                parent.chmod(mode)
                with self.assertRaisesRegex(UnsafeStateError, "writable by group"):
                    check_state_directory(self.state(0o700, parent))

    def test_a_directory_owned_by_another_user_is_refused(self) -> None:
        state = self.state(0o700)
        with self.assertRaisesRegex(UnsafeStateError, "not owned by this user"):
            check_state_directory(state, uid=os.getuid() + 1)

    def test_a_missing_directory_or_a_file_is_refused(self) -> None:
        file = self.root / "file"
        file.write_text("")
        file.chmod(0o600)
        for path in (self.root / "missing", file):
            with self.subTest(path=path.name), self.assertRaises(UnsafeStateError):
                check_state_directory(path)

    def test_a_link_is_judged_by_the_directory_it_names(self) -> None:
        state = self.state(0o750)
        link = self.root / "link"
        link.symlink_to(state)
        with self.assertRaisesRegex(UnsafeStateError, "open to group"):
            check_state_directory(link)


class NodeReportTests(unittest.TestCase):
    def test_a_report_keeps_state_tags_and_expiry_only(self) -> None:
        report = NodeReport.parse(
            node(
                "needs_login",
                key_expiry="2026-12-01T00:00:00Z",
                auth_url=LOGIN_URL,
                url=LOGIN_URL,
            )
        )
        self.assertEqual(
            NodeReport(
                NodeState.NEEDS_LOGIN,
                tagged=False,
                key_expiry=datetime(2026, 12, 1, tzinfo=UTC),
            ),
            report,
        )
        self.assertNotIn(LOGIN_SECRET, repr(report))

    def test_malformed_reports_are_dropped(self) -> None:
        for message in (
            node("unsafe_state"),
            node("lost"),
            node("running", tagged="no"),
            node("running", key_expiry=1_700_000_000),
            node("running", key_expiry="2026-12-01T00:00:00"),
            node("running", key_expiry="soon"),
        ):
            with self.subTest(message=message):
                self.assertIsNone(NodeReport.parse(message))

    def test_the_reason_names_the_first_thing_the_person_must_fix(self) -> None:
        past = NOW - timedelta(seconds=1)
        for report, expected in (
            (NodeReport(NodeState.RUNNING), None),
            (NodeReport(NodeState.STARTING), NODE_OFFLINE),
            (NodeReport(NodeState.OFFLINE), NODE_OFFLINE),
            (NodeReport(NodeState.NEEDS_LOGIN), NODE_NEEDS_LOGIN),
            (NodeReport(NodeState.NEEDS_SETUP), NODE_NEEDS_SETUP),
            (NodeReport(NodeState.RUNNING, True, None), NODE_TAGGED),
            (NodeReport(NodeState.RUNNING, False, past), NODE_KEY_EXPIRED),
            (NodeReport(NodeState.NEEDS_LOGIN, False, past), NODE_KEY_EXPIRED),
            (NodeReport(NodeState.RUNNING, True, past), NODE_TAGGED),
            (NodeReport(NodeState.UNSAFE_STATE), STATE_UNSAFE),
        ):
            with self.subTest(report=report):
                self.assertEqual(expected, report.unavailable(NOW))

    def test_an_unset_node_tells_the_agent_the_person_must_run_setup_once(
        self,
    ) -> None:
        setup = command_for_operation(VIEW_SETUP_OPERATION)

        assert setup is not None
        self.assertIn(f"the person must run {setup.syntax} once", NODE_NOT_SET_UP)

    def test_the_key_expiry_warning_starts_fourteen_days_ahead(self) -> None:
        for left, expected in (
            (KEY_EXPIRY_WARNING + timedelta(seconds=1), None),
            (KEY_EXPIRY_WARNING, "expires on 2026-11-26, in 14 days"),
            (timedelta(days=3, hours=5), "expires on 2026-11-15, in 3 days"),
            (timedelta(hours=2), "expires on 2026-11-12, in 0 days"),
            (timedelta(0), None),
            (-timedelta(days=1), None),
            (None, None),
        ):
            with self.subTest(left=left):
                report = NodeReport(
                    NodeState.RUNNING,
                    key_expiry=None if left is None else NOW + left,
                )
                warning = report.warning(NOW)
                if expected is None:
                    self.assertIsNone(warning)
                else:
                    self.assertIn(expected, cast("str", warning))
                    self.assertIn("betake setup", cast("str", warning))


class TailnetEntryTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self) -> None:
        self.helpers = InProcessHelpers()
        self.view = TailnetView(
            FakeDriver(), self.helpers.spawn, CAPS, clock=lambda: NOW
        )
        self.addAsyncCleanup(self.view.close)

    async def helper(self, *messages: Mapping[str, object]) -> FakeHelper:
        self.view.start()
        helper = await asyncio.to_thread(self.helpers.accept)
        self.addCleanup(helper.close)
        for message in messages:
            helper.send(message)
        return helper

    async def reported(self, state: NodeState, **fields: object) -> None:
        async with asyncio.timeout(HANG_GUARD_SECONDS):
            while not (
                self.view.report.state is state
                and all(
                    getattr(self.view.report, name) == value
                    for name, value in fields.items()
                )
            ):
                await asyncio.sleep(0.01)

    async def stopped(self) -> None:
        async with asyncio.timeout(HANG_GUARD_SECONDS):
            while (
                self.view._supervisor is not None and not self.view._supervisor.done()
            ):
                await asyncio.sleep(0.01)

    async def opened(self, helper: FakeHelper, handoff: Handoff) -> str:
        opening = await asyncio.to_thread(helper.expect_message, "open")
        self.assertEqual(handoff.name, opening["handoff"])
        link = f"https://{HOST}/h/{handoff.name}/"
        helper.send({"type": "opened", "handoff": handoff.name, "link": link})
        return link

    async def test_a_running_node_gives_the_handoff_its_tailnet_link(self) -> None:
        helper = await self.helper(RUNNING, READY)
        await serving(self.view)
        handoff = Handoff("tab-1", "example.com", "Sign in")
        admitted = asyncio.ensure_future(self.view.admit(handoff))
        link = await self.opened(helper, handoff)
        self.assertEqual(link, await admitted)
        self.assertEqual(ViewEntry(link, None), self.view.entry(handoff))
        self.assertEqual(
            {
                "mode": "tailnet",
                "node": "running",
                "tagged": False,
                "host": HOST,
            },
            self.view.status(),
        )

    async def test_a_starting_node_gives_the_reason_then_the_link_once_up(
        self,
    ) -> None:
        helper = await self.helper(node("starting"))
        await self.reported(NodeState.STARTING)
        handoff = Handoff("tab-1", "example.com", "Sign in")
        self.assertIsNone(await self.view.admit(handoff))
        self.assertEqual(ViewEntry(None, NODE_OFFLINE), self.view.entry(handoff))
        self.assertEqual(NODE_OFFLINE, self.view.status()["unavailable"])
        helper.send(RUNNING)
        helper.send(READY)
        link = await self.opened(helper, handoff)
        async with asyncio.timeout(HANG_GUARD_SECONDS):
            while self.view.entry(handoff).link is None:
                await asyncio.sleep(0.01)
        self.assertEqual(ViewEntry(link, None), self.view.entry(handoff))

    async def test_a_helper_that_cannot_start_leaves_the_node_offline(self) -> None:
        async def missing() -> HelperConnection:
            raise FileNotFoundError("betake-tailnet")

        view = TailnetView(FakeDriver(), missing, CAPS, clock=lambda: NOW)
        self.addAsyncCleanup(view.close)
        handoff = Handoff("tab-1", "example.com", "Sign in")
        self.assertIsNone(await view.admit(handoff))
        self.view = view
        await self.stopped()
        self.assertEqual(ViewEntry(None, NODE_OFFLINE), view.entry(handoff))
        self.assertEqual("offline", view.status()["node"])

    async def test_a_helper_that_stops_takes_the_link_away(self) -> None:
        helper = await self.helper(RUNNING, READY)
        await serving(self.view)
        handoff = Handoff("tab-1", "example.com", "Sign in")
        admitted = asyncio.ensure_future(self.view.admit(handoff))
        await self.opened(helper, handoff)
        await admitted
        helper.close()
        await self.stopped()
        self.assertFalse(self.view.serving)
        self.assertEqual(ViewEntry(None, NODE_OFFLINE), self.view.entry(handoff))
        self.assertEqual("offline", self.view.status()["node"])

    async def test_an_expired_key_gives_the_reason_and_no_link(self) -> None:
        helper = await self.helper(
            node("running", key_expiry=expiring(-timedelta(minutes=1))), READY
        )
        await serving(self.view)
        handoff = Handoff("tab-1", "example.com", "Sign in")
        admitted = asyncio.ensure_future(self.view.admit(handoff))
        await self.opened(helper, handoff)
        await admitted
        self.assertEqual(ViewEntry(None, NODE_KEY_EXPIRED), self.view.entry(handoff))
        status = self.view.status()
        self.assertEqual(NODE_KEY_EXPIRED, status["unavailable"])
        self.assertNotIn("warning", status)

    async def test_a_tagged_node_gives_the_reason_and_no_link(self) -> None:
        helper = await self.helper(RUNNING, READY)
        await serving(self.view)
        handoff = Handoff("tab-1", "example.com", "Sign in")
        admitted = asyncio.ensure_future(self.view.admit(handoff))
        await self.opened(helper, handoff)
        await admitted
        helper.send(node("running", tagged=True))
        await self.reported(NodeState.RUNNING, tagged=True)
        self.assertEqual(ViewEntry(None, NODE_TAGGED), self.view.entry(handoff))
        helper.close()
        await self.stopped()
        self.assertEqual(ViewEntry(None, NODE_TAGGED), self.view.entry(handoff))
        self.assertTrue(self.view.status()["tagged"])

    async def test_a_node_that_needs_sign_in_keeps_the_reason_after_the_helper_exits(
        self,
    ) -> None:
        helper = await self.helper(node("needs_login"))
        await self.reported(NodeState.NEEDS_LOGIN)
        helper.close()
        await self.stopped()
        handoff = Handoff("tab-1", "example.com", "Sign in")
        self.assertEqual(ViewEntry(None, NODE_NEEDS_LOGIN), self.view.entry(handoff))
        self.assertEqual("needs_login", self.view.status()["node"])

    async def test_the_entry_and_status_warn_fourteen_days_before_the_key_expires(
        self,
    ) -> None:
        expiry = NOW + timedelta(days=10)
        helper = await self.helper(
            node("running", key_expiry=expiry.isoformat()), READY
        )
        await serving(self.view)
        handoff = Handoff("tab-1", "example.com", "Sign in")
        admitted = asyncio.ensure_future(self.view.admit(handoff))
        link = await self.opened(helper, handoff)
        await admitted
        entry = self.view.entry(handoff)
        self.assertEqual(link, entry.link)
        self.assertIsNone(entry.unavailable)
        self.assertIn("expires on 2026-11-22, in 10 days", cast("str", entry.warning))
        status = self.view.status()
        self.assertEqual(entry.warning, status["warning"])
        self.assertEqual(expiry.isoformat(), status["key_expiry"])
        self.assertNotIn("unavailable", status)

    async def test_an_unsafe_state_directory_stops_the_helper_from_starting(
        self,
    ) -> None:
        root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        root.chmod(0o700)
        marker = root / "started"
        for mode in (0o750, 0o705):
            with self.subTest(mode=oct(mode)):
                state = root / f"tailnet-{mode:o}"
                state.mkdir()
                state.chmod(mode)
                view = TailnetView(
                    FakeDriver(),
                    helper_spawner(
                        [
                            sys.executable,
                            "-I",
                            "-c",
                            "import pathlib, sys; pathlib.Path(sys.argv[1]).touch()",
                            str(marker),
                        ],
                        state_dir=state,
                    ),
                    CAPS,
                    clock=lambda: NOW,
                )
                self.addAsyncCleanup(view.close)
                handoff = Handoff("tab-1", "example.com", "Sign in")
                self.assertIsNone(await view.admit(handoff))
                self.view = view
                await self.stopped()
                self.assertFalse(marker.exists())
                self.assertEqual(ViewEntry(None, STATE_UNSAFE), view.entry(handoff))
                self.assertEqual(
                    {
                        "mode": "tailnet",
                        "node": "unsafe_state",
                        "tagged": False,
                        "unavailable": STATE_UNSAFE,
                    },
                    view.status(),
                )


def internet_sockets() -> set[str]:
    assert LSOF is not None
    listed = subprocess.run(
        [LSOF, "-a", "-p", str(os.getpid()), "-i", "-nP", "-F", "Pn"],
        capture_output=True,
        text=True,
        check=False,
    )
    return {
        line
        for line in listed.stdout.splitlines()
        if line[:1] == "n" and "->" not in line
    }


@contextmanager
def captured_descriptors(path: Path) -> Iterator[None]:
    sys.stdout.flush()
    sys.stderr.flush()
    saved = os.dup(1), os.dup(2)
    with path.open("wb") as sink:
        os.dup2(sink.fileno(), 1)
        os.dup2(sink.fileno(), 2)
        try:
            yield
        finally:
            sys.stdout.flush()
            sys.stderr.flush()
            os.dup2(saved[0], 1)
            os.dup2(saved[1], 2)
            os.close(saved[0])
            os.close(saved[1])


class TailnetBrokerTests(unittest.TestCase):
    def broker(self, spawn: HelperSpawner) -> Broker:
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.view = TailnetView(FakeDriver(), spawn, CAPS, clock=lambda: NOW)
        return Broker(
            self.root / "broker.sock",
            driver=FakeDriver(),
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
            handoff_view=self.view,
        )

    def view_status(self) -> Mapping[str, object]:
        with open_command_request(
            self.root / "broker.sock",
            session=None,
            request_id="view-status",
            operation="view.status",
            arguments={},
        ) as connection:
            receive_message(connection)
            return result_of(receive_message(connection))

    @unittest.skipUnless(LSOF, "lsof lists the process's internet sockets")
    def test_tailnet_mode_serves_nothing_on_loopback_even_while_the_node_is_down(
        self,
    ) -> None:
        helpers = InProcessHelpers()
        broker = self.broker(helpers.spawn)
        before = internet_sockets()
        with ExitStack() as stack:
            stack.enter_context(RunningBroker(broker))
            helper = helpers.accept()
            stack.callback(helper.close)
            helper.send(node("starting"))
            wait_until(lambda: self.view.report.state is NodeState.STARTING)
            self.assertIs(self.view, broker._handoff_server)
            tab_id = open_initial_tab(broker.socket_path, session="agent")
            unavailable = run_cli(
                self.root, ("handoff", "Sign in", "--timeout", "1s"), session="agent"
            )
            self.assertEqual(0, unavailable.returncode, unavailable.stderr)
            self.assertIn(f"unavailable: {NODE_OFFLINE}\n", unavailable.stdout)
            self.assertNotIn("link:", unavailable.stdout)
            self.assertTrue(
                unavailable.stdout.endswith(
                    "Once they say the view is fixed: betake handoff REASON\n"
                    "Only after the person replies: betake takeback\n"
                ),
                unavailable.stdout,
            )
            self.assertEqual(set(), internet_sockets() - before)
            self.assertEqual(NODE_OFFLINE, self.view_status()["unavailable"])
            wait_until(lambda: not broker._handoffs)
            timed_out = run_cli(self.root, ("takeback",), session="agent")
            self.assertTrue(timed_out.stdout.startswith("outcome: timed_out\n"))

            waiting = run_cli(self.root, ("handoff", "Sign in"), session="agent")
            self.assertIn(f"unavailable: {NODE_OFFLINE}\n", waiting.stdout)
            self.assertEqual(set(), internet_sockets() - before)
            helper.send(RUNNING)
            helper.send(READY)
            opening = helper.expect_message("open")
            link = f"https://{HOST}/h/{opening['handoff']}/"
            helper.send({"type": "opened", "handoff": opening["handoff"], "link": link})
            (handed_over,) = broker._handoffs.values()
            wait_until(lambda: self.view.entry(handed_over.handoff).link is not None)
            served = run_cli(self.root, ("handoff", "Sign in"), session="agent")
            self.assertEqual(0, served.returncode, served.stderr)
            self.assertIn(f"link: {link}\n", served.stdout)
            self.assertTrue(served.stdout.startswith("already handed over:"))
            self.assertEqual(set(), internet_sockets() - before)
            returned = run_cli(self.root, ("takeback",), session="agent")
            self.assertEqual(0, returned.returncode, returned.stderr)
            self.assertTrue(returned.stdout.startswith("outcome: taken_back\n"))
            self.assertIn(f"tab_id: {tab_id}\n", returned.stdout)
            self.assertEqual("taken_back", helper.expect_message("close")["outcome"])
            self.assertEqual(set(), internet_sockets() - before)

    def test_the_start_names_why_a_tagged_or_expired_node_cannot_open_the_view(
        self,
    ) -> None:
        helpers = InProcessHelpers()
        broker = self.broker(helpers.spawn)
        with RunningBroker(broker):
            helper = helpers.accept()
            self.addCleanup(helper.close)
            open_initial_tab(broker.socket_path, session="agent")
            for report, reason in (
                (node("running", tagged=True), NODE_TAGGED),
                (
                    node("running", key_expiry=(NOW - timedelta(days=1)).isoformat()),
                    NODE_KEY_EXPIRED,
                ),
                (node("starting"), NODE_OFFLINE),
            ):
                with self.subTest(reason=reason):
                    helper.send(report)
                    expected = NodeReport.parse(report)
                    wait_until(lambda expected=expected: self.view.report == expected)
                    started = run_cli(
                        self.root, ("handoff", "Sign in", "--json"), session="agent"
                    )
                    result = json.loads(started.stdout)["result"]
                    self.assertEqual(reason, result["unavailable"])
                    self.assertNotIn("link", result)
                    run_cli(self.root, ("takeback",), session="agent")

    def test_no_sign_in_link_reaches_output_results_the_journal_or_logs(
        self,
    ) -> None:
        marker_dir = Path(self.enterContext(tempfile.TemporaryDirectory()))
        marker = marker_dir / "runs"
        script = (
            "import json, os, struct, sys\n"
            "fd = int(sys.argv[sys.argv.index('-pipe-fd') + 1])\n"
            f"url = {LOGIN_URL!r}\n"
            "print('To authenticate, visit:', url, flush=True)\n"
            "print('To authenticate, visit:', url, file=sys.stderr, flush=True)\n"
            "body = json.dumps({'type': 'node', 'state': 'needs_login', "
            "'tagged': False, 'auth_url': url, "
            "'url': url}).encode()\n"
            "os.write(fd, struct.pack('!IB', len(body), 1) + body)\n"
            "with open(sys.argv[1], 'a') as runs:\n"
            "    runs.write('ran\\n')\n"
        )
        broker = self.broker(
            helper_spawner([sys.executable, "-I", "-c", script, str(marker)])
        )
        records = io.StringIO()
        handler = logging.StreamHandler(records)
        handler.setLevel(logging.DEBUG)
        logger = logging.getLogger()
        previous = logger.level
        logger.addHandler(handler)
        logger.setLevel(logging.DEBUG)
        self.addCleanup(logger.setLevel, previous)
        self.addCleanup(logger.removeHandler, handler)
        descriptors = marker_dir / "descriptors"
        with captured_descriptors(descriptors), RunningBroker(broker):
            wait_until(lambda: self.view.report.state is NodeState.NEEDS_LOGIN)
            open_initial_tab(broker.socket_path, session="agent")
            handoff = run_cli(self.root, ("handoff", "Sign in"), session="agent")
            status = self.view_status()
            printed = run_cli(self.root, ("view", "status"))
            logs = run_cli(self.root, ("logs", "export"), session="agent")
            wait_until(lambda: marker.exists() and marker.read_text().count("ran") >= 2)
        self.assertEqual(0, handoff.returncode, handoff.stderr)
        self.assertIn(f"unavailable: {NODE_NEEDS_LOGIN}\n", handoff.stdout)
        self.assertEqual(NODE_NEEDS_LOGIN, status["unavailable"])
        self.assertEqual(0, printed.returncode, printed.stderr)
        self.assertIn("node: needs_login\n", printed.stdout)
        self.assertEqual(0, logs.returncode, logs.stderr)
        self.assertIn("handoff", logs.stdout)
        self.assertGreaterEqual(marker.read_text().count("ran"), 2)
        journal = b"".join(
            path.read_bytes()
            for path in (self.root / "journal").rglob("*")
            if path.is_file()
        )
        self.assertTrue(journal)
        for name, text in (
            ("handoff output", handoff.stdout + handoff.stderr),
            ("status result", json.dumps(status)),
            ("view status output", printed.stdout + printed.stderr),
            ("logs export", logs.stdout + logs.stderr),
            ("broker logs", records.getvalue()),
            ("broker descriptors", descriptors.read_text(errors="replace")),
            ("journal", journal.decode("latin-1")),
        ):
            with self.subTest(name=name):
                self.assertNotIn(LOGIN_SECRET, text)
                self.assertNotIn("login.tailscale.com", text)

    def test_view_status_warns_fourteen_days_before_the_key_expires(self) -> None:
        helpers = InProcessHelpers()
        broker = self.broker(helpers.spawn)
        with RunningBroker(broker):
            helper = helpers.accept()
            self.addCleanup(helper.close)
            helper.send(
                node("running", key_expiry=(NOW + timedelta(days=14)).isoformat())
            )
            helper.send(READY)
            wait_until(lambda: self.view.serving)
            printed = run_cli(self.root, ("view", "status"))
        self.assertEqual(0, printed.returncode, printed.stderr)
        self.assertIn("node: running\n", printed.stdout)
        self.assertNotIn("registered", printed.stdout)
        self.assertIn(f"host: {HOST}\n", printed.stdout)
        self.assertIn(
            "warning: the tailnet node key expires on 2026-11-26, in 14 days;",
            printed.stdout,
        )
        self.assertNotIn("unavailable", printed.stdout)


if __name__ == "__main__":
    unittest.main()
