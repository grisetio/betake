from __future__ import annotations

import asyncio
import sys
import tempfile
import unittest
from pathlib import Path

from live_web.handoff_notice import (
    HandoffNotice,
    MacAlert,
    alert_script,
    desktop_handoff_notifier,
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
        self.assertEqual(3, script.count("\n"))
        self.assertIn('open location "http://127.0.0.1:1/h/secret-token/"', script)
        self.assertIn("giving up after 600", script)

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

    def test_only_macos_gets_a_desktop_alert(self) -> None:
        self.assertIsInstance(desktop_handoff_notifier("darwin"), MacAlert)
        self.assertIsNone(desktop_handoff_notifier("linux"))


if __name__ == "__main__":
    unittest.main()
