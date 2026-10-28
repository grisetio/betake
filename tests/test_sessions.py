from __future__ import annotations

import json
import socket
import subprocess
import tempfile
import unittest
from collections.abc import Callable
from pathlib import Path

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
)
from live_web.journal import OperationalJournal, SQLiteJournal
from live_web.protocol import encode_frame
from live_web.session import DEFAULT_SESSION_ID, SESSION_ENVIRONMENT_VARIABLE
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    DEFAULT_WORKSPACE_ID,
    FakeDriver,
    RunningBroker,
    open_command_request,
    open_initial_tab,
    receive_message,
    run_cli,
    seed_credential_file,
    workspace_id_for,
)

FIRST = "first"
SECOND = "second"


def first_reply(socket_path: Path, **fields: object) -> dict[str, object]:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(2)
        connection.connect(str(socket_path))
        connection.sendall(
            encode_frame(
                {
                    "type": "hello",
                    "protocol": {"major": 1, "minors": [0]},
                    "role": "command",
                    **fields,
                }
            )
        )
        return receive_message(connection)


def button_snapshot() -> DriverPageSnapshot:
    return DriverPageSnapshot(
        "https://example.test/",
        DriverSnapshotDocument(
            (
                DriverAccessibilityNode(
                    "button", "Action", target=object(), interactive=True
                ),
            )
        ),
    )


