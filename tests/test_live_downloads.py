from __future__ import annotations

import re
import stat
import threading
import time
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import cast

from benchmark.checks import Evidence, judge_all
from benchmark.server import FixtureServer
from benchmark.studio_fixtures import (
    INVOICE,
    INVOICE_NAME,
    INVOICE_PATH,
    STATEMENT,
    STATEMENT_NAME,
    STATEMENT_PATH,
    STATEMENTS_PATH,
)
from benchmark.tasks import KNOWN_TASKS
from betake.downloads import DOWNLOAD_MAX_BYTES
from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import engine_neutral
from tests.live_support import (
    snapshot_ref,
)
from tests.paper_site import (
    ATTACHED_PATH,
    LANDING_PATH,
    PAPER,
    PAPER_NAME,
    PaperSite,
)


class EndlessDownload:
    def __init__(self) -> None:
        self.sent = 0
        self.closed = threading.Event()
        owner = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def do_GET(self) -> None:
                self.send_response(200)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Content-Disposition", 'attachment; filename="a.bin"')
                self.end_headers()
                chunk = b"\0" * 65536
                try:
                    while owner.sent < 4 * DOWNLOAD_MAX_BYTES:
                        self.wfile.write(chunk)
                        owner.sent += len(chunk)
                        time.sleep(0.001)
                except OSError:
                    pass
                finally:
                    owner.closed.set()

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}/a.bin"

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


