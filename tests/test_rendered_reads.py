from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from betake.broker import Broker
from betake.driver import (
    DriverChildFrame,
    DriverRenderedText,
    DriverTab,
    DriverTextChunk,
)
from betake.page_text import PageText
from betake.protocol import MAX_FRAME_BYTES
from betake.read_refs import MAIN_TEXT_PROBE_MS
from betake.reference import page_text_notice
from tests.broker_client import (
    run_cli,
)
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    main_text_waits,
)


class RenderedReadContractTests(unittest.TestCase):
    def broker(self, root: Path, driver: FakeDriver) -> Broker:
        return Broker(root / "broker.sock", driver=driver)

    def test_read_returns_normalized_document_and_child_frames_in_order(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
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

    def test_a_page_without_text_is_read_with_a_notice(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(root, ("read", "--json"))
                plain = run_cli(root, ("read",))

        self.assertEqual(
            {"content": "", "page_text": "empty"},
            json.loads(completed.stdout)["result"],
        )
        self.assertEqual(page_text_notice(PageText.EMPTY) + "\n", plain.stdout)

    def test_a_read_of_a_page_without_text_waits_once_for_its_main_text(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            driver.requests_pending = 1
            driver.arriving_text = (
                DriverRenderedText((DriverTextChunk("Late Section\n"),)),
                {"text": 12, "main": 12, "complete": True},
            )
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(root, ("read", "--json"))

        self.assertEqual(
            {"content": "Late Section\n"}, json.loads(completed.stdout)["result"]
        )
        self.assertEqual(1, len(driver.settle_calls))
        self.assertEqual(1, len(main_text_waits(driver)))

    def test_a_read_of_a_quiet_page_without_text_does_not_wait(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            driver.main_text = {"text": 0, "main": 0, "complete": True}
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(root, ("read", "--json"))

        self.assertEqual("empty", json.loads(completed.stdout)["result"]["page_text"])
        self.assertEqual([MAIN_TEXT_PROBE_MS], main_text_waits(driver))

    def test_a_page_showing_only_its_chrome_is_read_with_a_notice(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            driver.rendered_text = DriverRenderedText((DriverTextChunk("Home\n"),))
            driver.main_text = {"text": 4, "main": 0, "complete": True}
            with RunningBroker(self.broker(root, driver)):
                plain = run_cli(root, ("read",))

        self.assertEqual(
            "Home\n" + page_text_notice(PageText.CHROME_ONLY) + "\n", plain.stdout
        )

    def test_default_read_truncates_at_a_complete_line_and_reports_recovery(
        self,
    ) -> None:
        text = "a" * 10_000 + "\n" + "b" * 10_000
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            driver.rendered_text = DriverRenderedText((DriverTextChunk(text),))
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("read",),
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual("a" * 10_000 + "\n", completed.stdout)
        self.assertEqual(
            "output_truncated: returned 10001 of 20001 UTF-8 bytes\n"
            "Try:\n"
            "  betake read --full\n",
            completed.stderr,
        )

    def test_long_line_truncation_stops_at_a_valid_unicode_boundary(self) -> None:
        text = "a" + "é" * 9_000
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            driver.rendered_text = DriverRenderedText((DriverTextChunk(text),))
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("read", "--json"),
                )

        result = json.loads(completed.stdout)["result"]
        self.assertEqual(0, completed.returncode)
        self.assertEqual("", completed.stderr)
        self.assertEqual(True, result["truncated"])
        self.assertEqual(["betake read --full"], result["recovery"])
        self.assertEqual(16_383, result["returned_bytes"])
        self.assertEqual(len(text.encode("utf-8")), result["total_bytes"])
        self.assertEqual("a" + "é" * 8_191, result["content"])

    def test_full_read_removes_the_default_presentation_bound(self) -> None:
        text = "é" * 9_000
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            driver.rendered_text = DriverRenderedText((DriverTextChunk(text),))
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("read", "--full"),
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual(text + "\n", completed.stdout)
        self.assertEqual("", completed.stderr)

    def test_full_read_over_the_hard_ceiling_has_no_partial_stdout(self) -> None:
        text = "x" * (16 * 1024 * 1024 + 1)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            driver.rendered_text = DriverRenderedText((DriverTextChunk(text),))
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("read", "--full"),
                )

        self.assertEqual(1, completed.returncode)
        self.assertEqual("", completed.stdout)
        self.assertEqual(
            "output_too_large: full output exceeds the 16 MiB ceiling; narrow the request\n",
            completed.stderr,
        )

    def test_default_list_above_the_frame_limit_fails_and_records_failed_status(
        self,
    ) -> None:
        class OversizedTabDriver(FakeDriver):
            async def create_tab(
                self,
                url: str | None = None,
                *,
                tab_id: str | None = None,
                jar: str | None = None,
            ) -> DriverTab:
                return self._new_tab("x" * MAX_FRAME_BYTES, "")

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, OversizedTabDriver())):
                completed = run_cli(
                    root,
                    ("tab", "list", "--json"),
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
            driver = WarningOversizedDriver()
            with RunningBroker(self.broker(root, driver)):
                run_cli(root, ("tab", "list"))
                for _ in range(7):
                    run_cli(root, ("tab", "new"))
                oversized = run_cli(
                    root,
                    ("get", "url", "--json"),
                )
                next_command = run_cli(
                    root,
                    ("get", "url", "--json"),
                )
                following_command = run_cli(
                    root,
                    ("get", "url", "--json"),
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


if __name__ == "__main__":
    unittest.main()
