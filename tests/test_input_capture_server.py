from __future__ import annotations

import http.client
import json
import re
import stat
import tempfile
import unittest
from datetime import UTC, datetime
from pathlib import Path

from benchmark.input.server import PAGE_DIR, CaptureServer, result_name


class CaptureServerTests(unittest.TestCase):
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())
        self.output = self.root / "reference"
        self.server = CaptureServer(self.output).__enter__()
        self.addCleanup(self.server.__exit__, None, None, None)

    def request(
        self,
        method: str,
        path: str,
        body: bytes = b"",
        headers: dict[str, str] | None = None,
    ):
        connection = http.client.HTTPConnection(
            "127.0.0.1", self.server.port, timeout=10
        )
        sent = {"Host": f"127.0.0.1:{self.server.port}", **(headers or {})}
        connection.request(method, path, body=body, headers=sent)
        response = connection.getresponse()
        return response.status, dict(response.getheaders()), response.read()

    def post(self, record: object, origin: str | None = None):
        return self.request(
            "POST",
            "/result",
            json.dumps(record).encode(),
            {
                "Origin": origin or self.server.origin,
                "Content-Type": "application/json",
            },
        )

    def test_serves_the_page_with_strict_headers(self) -> None:
        status, headers, body = self.request("GET", "/?mode=agent")

        self.assertEqual(status, 200)
        self.assertIn(b"/capture.js", body)
        self.assertIn("script-src 'self'", headers["Content-Security-Policy"])
        self.assertEqual(headers["Cache-Control"], "no-store")
        self.assertEqual(headers["Referrer-Policy"], "no-referrer")

    def test_refuses_other_hosts(self) -> None:
        status, _, _ = self.request("GET", "/", headers={"Host": "attacker.test"})

        self.assertEqual(status, 421)

    def test_refuses_posts_from_other_origins(self) -> None:
        status, _, _ = self.post(
            {"schema": 1, "config": {}}, origin="http://attacker.test"
        )

        self.assertEqual(status, 403)
        self.assertFalse(self.output.exists())

    def test_saves_owner_only(self) -> None:
        status, _, body = self.post(
            {"schema": 1, "config": {"mode": "human", "label": ""}}
        )

        self.assertEqual(status, 200)
        path = Path(json.loads(body)["path"])
        self.assertEqual(path.parent, self.output)
        self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
        self.assertEqual(stat.S_IMODE(self.output.stat().st_mode), 0o700)
        self.assertEqual(self.server.wait_for_result(1, 1), path)

    def test_records_the_user_agent_the_browser_sent(self) -> None:
        _, _, body = self.request(
            "POST",
            "/result",
            json.dumps({"schema": 1, "config": {"mode": "human"}}).encode(),
            {
                "Origin": self.server.origin,
                "User-Agent": "Mozilla/5.0 rv:156.0 Gecko/20100101 Firefox/156.0",
            },
        )
        saved = json.loads(Path(json.loads(body)["path"]).read_text())

        self.assertEqual(
            saved["received"]["userAgentHeader"],
            "Mozilla/5.0 rv:156.0 Gecko/20100101 Firefox/156.0",
        )

    def test_rejects_anything_but_a_capture_record(self) -> None:
        status, _, _ = self.post(["not", "a", "record"])

        self.assertEqual(status, 400)

    def test_double_agent_is_absent_unless_configured(self) -> None:
        status, _, _ = self.request("GET", "/double-agent.js")

        self.assertEqual(status, 404)


class NamingTests(unittest.TestCase):
    def test_labels_cannot_escape_the_directory(self) -> None:
        name = result_name("../../etc/passwd", datetime(2026, 10, 30, tzinfo=UTC))

        self.assertNotIn("/", name)
        self.assertTrue(name.endswith(".json"))


class CapturePrivacyTests(unittest.TestCase):
    def test_key_rows_never_store_key_identity_or_text(self) -> None:
        script = (PAGE_DIR / "capture.js").read_text()
        rows = re.findall(r"record\.(?:keys|inputs)\.push\((.*?)\);", script, re.DOTALL)

        self.assertEqual(len(rows), 4)
        for row in rows:
            self.assertNotRegex(row, r"event\.(key|code)\b")
            self.assertNotRegex(row, r"field\.value(?!\.length)")
            self.assertNotRegex(row, r"event\.data(?!\)?\s*\|\|\s*\"\"\)\.length)")