@engine_neutral
class LiveDownloadTests(InProcessLiveHarness, unittest.TestCase):
    @contextmanager
    def studio(self) -> Iterator[tuple[FixtureServer, str]]:
        with (
            FixtureServer() as server,
            RunningBroker(self.in_process_broker(), start_browser=False),
        ):
            self.start_browser()
            yield server, self.session_name()
            self.stop_browser()

    def open_studio(self, server: FixtureServer, session: str, path: str) -> str:
        self.session_result(session, "tab", "new", server.base_url + path)
        return cast("str", self.session_result(session, "snapshot", "-i")["content"])

    def only_download(self, result: dict[str, object]) -> dict[str, object]:
        downloads = cast("list[dict[str, object]]", result["downloads"])
        self.assertEqual(1, len(downloads), downloads)
        return downloads[0]

    def assert_stored(
        self, download: dict[str, object], name: str, kind: str, content: str
    ) -> Path:
        path = Path(cast("str", download["path"]))
        self.assertEqual(
            {"name": name, "type": kind, "size": len(content.encode())},
            {key: value for key, value in download.items() if key != "path"},
        )
        self.assertEqual(self.root / "downloads", path.parent)
        self.assertTrue(path.name.endswith("-" + name))
        self.assertEqual(content, path.read_text(encoding="utf-8"))
        self.assertEqual(0o600, stat.S_IMODE(path.lstat().st_mode))
        return path

    def assert_task_passes(
        self, server: FixtureServer, task_id: str, answer: str
    ) -> None:
        task = next(task for task in KNOWN_TASKS if task.id == task_id)
        submissions, requests = server.site.snapshot()
        passed, failures = judge_all(
            task.checks, Evidence(answer, submissions, requests)
        )
        self.assertTrue(passed, failures)

    def test_a_clicked_attachment_link_is_stored_and_reported(self) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, STATEMENTS_PATH)

            result = self.session_result(
                session, "click", f"@{snapshot_ref(content, 'Download March')}"
            )

            self.assertEqual(True, result["changed"])
            path = self.assert_stored(
                self.only_download(result), STATEMENT_NAME, "text/csv", STATEMENT
            )
            self.assert_task_passes(server, "studio-statement", path.read_text())
            plain = self.cli(
                session, "click", f"@{snapshot_ref(content, 'Download March')}"
            )
            self.assertEqual(0, plain.returncode, plain.stderr)
            self.assertRegex(
                plain.stdout,
                rf'\Adownloaded: \S+-{STATEMENT_NAME} "{STATEMENT_NAME}" text/csv '
                rf"{len(STATEMENT)} bytes\n\Z",
            )

    def test_a_script_made_download_is_stored_and_reported(self) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, INVOICE_PATH)

            result = self.session_result(
                session, "click", f"@{snapshot_ref(content, 'Export invoice')}"
            )

            path = self.assert_stored(
                self.only_download(result), INVOICE_NAME, "text/plain", INVOICE
            )
            self.assert_task_passes(server, "studio-invoice", path.read_text())

    def test_opening_a_download_url_stores_the_file_instead_of_failing(
        self,
    ) -> None:
        with self.studio() as (server, session):
            self.open_studio(server, session, STATEMENTS_PATH)

            result = self.session_result(
                session, "open", server.base_url + STATEMENT_PATH
            )

            self.assertEqual(server.base_url + STATEMENTS_PATH, result["final_url"])
            self.assert_stored(
                self.only_download(result), STATEMENT_NAME, "text/csv", STATEMENT
            )
            created = self.session_result(
                session, "tab", "new", server.base_url + STATEMENT_PATH
            )
            self.assert_stored(
                self.only_download(created), STATEMENT_NAME, "text/csv", STATEMENT
            )
            self.session_result(session, "open", server.base_url + INVOICE_PATH)
            self.session_result(session, "wait", "--text", "Export invoice")

    def test_fetching_a_download_url_stores_the_file_instead_of_an_empty_page(
        self,
    ) -> None:
        with self.studio() as (server, session):
            url = server.base_url + STATEMENT_PATH

            (page,) = cast(
                "list[dict[str, object]]",
                self.session_result(session, "fetch", url, "--full")["pages"],
            )

            self.assertEqual({"url", "downloads"}, set(page))
            self.assertEqual(url, page["url"])
            path = self.assert_stored(
                self.only_download(page), STATEMENT_NAME, "text/csv", STATEMENT
            )
            self.assert_task_passes(server, "studio-statement", path.read_text())
            plain = self.cli(session, "fetch", url, "--full")
            self.assertEqual(0, plain.returncode, plain.stderr)
            self.assertRegex(
                plain.stdout,
                rf"\A== {re.escape(url)}\n"
                rf'downloaded: \S+-{STATEMENT_NAME} "{STATEMENT_NAME}" text/csv '
                rf"{len(STATEMENT)} bytes\n\Z",
            )

    def test_a_download_a_link_opens_in_a_new_tab_is_kept_by_its_opener(
        self,
    ) -> None:
        with self.studio() as (server, session):
            self.open_studio(server, session, STATEMENTS_PATH)
            pages = self.root / "fixture-pages"
            (pages / "popup-download.html").write_text(
                "<html><head><title>Popup download</title></head><body>"
                f'<a href="{server.base_url}{STATEMENT_PATH}" target="_blank">'
                "Statement in a new tab</a></body></html>",
                encoding="utf-8",
            )
            url = self.pages.index_url.rsplit("/", 1)[0] + "/popup-download.html"
            self.session_result(session, "open", url)
            content = cast(
                "str", self.session_result(session, "snapshot", "-i")["content"]
            )

            result = self.session_result(
                session, "click", f"@{snapshot_ref(content, 'Statement in')}"
            )

            self.assert_stored(
                self.only_download(result), STATEMENT_NAME, "text/csv", STATEMENT
            )

    def test_a_pdf_served_as_an_attachment_is_kept_rather_than_opened(
        self,
    ) -> None:
        with PaperSite() as site, self.studio() as (_, session):
            self.session_result(session, "tab", "new", site.url(LANDING_PATH))

            result = self.session_result(session, "open", site.url(ATTACHED_PATH))

            self.assertEqual(site.url(LANDING_PATH), result["final_url"])
            download = self.only_download(result)
            path = Path(cast("str", download["path"]))
            self.assertEqual(
                {"name": PAPER_NAME, "type": "application/pdf", "size": len(PAPER)},
                {key: value for key, value in download.items() if key != "path"},
            )
            self.assertEqual(PAPER, path.read_bytes())
            self.assertEqual(0o600, stat.S_IMODE(path.lstat().st_mode))
            tabs = self.session_result(session, "tab", "list")["tabs"]
            self.assertEqual(1, len(cast("list[object]", tabs)), tabs)
            self.assertEqual(1, site.served[ATTACHED_PATH])

    def test_a_download_past_the_limit_is_cancelled_and_not_kept(self) -> None:
        endless = EndlessDownload()
        try:
            with self.studio() as (server, session):
                self.open_studio(server, session, STATEMENTS_PATH)

                result = self.session_result(session, "open", endless.url)

                self.assertEqual(
                    {
                        "name": "a.bin",
                        "type": "application/octet-stream",
                        "error": "too_large",
                    },
                    self.only_download(result),
                )
                self.assertTrue(endless.closed.wait(10))
                self.assertLess(endless.sent, 4 * DOWNLOAD_MAX_BYTES)
                self.assertEqual([], list((self.root / "downloads").iterdir()))
        finally:
            endless.close()


if __name__ == "__main__":
    unittest.main()
