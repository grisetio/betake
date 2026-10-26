from __future__ import annotations

import json
import os
import signal
import socket
import time
import unittest
from pathlib import Path
from typing import cast

from live_web.browser_processes import ProcessRecord, PsProcessTable
from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import (
    SMOKE_ENV,
    CamoufoxLiveHarness,
    snapshot_ref,
)


def refused_loopback_url() -> str:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    return f"http://127.0.0.1:{port}/"


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox recovery tests",
)
class CamoufoxRecoveryTests(CamoufoxLiveHarness, unittest.TestCase):
    def tab_ids(self, session: Path) -> list[str]:
        tabs = self.session_result(session, "tab", "list")["tabs"]
        return [
            cast("dict[str, str]", tab)["tab_id"] for tab in cast("list[object]", tabs)
        ]

    def browser_state(self, admin_path: Path) -> str:
        completed = self.admin_cli(admin_path, "status")
        return json.loads(completed.stdout)["result"]["browser_state"]

    def test_navigation_failures_are_typed_and_leave_the_browser_in_place(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        failing_urls = {
            "connection_refused": refused_loopback_url(),
            "name_not_resolved": "http://live-web-unresolvable.invalid/",
        }
        with RunningBroker(self.broker(), start_browser=False) as running:
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", self.pages.index_url)
            tabs = self.tab_ids(session)
            generation = running.broker._browser_generation

            for reason, url in failing_urls.items():
                with self.subTest(reason=reason):
                    error = self.session_error(session, "open", url)

                    self.assertEqual("navigation_failed", error["code"])
                    self.assertIn(reason, cast("str", error["detail"]))
                    self.assertEqual(tabs, self.tab_ids(session))
                    self.assertEqual(generation, running.broker._browser_generation)
                    self.assertEqual("running", self.browser_state(admin_path))

            self.session_result(session, "open", self.pages.next_url)
            self.assertEqual(
                {"url": self.pages.next_url},
                self.session_result(session, "get", "url"),
            )
            self.assertEqual(tabs, self.tab_ids(session))
            self.assertEqual(generation, running.broker._browser_generation)
            self.stop_browser(admin_path)

    def test_select_and_check_reject_wrong_targets_without_recovery(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False) as running:
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", self.pages.recovery_url)
            snapshot = cast(
                "str",
                self.session_result(session, "snapshot", "-i")["content"],
            )
            custom = snapshot_ref(snapshot, "Custom choice")
            native = snapshot_ref(snapshot, "Native choice")
            plain = snapshot_ref(snapshot, "Plain button")
            tabs = self.tab_ids(session)
            generation = running.broker._browser_generation

            custom_error = self.session_error(
                session, "select", f"@{custom}", "two"
            )
            check_error = self.session_error(session, "check", f"@{plain}")

            self.assertEqual("invalid_target", custom_error["code"])
            self.assertEqual("invalid_target", check_error["code"])
            self.assertEqual(generation, running.broker._browser_generation)
            self.assertEqual(tabs, self.tab_ids(session))
            self.assertEqual("running", self.browser_state(admin_path))

            self.assertEqual(
                {"changed": False},
                self.session_result(session, "select", f"@{native}", "two"),
            )
            self.session_result(session, "wait", "--text", "selected-two")
            self.assertEqual(generation, running.broker._browser_generation)
            self.stop_browser(admin_path)

    def profile_browser_tree(self) -> dict[int, str]:
        records = [
            record for record in PsProcessTable().snapshot() if not record.defunct
        ]
        arguments = {
            f" -profile {path}"
            for path in (str(self.profile_dir), str(self.profile_dir.resolve()))
        }
        children: dict[int, list[ProcessRecord]] = {}
        for record in records:
            children.setdefault(record.parent_pid, []).append(record)
        pending = [
            record
            for record in records
            if any(
                record.command.endswith(argument) or f"{argument} " in record.command
                for argument in arguments
            )
        ]
        tree: dict[int, str] = {}
        while pending:
            record = pending.pop()
            if record.pid not in tree:
                tree[record.pid] = record.started
                pending.extend(children.get(record.pid, ()))
        return tree

    def alive(self, tree: dict[int, str]) -> set[int]:
        return {
            record.pid
            for record in PsProcessTable().snapshot()
            if not record.defunct and tree.get(record.pid) == record.started
        }

    def test_a_killed_browser_comes_back_with_each_tab_at_its_last_url(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False) as running:
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "open", self.pages.index_url)
            self.session_result(session, "tab", "new", self.pages.next_url)
            tab_ids = self.tab_ids(session)
            generation = running.broker._browser_generation

            for pid in self.profile_browser_tree():
                os.kill(pid, signal.SIGKILL)
            deadline = time.monotonic() + 90
            while (
                running.broker._browser_generation == generation
                or self.browser_state(admin_path) != "running"
            ):
                self.assertLess(time.monotonic(), deadline, "browser did not restart")
                time.sleep(0.5)

            first = json.loads(self.cli(session, "tab", "list", "--json").stdout)
            listed = cast("list[dict[str, object]]", first["result"]["tabs"])
            self.assertEqual(
                [(tab_id, False) for tab_id in tab_ids],
                [(tab["tab_id"], tab.get("loaded", True)) for tab in listed],
            )
            (warning,) = first["warnings"]
            self.assertEqual("browser_restarted", warning["code"])
            self.assertEqual(tab_ids, warning["tab_ids"])
            read = self.session_result(session, "read")
            self.assertIn("next", cast("str", read["content"]))
            self.assertEqual(
                {"url": self.pages.next_url},
                self.session_result(session, "get", "url"),
            )
            self.assertEqual(
                {"url": self.pages.index_url},
                self.session_result(session, "get", "url", "--tab", tab_ids[0]),
            )
            self.assertEqual(tab_ids, self.tab_ids(session))
            self.stop_browser(admin_path)

    def test_closing_the_broker_without_a_stop_removes_the_browser_and_frees_the_profile(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            tree = self.profile_browser_tree()
            self.assertTrue(tree)
            self.assertEqual(set(tree), self.alive(tree))

        self.assertEqual(set(), self.alive(tree))
        self.assertEqual({}, self.profile_browser_tree())
        self.assertFalse((self.root / "profile-authority.json").exists())

        session = None
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "open", self.pages.index_url)
            self.assertEqual(
                {"url": self.pages.index_url},
                self.session_result(session, "get", "url"),
            )
            second = self.profile_browser_tree()

        self.assertTrue(second)
        self.assertEqual(set(), self.alive(second))
        self.assertEqual(set(), set(second) & set(tree))


if __name__ == "__main__":
    unittest.main()
