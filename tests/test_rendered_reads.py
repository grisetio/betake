from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverChildFrame,
    DriverRenderedText,
    DriverTab,
    DriverTextChunk,
)
from live_web.protocol import MAX_FRAME_BYTES
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    run_cli,
    seed_credential_file,
)


class RenderedReadContractTests(unittest.TestCase):
    credential = "66" * 32

    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        *,
        credentials: tuple[WorkspaceCredential, ...] | None = None,
        administrator_credential: str | None = None,
    ) -> Broker:
        if credentials is None:
            credentials = (
                WorkspaceCredential.create(
                    principal="researcher",
                    workspace_id="workspace-1",
                    credential=self.credential,
                ),
            )
        administrator_credentials = (
            AdministratorCredential.create(
                principal="test-administrator",
                credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
            ),
            *(
                ()
                if administrator_credential is None
                else (
                    AdministratorCredential.create(
                        principal="local-administrator",
                        credential=administrator_credential,
                    ),
                )
            ),
        )
        return Broker(
            root / "broker.sock",
            credentials=credentials,
            administrator_credentials=administrator_credentials,
            driver=driver,
        )

    def seed_workspace_credential(self, root: Path) -> Path:
        return seed_credential_file(root / "workspace.credential", self.credential)

    def test_read_returns_normalized_document_and_child_frames_in_order(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = self.seed_workspace_credential(root)
            driver = FakeDriver()
            driver.rendered_text = DriverRenderedText(
                (
                    DriverTextChunk("Top\r\n\0"),
                    DriverChildFrame(
                        DriverRenderedText((DriverTextChunk("Child\rline\0"),))
                    ),
                    DriverChildFrame(None),
                    DriverTextChunk("Bottom\0\r\nBelow the fold"),
                )
            )
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("read", "--json"),
                    credential_path=credential_path,
                )

        expected = (
            "Top\n"
            "[frame 1]\n"
            "Child\nline\n"
            "[/frame 1]\n"
            "[frame 2 unavailable]\n"
            "Bottom\nBelow the fold"
        )
        self.assertEqual(0, completed.returncode)
        self.assertEqual("", completed.stderr)
        self.assertEqual(
            {"content": expected},
            json.loads(completed.stdout)["result"],
        )
        self.assertEqual(["tab-1"], driver.read_text_calls)

    def test_default_read_truncates_at_a_complete_line_and_reports_recovery(
        self,
    ) -> None:
        text = "a" * 10_000 + "\n" + "b" * 10_000
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = self.seed_workspace_credential(root)
            driver = FakeDriver()
            driver.rendered_text = DriverRenderedText((DriverTextChunk(text),))
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("read",),
                    credential_path=credential_path,
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual("a" * 10_000 + "\n", completed.stdout)
        self.assertEqual(
            "output_truncated: returned 10001 of 20001 UTF-8 bytes\n"
            "Try:\n"
            "  live-web read --full\n",
            completed.stderr,
        )

    def test_long_line_truncation_stops_at_a_valid_unicode_boundary(self) -> None:
        text = "a" + "é" * 9_000
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = self.seed_workspace_credential(root)
            driver = FakeDriver()
            driver.rendered_text = DriverRenderedText((DriverTextChunk(text),))
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("read", "--json"),
                    credential_path=credential_path,
                )

        result = json.loads(completed.stdout)["result"]
        self.assertEqual(0, completed.returncode)
        self.assertEqual("", completed.stderr)
        self.assertEqual(True, result["truncated"])
        self.assertEqual(["live-web read --full"], result["recovery"])
        self.assertEqual(16_383, result["returned_bytes"])
        self.assertEqual(len(text.encode("utf-8")), result["total_bytes"])
        self.assertEqual("a" + "é" * 8_191, result["content"])

    def test_full_read_removes_the_default_presentation_bound(self) -> None:
        text = "é" * 9_000
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = self.seed_workspace_credential(root)
            driver = FakeDriver()
            driver.rendered_text = DriverRenderedText((DriverTextChunk(text),))
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("read", "--full"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual(text, completed.stdout)
        self.assertEqual("", completed.stderr)

    def test_full_read_over_the_hard_ceiling_has_no_partial_stdout(self) -> None:
        text = "x" * (16 * 1024 * 1024 + 1)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = self.seed_workspace_credential(root)
            driver = FakeDriver()
            driver.rendered_text = DriverRenderedText((DriverTextChunk(text),))
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("read", "--full"),
                    credential_path=credential_path,
                )

        self.assertEqual(1, completed.returncode)
        self.assertEqual("", completed.stdout)
        self.assertEqual(
            "output_too_large: full output exceeds the 16 MiB ceiling; narrow the request\n",
            completed.stderr,
        )

    def test_default_list_over_full_ceiling_still_truncates_successfully(self) -> None:
        admin_credential = "large-default-list-admin"
        credentials = tuple(
            WorkspaceCredential.create(
                principal=f"principal-{index}-" + "x" * 170_000,
                workspace_id=f"workspace-{index}",
                credential=f"credential-{index}",
            )
            for index in range(101)
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "admin.credential", admin_credential
            )
            broker = self.broker(
                root,
                FakeDriver(),
                credentials=credentials,
                administrator_credential=admin_credential,
            )
            with RunningBroker(broker):
                completed = run_cli(
                    root,
                    ("admin", "workspace", "list", "--json"),
                    credential_path=credential_path,
                    administrator_tty=True,
                )
                full = run_cli(
                    root,
                    ("admin", "workspace", "list", "--full"),
                    credential_path=credential_path,
                    administrator_tty=True,
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual("", completed.stderr)
        result = json.loads(completed.stdout)["result"]
        self.assertEqual(100, len(result["workspaces"]))
        self.assertEqual(True, result["truncated"])
        self.assertGreater(result["returned_bytes"], 16 * 1024 * 1024)
        self.assertEqual(1, full.returncode)
        self.assertEqual(
            "output_too_large: full output exceeds the 16 MiB ceiling; narrow the request\n",
            full.stdout,
        )
        self.assertEqual("", full.stderr)

    def test_default_list_above_the_frame_limit_fails_and_records_failed_status(
        self,
    ) -> None:
        class OversizedTabDriver(FakeDriver):
            async def create_tab(self, url: str | None = None) -> DriverTab:
                return self._new_tab("x" * MAX_FRAME_BYTES, "")

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = self.seed_workspace_credential(root)
            with RunningBroker(self.broker(root, OversizedTabDriver())):
                completed = run_cli(
                    root,
                    ("tab", "list", "--json"),
                    credential_path=credential_path,
                )
                response = json.loads(completed.stdout)
                status = run_cli(
                    root,
                    (
                        "request",
                        "status",
                        response["request_id"],
                        "--json",
                    ),
                    credential_path=credential_path,
                )

        self.assertEqual(1, completed.returncode)
        self.assertEqual("", completed.stderr)
        self.assertEqual("failed", response["status"])
        self.assertEqual("output_too_large", response["error"]["code"])
        self.assertEqual(
            "result exceeds the 64 MiB protocol frame limit; narrow the request",
            response["error"]["detail"],
        )
        self.assertEqual(0, status.returncode)
        self.assertEqual(
            {
                "request_id": response["request_id"],
                "status": "failed",
            },
            json.loads(status.stdout)["result"],
        )

    def test_warning_from_oversized_result_is_delivered_on_next_command(self) -> None:
        class WarningOversizedDriver(FakeDriver):
            return_oversized_url = True

            async def get_url(self, tab_id: str) -> str:
                if self.return_oversized_url:
                    self.return_oversized_url = False
                    await self.emit_page(tab_id)
                    return "x" * MAX_FRAME_BYTES
                return await super().get_url(tab_id)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = self.seed_workspace_credential(root)
            driver = WarningOversizedDriver()
            with RunningBroker(self.broker(root, driver)):
                run_cli(root, ("tab", "list"), credential_path=credential_path)
                for _ in range(7):
                    run_cli(root, ("tab", "new"), credential_path=credential_path)
                oversized = run_cli(
                    root,
                    ("get", "url", "--json"),
                    credential_path=credential_path,
                )
                next_command = run_cli(
                    root,
                    ("get", "url", "--json"),
                    credential_path=credential_path,
                )
                following_command = run_cli(
                    root,
                    ("get", "url", "--json"),
                    credential_path=credential_path,
                )

        oversized_response = json.loads(oversized.stdout)
        next_response = json.loads(next_command.stdout)
        following_response = json.loads(following_command.stdout)
        self.assertEqual("output_too_large", oversized_response["error"]["code"])
        self.assertNotIn("warnings", oversized_response)
        self.assertEqual(
            ["popup_closed_tab_limit"],
            [warning["code"] for warning in next_response["warnings"]],
        )
        self.assertNotIn("warnings", following_response)

    def test_default_list_returns_one_hundred_items_with_truncation_metadata(
        self,
    ) -> None:
        admin_credential = "rendered-read-admin"
        credentials = tuple(
            WorkspaceCredential.create(
                principal=f"principal-{index}",
                workspace_id=f"workspace-{index}",
                credential=f"credential-{index}",
            )
            for index in range(101)
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "admin.credential", admin_credential
            )
            broker = self.broker(
                root,
                FakeDriver(),
                credentials=credentials,
                administrator_credential=admin_credential,
            )
            with RunningBroker(broker):
                completed = run_cli(
                    root,
                    ("admin", "workspace", "list", "--json"),
                    credential_path=credential_path,
                    administrator_tty=True,
                )
                full = run_cli(
                    root,
                    ("admin", "workspace", "list", "--full", "--json"),
                    credential_path=credential_path,
                    administrator_tty=True,
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual("", completed.stderr)
        result = json.loads(completed.stdout)["result"]
        self.assertEqual(100, len(result["workspaces"]))
        self.assertEqual(True, result["truncated"])
        self.assertEqual(100, result["returned_items"])
        self.assertEqual(101, result["total_items"])
        self.assertLess(result["returned_bytes"], result["total_bytes"])
        self.assertEqual(["live-web admin workspace list --full"], result["recovery"])
        full_result = json.loads(full.stdout)["result"]
        self.assertEqual(0, full.returncode)
        self.assertEqual(101, len(full_result["workspaces"]))
        self.assertNotIn("truncated", full_result)
        self.assertNotIn("recovery", full_result)


if __name__ == "__main__":
    unittest.main()
