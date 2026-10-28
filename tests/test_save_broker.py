from __future__ import annotations

import json
import stat
import tempfile
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverMedia,
    DriverMediaBody,
    DriverPageSnapshot,
    DriverSnapshotDocument,
    MediaKind,
)
from live_web.journal import SQLiteJournal
from live_web.page_data import REDACTED
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    run_cli,
)

PNG = b"\x89PNG\r\n\x1a\nmedia-sentinel-30d1"
URL = "https://cdn.shop.test/photos/harbor-1600.png"


class BrokerSaveTests(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)
        self.target = object()
        self.driver = FakeDriver()
        self.driver.page_snapshot = DriverPageSnapshot(
            url="https://shop.test/gallery",
            document=DriverSnapshotDocument(
                (DriverAccessibilityNode("img", "Harbor", target=self.target),)
            ),
        )

    def tearDown(self) -> None:
        self._temporary.cleanup()

    @contextmanager
    def running(self) -> Iterator[None]:
        broker = Broker(
            self.root / "broker.sock",
            driver=self.driver,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
        )
        with RunningBroker(broker):
            run_cli(self.root, ("snapshot",))
            yield

    def result(self, *arguments: str) -> dict[str, object]:
        completed = run_cli(self.root, (*arguments, "--json"))
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        return json.loads(completed.stdout)["result"]

    def error(self, *arguments: str) -> dict[str, object]:
        completed = run_cli(self.root, (*arguments, "--json"))
        self.assertEqual(1, completed.returncode, completed.stdout + completed.stderr)
        return json.loads(completed.stdout)["error"]

    def requested(self) -> list[object]:
        return [call[2] for call in self.driver.media_calls if call[0] == "requested"]

    def test_received_bytes_are_stored_owner_only_without_a_request(self) -> None:
        self.driver.media = DriverMedia(MediaKind.IMAGE, URL)
        self.driver.received_media_by_url[URL] = DriverMediaBody(PNG, "image/png")
        with self.running():
            result = self.result("save", "@e1")

        path = Path(str(result.pop("path")))
        self.assertEqual(
            {
                "name": "harbor-1600.png",
                "type": "image/png",
                "size": len(PNG),
                "kind": "image",
                "source": URL,
                "loaded": False,
            },
            result,
        )
        self.assertEqual(self.root / "downloads", path.parent)
        self.assertTrue(path.name.endswith("-harbor-1600.png"))
        self.assertEqual(PNG, path.read_bytes())
        self.assertEqual(0o600, stat.S_IMODE(path.stat().st_mode))
        self.assertEqual([], self.requested())

    def test_a_source_the_page_never_received_is_loaded_once(self) -> None:
        self.driver.media = DriverMedia(MediaKind.IMAGE, URL)
        self.driver.requested_media_by_url[URL] = DriverMediaBody(PNG, "image/png")
        with self.running():
            result = self.result("save", "@e1")
            plain = run_cli(self.root, ("save", "@e1"))

        self.assertTrue(result["loaded"])
        self.assertEqual([URL, URL], self.requested())
        self.assertRegex(
            plain.stdout,
            rf'\Asaved: \S+-harbor-1600\.png "harbor-1600\.png" image/png '
            rf"{len(PNG)} bytes\nimage from {URL}; loaded for this save\n\Z",
        )

    def test_a_canvas_is_stored_as_drawn(self) -> None:
        self.driver.media = DriverMedia(
            MediaKind.CANVAS, None, DriverMediaBody(PNG, "image/png")
        )
        with self.running():
            result = self.result("save", "@e1")
            plain = run_cli(self.root, ("save", "@e1"))

        self.assertEqual(("canvas.png", "canvas"), (result["name"], result["kind"]))
        self.assertNotIn("source", result)
        self.assertTrue(plain.stdout.endswith("\ncanvas as drawn\n"), plain.stdout)
        self.assertEqual([], self.requested())

    def test_secret_query_values_stay_out_of_the_reported_source(self) -> None:
        signed = URL + "?X-Amz-Signature=secret-sig&w=1600"
        self.driver.media = DriverMedia(MediaKind.IMAGE, signed)
        self.driver.received_media_by_url[signed] = DriverMediaBody(PNG, "image/png")
        with self.running():
            result = self.result("save", "@e1")

        self.assertEqual(f"{URL}?X-Amz-Signature={REDACTED}&w=1600", result["source"])

    def test_a_reply_that_is_not_an_image_is_refused(self) -> None:
        self.driver.media = DriverMedia(MediaKind.BACKGROUND, URL)
        self.driver.received_media_by_url[URL] = DriverMediaBody(b"<html>", "text/html")
        with self.running():
            error = self.error("save", "@e1")

        self.assertEqual("not_found", error["code"])
        self.assertIn("is not an image file", str(error["detail"]))
        self.assertEqual([], list((self.root / "downloads").iterdir()))

    def test_media_without_a_web_address_is_not_requested(self) -> None:
        self.driver.media = DriverMedia(MediaKind.IMAGE, "blob:https://shop.test/1")
        with self.running():
            error = self.error("save", "@e1")

        self.assertEqual("not_found", error["code"])
        self.assertEqual([], self.requested())

    def test_neither_media_nor_its_address_reach_the_journal(self) -> None:
        self.driver.media = DriverMedia(MediaKind.IMAGE, URL)
        self.driver.received_media_by_url[URL] = DriverMediaBody(PNG, "image/png")
        with self.running():
            self.result("save", "@e1")
        journal = b"".join(
            path.read_bytes()
            for path in (self.root / "journal").rglob("*")
            if path.is_file()
        )

        self.assertNotIn(b"media-sentinel", journal)
        self.assertNotIn(b"harbor-1600", journal)

    def test_a_saved_file_cannot_be_uploaded_back_out(self) -> None:
        self.driver.media = DriverMedia(MediaKind.IMAGE, URL)
        self.driver.received_media_by_url[URL] = DriverMediaBody(PNG, "image/png")
        with self.running():
            path = str(self.result("save", "@e1")["path"])
            refused = run_cli(self.root, ("upload", "@e1", path))

        self.assertEqual(1, refused.returncode)
        self.assertIn("sensitive_input", refused.stderr)
        self.assertNotIn("upload", [call[0] for call in self.driver.action_calls])


if __name__ == "__main__":
    unittest.main()
