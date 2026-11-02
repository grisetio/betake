from __future__ import annotations

import asyncio
import sys
import tempfile
import unittest
from pathlib import Path

from live_web.handoff_notice import (
    HandoffAnswer,
    HandoffNotice,
    MacAlert,
    alert_script,
)


class AlertTests(unittest.TestCase):
    def notice(self, reason: str = "Sign in with your password") -> HandoffNotice:
        return HandoffNotice(
            "example.com", reason, 600, "http://127.0.0.1:1/h/secret-token/"
        )

    def test_notice_repr_keeps_the_url_out(self) -> None:
        self.assertNotIn("secret-token", repr(self.notice()))

    def test_agent_reason_cannot_escape_the_applescript_string(self) -> None:
        script = alert_script(
            self.notice('quote " backslash \\ newline\n" & (do shell script "x")')
        )
        self.assertIn(
            '"quote \\" backslash \\\\ newline \\" & (do shell script \\"x\\")"',
            script,
        )
        self.assertEqual(6, script.count("\n"))
        self.assertIn('open location "http://127.0.0.1:1/h/secret-token/"', script)
        self.assertIn("giving up after 600", script)

    def test_only_open_opens_the_page_and_each_answer_is_reported(self) -> None:
        script = alert_script(self.notice())
        self.assertIn('buttons {"Decline", "Open"} default button "Open"', script)
        self.assertNotIn("Later", script)
        opening = script.index("open location")
        self.assertLess(script.index('return "declined"'), opening)
        self.assertLess(script.index('return "unanswered"'), opening)
        self.assertGreater(script.index('return "opened"'), opening)

    def fake_osascript(self, root: Path, stdout: str, status: int = 0) -> Path:
        record = root / "record"
        executable = root / "osascript"
        executable.write_text(
            f"#!{sys.executable}\n"
            "import sys\n"
            f"with open({str(record)!r}, 'w') as out:\n"
            "    out.write(repr(sys.argv) + '\\n' + sys.stdin.read())\n"
            f"sys.stdout.write({stdout!r})\n"
            f"sys.exit({status})\n",
            encoding="utf-8",
        )
        executable.chmod(0o700)
        return executable

    def test_mac_alert_returns_the_users_answer_with_the_url_on_stdin_only(
        self,
    ) -> None:
        for stdout, status, expected in (
            ("declined\n", 0, HandoffAnswer.DECLINED),
            ("opened\n", 0, HandoffAnswer.OPENED),
            ("unanswered\n", 0, HandoffAnswer.UNANSWERED),
            ("Decline\n", 0, HandoffAnswer.UNANSWERED),
            ("declined\n", 1, HandoffAnswer.UNANSWERED),
            ("", 1, HandoffAnswer.UNANSWERED),
        ):
            with (
                self.subTest(stdout=stdout, status=status),
                tempfile.TemporaryDirectory() as directory,
            ):
                root = Path(directory)
                executable = self.fake_osascript(root, stdout, status)
                answer = asyncio.run(MacAlert(executable)(self.notice()))
                argv, _, stdin = (root / "record").read_text("utf-8").partition("\n")
                self.assertIs(expected, answer)
                self.assertNotIn("secret-token", argv)
                self.assertIn("secret-token", stdin)

    def test_mac_alert_passes_the_url_on_stdin_and_stops_with_the_handoff(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            record = root / "record"
            executable = root / "osascript"
            executable.write_text(
                f"#!{sys.executable}\n"
                "import sys, time\n"
                f"with open({str(record)!r}, 'w') as out:\n"
                "    out.write(repr(sys.argv) + '\\n' + sys.stdin.read())\n"
                "time.sleep(60)\n",
                encoding="utf-8",
            )
            executable.chmod(0o700)

            async def show_then_withdraw() -> None:
                alert = asyncio.ensure_future(MacAlert(executable)(self.notice()))
                for _ in range(500):
                    if record.exists() and "open location" in record.read_text():
                        break
                    await asyncio.sleep(0.01)
                alert.cancel()
                await asyncio.gather(alert, return_exceptions=True)

            asyncio.run(show_then_withdraw())
            argv, _, stdin = record.read_text(encoding="utf-8").partition("\n")
        self.assertNotIn("secret-token", argv)
        self.assertIn("secret-token", stdin)


if __name__ == "__main__":
    unittest.main()