class SessionContractTests(unittest.TestCase):
    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        journal_factory: Callable[[], OperationalJournal] | None = None,
    ) -> Broker:
        return Broker(
            root / "broker.sock",
            driver=driver,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
            journal_factory=journal_factory,
        )

    def tab_ids(self, root: Path, session: str | None) -> list[str]:
        listed = run_cli(root, ("tab", "list", "--json"), session=session)
        self.assertEqual(0, listed.returncode, listed.stderr)
        return [tab["tab_id"] for tab in json.loads(listed.stdout)["result"]["tabs"]]

    def error_of(
        self, completed: subprocess.CompletedProcess[str]
    ) -> dict[str, object]:
        response = json.loads(completed.stdout)
        self.assertEqual("failed", response["status"])
        return response["error"]

    def test_two_sessions_get_disjoint_tabs(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, FakeDriver())):
                first_initial = self.tab_ids(root, FIRST)
                second_initial = self.tab_ids(root, SECOND)
                run_cli(root, ("tab", "new"), session=FIRST)
                first_after = self.tab_ids(root, FIRST)
                second_after = self.tab_ids(root, SECOND)

        self.assertEqual(["tab-1"], first_initial)
        self.assertEqual(["tab-2"], second_initial)
        self.assertEqual(["tab-1", "tab-3"], first_after)
        self.assertEqual(["tab-2"], second_after)
        self.assertFalse(set(first_after) & set(second_after))

    def test_another_sessions_tab_id_fails_like_a_nonexistent_one(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, FakeDriver())):
                self.tab_ids(root, FIRST)
                self.tab_ids(root, SECOND)
                foreign = run_cli(
                    root, ("get", "url", "--tab", "tab-1", "--json"), session=SECOND
                )
                missing = run_cli(
                    root, ("get", "url", "--tab", "tab-99", "--json"), session=SECOND
                )
                foreign_close = run_cli(
                    root, ("tab", "close", "tab-1", "--json"), session=SECOND
                )
                missing_close = run_cli(
                    root, ("tab", "close", "tab-99", "--json"), session=SECOND
                )
                still_open = self.tab_ids(root, FIRST)

        self.assertEqual("not_found", self.error_of(foreign)["code"])
        self.assertEqual(self.error_of(missing), self.error_of(foreign))
        self.assertEqual(self.error_of(missing_close), self.error_of(foreign_close))
        self.assertEqual(["tab-1"], still_open)

    def test_another_sessions_ref_fails_like_a_nonexistent_one(self) -> None:
        driver = FakeDriver()
        driver.page_snapshot = button_snapshot()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                observed = run_cli(root, ("snapshot",), session=FIRST)
                self.tab_ids(root, SECOND)
                foreign = run_cli(root, ("read", "@e1", "--json"), session=SECOND)
                missing = run_cli(root, ("read", "@e999", "--json"), session=SECOND)
                foreign_click = run_cli(
                    root, ("click", "@e1", "--json"), session=SECOND
                )
                missing_click = run_cli(
                    root, ("click", "@e999", "--json"), session=SECOND
                )
                own = run_cli(root, ("read", "@e1", "--json"), session=FIRST)

        self.assertIn("[ref=e1]", observed.stdout)
        self.assertEqual("not_found", self.error_of(foreign)["code"])
        self.assertEqual(self.error_of(missing), self.error_of(foreign))
        self.assertEqual(self.error_of(missing_click), self.error_of(foreign_click))
        self.assertEqual(0, own.returncode, own.stderr)
        self.assertEqual([], driver.action_calls)

    def test_unset_session_variable_maps_to_the_single_default_session(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, FakeDriver())):
                self.tab_ids(root, None)
                run_cli(root, ("tab", "new"))
                unset_tabs = self.tab_ids(root, None)
                named_tabs = self.tab_ids(root, FIRST)
                welcome = first_reply(root / "broker.sock")

        self.assertEqual(["tab-1", "tab-2"], unset_tabs)
        self.assertEqual(["tab-3"], named_tabs)
        self.assertEqual({"id": DEFAULT_SESSION_ID}, welcome["session"])
        self.assertEqual("session", welcome["authority"])
        self.assertEqual(DEFAULT_SESSION_ID, DEFAULT_WORKSPACE_ID)
        self.assertEqual("LIVE_WEB_SESSION", SESSION_ENVIRONMENT_VARIABLE)

    def test_distinct_session_names_never_collide_with_the_default(self) -> None:
        identifiers = {workspace_id_for(name) for name in ("a", "b", "default")}
        self.assertEqual(3, len(identifiers))
        self.assertNotIn(DEFAULT_SESSION_ID, identifiers)

    def test_agent_commands_succeed_with_no_credential_configured(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, FakeDriver())):
                opened = run_cli(root, ("open", "https://example.test/", "--json"))
                title = run_cli(root, ("get", "title", "--json"))
                logs = run_cli(root, ("logs", "--json"))

        self.assertEqual(0, opened.returncode, opened.stderr)
        self.assertEqual(0, title.returncode, title.stderr)
        self.assertNotEqual("authentication_failed", logs.stdout)
        self.assertNotIn("credential", opened.stderr + title.stderr)

    def test_operator_command_without_the_administrator_credential_is_refused(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            wrong = seed_credential_file(root / "wrong.credential", "wrong-secret")
            with RunningBroker(self.broker(root, FakeDriver())):
                without = run_cli(root, ("admin", "status", "--json"))
                with_session = run_cli(
                    root, ("admin", "status", "--json"), session=FIRST
                )
                with_wrong = run_cli(
                    root, ("admin", "status", "--json"), credential_path=wrong
                )
                with open_command_request(
                    root / "broker.sock",
                    session=FIRST,
                    request_id="session-calls-admin",
                    operation="admin.status",
                    arguments={},
                ) as connection:
                    receive_message(connection)
                    smuggled = receive_message(connection)
                with open_command_request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    request_id="admin-status",
                    operation="admin.status",
                    arguments={},
                ) as connection:
                    receive_message(connection)
                    allowed = receive_message(connection)

        self.assertNotEqual(0, without.returncode)
        self.assertNotEqual(0, with_session.returncode)
        self.assertNotEqual(0, with_wrong.returncode)
        self.assertEqual("failed", smuggled["status"])
        self.assertEqual("succeeded", allowed["status"])

    def test_session_credential_pair_is_rejected_at_the_handshake(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, FakeDriver())):
                answer = first_reply(
                    root / "broker.sock",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    session=FIRST,
                )

        self.assertEqual("error", answer["type"])
        self.assertIn("invalid_handshake", str(answer["error"]))

    def test_invalid_session_values_are_refused_before_any_command(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                refused = [
                    run_cli(root, ("tab", "list", "--json"), session=value)
                    for value in ("x" * 257, "bad\tname", "new\nline")
                ]
                tabs = self.tab_ids(root, None)

        for completed in refused:
            self.assertEqual(1, completed.returncode)
            self.assertIn("invalid_session", completed.stdout + completed.stderr)
        self.assertEqual(["tab-1"], tabs)
        self.assertEqual(1, driver.create_tab_calls)

    def test_request_status_is_private_to_the_session_that_made_the_request(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, FakeDriver())):
                made = run_cli(root, ("get", "title", "--json"), session=FIRST)
                request_id = json.loads(made.stdout)["request_id"]
                own = run_cli(
                    root, ("request", "status", request_id, "--json"), session=FIRST
                )
                foreign = run_cli(
                    root, ("request", "status", request_id, "--json"), session=SECOND
                )
                missing = run_cli(
                    root,
                    ("request", "status", "no-such-request", "--json"),
                    session=SECOND,
                )

        self.assertEqual(0, own.returncode, own.stderr)
        self.assertEqual("not_found", self.error_of(foreign)["code"])
        self.assertEqual(self.error_of(missing), self.error_of(foreign))

    def test_logs_are_scoped_to_the_calling_session(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = self.broker(
                root,
                FakeDriver(),
                journal_factory=lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker):
                run_cli(root, ("get", "title"), session=FIRST)
                run_cli(root, ("get", "url"), session=SECOND)
                first_logs = run_cli(root, ("logs", "--json"), session=FIRST)
                second_logs = run_cli(root, ("logs", "--json"), session=SECOND)

        first_operations = {
            record.get("operation")
            for record in json.loads(first_logs.stdout)["result"]["records"]
        }
        second_operations = {
            record.get("operation")
            for record in json.loads(second_logs.stdout)["result"]["records"]
        }
        self.assertIn("page.get_title", first_operations)
        self.assertNotIn("page.get_url", first_operations)
        self.assertIn("page.get_url", second_operations)
        self.assertNotIn("page.get_title", second_operations)
        for logs in (first_logs, second_logs):
            for record in json.loads(logs.stdout)["result"]["records"]:
                self.assertNotIn("workspace_id", record)
                self.assertNotIn("workspace", record.get("scope_kind", ""))

    def test_each_session_has_its_own_tab_limit(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, FakeDriver())):
                open_initial_tab(root / "broker.sock", session=FIRST)
                limit = json.loads(
                    run_cli(root, ("tab", "list", "--json"), session=FIRST).stdout
                )["result"]["limit"]
                for _ in range(limit - 1):
                    run_cli(root, ("tab", "new"), session=FIRST)
                refused = run_cli(root, ("tab", "new", "--json"), session=FIRST)
                other = run_cli(root, ("tab", "new", "--json"), session=SECOND)

        self.assertEqual("tab_limit_reached", self.error_of(refused)["code"])
        self.assertIn("session", str(self.error_of(refused)["detail"]))
        self.assertNotIn("workspace", str(self.error_of(refused)["detail"]))
        self.assertEqual(0, other.returncode, other.stderr)

    def test_restart_notice_names_the_session_and_only_reaches_sessions_with_tabs(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            administrator = seed_credential_file(
                root / "admin.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
            )
            with RunningBroker(self.broker(root, FakeDriver())):
                self.tab_ids(root, FIRST)
                run_cli(
                    root, ("admin", "browser", "stop"), credential_path=administrator
                )
                run_cli(
                    root, ("admin", "browser", "start"), credential_path=administrator
                )
                notified = run_cli(root, ("tab", "list", "--json"), session=FIRST)
                newcomer = run_cli(root, ("tab", "list", "--json"), session=SECOND)

        warnings = json.loads(notified.stdout)["warnings"]
        self.assertEqual(["browser_restarted"], [w["code"] for w in warnings])
        self.assertIn("session", warnings[0]["detail"])
        self.assertNotIn("workspace", warnings[0]["detail"])
        self.assertNotIn("warnings", json.loads(newcomer.stdout))

    def test_agent_surface_never_mentions_workspaces_or_credentials(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, FakeDriver())):
                failures = [
                    run_cli(root, ("get", "url", "--tab", "tab-99"), session=FIRST),
                    run_cli(root, ("read", "@e9"), session=FIRST),
                    run_cli(root, ("tab", "list"), session="x" * 300),
                ]

        for completed in failures:
            text = (completed.stdout + completed.stderr).lower()
            self.assertNotIn("workspace", text)
            self.assertNotIn("credential", text)


if __name__ == "__main__":
    unittest.main()
