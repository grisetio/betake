from __future__ import annotations

import io
import os
import shlex
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import ExitStack, redirect_stderr
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Final
from unittest import mock

from benchmark.switch.cli import main, start_public_run, typed_confirmation
from benchmark.switch.ledger import (
    LOAD_BUDGET,
    Kind,
    PublicLedger,
    TornLedger,
    ledger_violations,
    moment,
    replay,
    require_account_home,
    round_zero_failures,
)
from benchmark.switch.public import PublicRun, sentinel_passed
from benchmark.switch.safety import Outcome, SafetyError
from benchmark.switch.sweep import live_roots
from benchmark.switch.targets import Marker, MarkerKind, Role, Target

START: Final = datetime(2026, 11, 20, 9, 0, tzinfo=UTC)
CONTROL: Final = Target(
    "control",
    "control.example",
    "none",
    Role.CONTROL,
    url="https://www.control.example/",
    marker=Marker(MarkerKind.ROLE_COUNT, "link"),
)
SHOP: Final = Target(
    "shop",
    "shop.example",
    "datadome",
    Role.PROTECTED,
    sentinel=True,
    url="https://www.shop.example/item",
    marker=Marker(MarkerKind.ROLE_COUNT, "link"),
)


class FakeClock:
    def __init__(self) -> None:
        self.time = START

    def now(self) -> datetime:
        return self.time

    def sleep(self, seconds: float) -> None:
        self.time += timedelta(seconds=seconds)


class LedgerTestCase(unittest.TestCase):
    def setUp(self) -> None:
        stack = ExitStack()
        self.addCleanup(stack.close)
        self.root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        self.ledger = stack.enter_context(PublicLedger(self.root / "public"))
        self.clock = FakeClock()

    def run_in(self, window: str | None, part: str = "B") -> PublicRun:
        return PublicRun(self.ledger, (CONTROL, SHOP), part, self.clock, window)

    def visit(
        self, run: PublicRun, target: Target, outcome: Outcome, loads: int = 1
    ) -> None:
        launch = run.launch(target, "camoufox", 0, loads)
        assert launch is not None
        self.clock.sleep(5)
        run.record_visit(
            target=target,
            engine="camoufox",
            round_index=0,
            started=launch.started,
            ended=self.clock.now(),
            loads=[
                {"site": target.site, "page_class": "ok", "at": moment(launch.started)}
            ]
            * loads,
            outcome=outcome,
            sentinel=target.sentinel,
            intent=launch.intent,
        )


class IntentTests(LedgerTestCase):
    def test_a_launch_without_a_visit_is_unknown_and_spends_its_reservation(
        self,
    ) -> None:
        run = self.run_in("w1")
        launch = run.launch(SHOP, "camoufox", 1, 5)
        assert launch is not None

        self.assertFalse(
            run.state().rules.retired_site("shop.example", self.clock.now())
        )
        self.assertEqual(LOAD_BUDGET, run.state().budget_left)

        after_crash = replay(self.ledger.records(), "w1")
        self.assertTrue(
            after_crash.rules.retired_site("shop.example", START + timedelta(days=365))
        )
        self.assertEqual(LOAD_BUDGET - 5, after_crash.budget_left)
        self.assertEqual(5, len(after_crash.loads))
        self.assertIn(
            f"B shop at {moment(launch.started)} launched without recording its "
            "visit, so it counts as unknown",
            ledger_violations(self.ledger.records(), (CONTROL, SHOP)),
        )

    def test_a_recorded_visit_settles_its_intent(self) -> None:
        run = self.run_in("w1")
        self.visit(run, CONTROL, Outcome.OK, loads=2)

        state = replay(self.ledger.records(), "w1")
        self.assertEqual(LOAD_BUDGET - 2, state.budget_left)
        self.assertFalse(state.rules.retired_site("control.example", self.clock.now()))
        self.assertEqual(set(), run.pending)


class WindowTests(LedgerTestCase):
    def test_round_zero_and_the_budget_belong_to_their_window(self) -> None:
        first = self.run_in("w1")
        self.visit(first, CONTROL, Outcome.OK, loads=3)

        self.assertEqual(
            LOAD_BUDGET - 3, replay(self.ledger.records(), "w1").budget_left
        )
        self.assertEqual(LOAD_BUDGET, replay(self.ledger.records(), "w2").budget_left)
        self.assertNotEqual(
            round_zero_failures(self.ledger.records(), (CONTROL, SHOP), "w1"),
            round_zero_failures(self.ledger.records(), (CONTROL, SHOP), "w2"),
        )

    def test_retirement_outlives_its_window(self) -> None:
        self.visit(self.run_in("w1"), SHOP, Outcome.UNKNOWN)

        later = self.run_in("w2")
        self.clock.sleep(400 * 24 * 3600)
        self.assertFalse(later.available(SHOP))

    def test_the_sentinel_must_pass_in_the_current_window(self) -> None:
        self.visit(self.run_in("w1"), SHOP, Outcome.DEGRADED)
        self.assertFalse(sentinel_passed(self.ledger.records(), "w1"))
        self.clock.sleep(600)
        self.visit(self.run_in("w1"), SHOP, Outcome.OK)

        self.assertTrue(sentinel_passed(self.ledger.records(), "w1"))
        self.assertFalse(sentinel_passed(self.ledger.records(), "w2"))
        self.run_in("w1", "C").require_sentinel_pass()
        with self.assertRaises(SafetyError):
            self.run_in("w2", "C").require_sentinel_pass()


class AcknowledgementTests(LedgerTestCase):
    def test_a_blocked_control_holds_until_the_user_acknowledges_it(self) -> None:
        run = self.run_in("w1")
        self.visit(run, CONTROL, Outcome.BLOCKED)
        self.clock.sleep(30 * 24 * 3600)
        self.assertIsNotNone(run.held_until())

        run.acknowledge("control.example")

        self.assertIsNone(run.held_until())


class Terminal(io.StringIO):
    def isatty(self) -> bool:
        return True


class TypedConfirmationTests(unittest.TestCase):
    def test_only_a_person_typing_the_site_at_a_terminal_acknowledges(self) -> None:
        prompt = io.StringIO()
        typed_confirmation("control.example", Terminal("control.example\n"), prompt)
        self.assertIn("control.example", prompt.getvalue())
        for terminal in (
            io.StringIO("control.example\n"),
            Terminal("other.example\n"),
            Terminal(""),
        ):
            with self.subTest(terminal=terminal), self.assertRaises(SafetyError):
                typed_confirmation("control.example", terminal, io.StringIO())

    def test_the_command_refuses_piped_input_before_touching_the_ledger(self) -> None:
        with (
            mock.patch("sys.stdin", io.StringIO("control.example\n")),
            mock.patch("benchmark.switch.cli.public_ledger") as ledger,
            mock.patch("benchmark.switch.cli.signal.signal"),
            redirect_stderr(io.StringIO()),
        ):
            code = main(["acknowledge", "--window", "w1", "--site", "control.example"])

        self.assertEqual(2, code)
        ledger.assert_not_called()


class TornLedgerTests(LedgerTestCase):
    def test_a_torn_last_line_is_reported_with_its_recovery(self) -> None:
        self.visit(self.run_in("w1"), CONTROL, Outcome.OK)
        intact = self.ledger.path.read_bytes()
        with self.ledger.path.open("ab") as handle:
            handle.write(b'{"kind": "vis')

        with self.assertRaises(TornLedger) as raised:
            self.ledger.records()
        command = str(raised.exception).rsplit("drop it with: ", 1)[1]
        subprocess.run(shlex.split(command), check=True)

        self.assertEqual(intact, self.ledger.path.read_bytes())
        self.assertTrue(self.ledger.records())

    def test_a_damaged_middle_line_is_refused(self) -> None:
        self.visit(self.run_in("w1"), CONTROL, Outcome.OK)
        content = self.ledger.path.read_bytes()
        self.ledger.path.write_bytes(b"not json\n" + content)

        with self.assertRaises(SafetyError) as raised:
            self.ledger.records()
        self.assertNotIsInstance(raised.exception, TornLedger)


class AccountHomeTests(unittest.TestCase):
    def test_refuses_a_home_that_is_not_the_accounts(self) -> None:
        with (
            tempfile.TemporaryDirectory() as directory,
            mock.patch.dict(os.environ, {"HOME": directory}),
            self.assertRaises(SafetyError),
        ):
            require_account_home()


class LiveRootTests(LedgerTestCase):
    def test_refuses_while_an_earlier_root_is_live_and_reaps_on_request(self) -> None:
        temporary = self.root / "tmp"
        temporary.mkdir()
        socket_root = temporary / "lwb-socket"
        socket_root.mkdir()
        process_root = temporary / "lw381-process"
        process_root.mkdir()
        (temporary / "lw381-idle").mkdir()
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        listener.bind(str(socket_root / "broker.sock"))
        listener.listen()
        self.addCleanup(listener.close)
        sleeper = subprocess.Popen(
            [sys.executable, "-c", "import time; time.sleep(60)", str(process_root)]
        )
        self.addCleanup(sleeper.kill)
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline and process_root not in live_roots(
            temporary, [str(process_root)]
        ):
            time.sleep(0.05)
        run = self.run_in("w1")

        with self.assertRaises(SafetyError):
            start_public_run(run, False, temporary)
        with redirect_stderr(io.StringIO()):
            start_public_run(run, True, temporary)

        self.assertIsNotNone(sleeper.wait(10))
        reaped = [
            record
            for record in self.ledger.records()
            if record["kind"] == Kind.REAP.value
        ]
        self.assertEqual([2], [record["roots"] for record in reaped])


if __name__ == "__main__":
    unittest.main()
