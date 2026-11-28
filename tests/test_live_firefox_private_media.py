from __future__ import annotations

import json
import threading
import unittest
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Final, Self

from tests.firefox_live_support import FirefoxCase
from tests.live_adapter import LiveAdapter
from tests.live_engines import engine_neutral, parallel_live

AVATAR: Final = b"\x89PNG\r\n\x1a\nprivate-avatar"
PICTURE_PAGE: Final = (
    b"<!doctype html><title>Picture</title>"
    b'<img src="/avatar.png" alt="Avatar" width="8" height="8">'
    b"<script>fetch('/data.json')</script>"
)
EMPTY_PAGE: Final = b"<!doctype html><title>Empty</title><p>nothing here</p>"
REDACTED: Final = "[redacted]"


def browsing_profiles(adapter: LiveAdapter) -> list[str]:
    return [
        record.command.split()[record.command.split().index("-profile") + 1]
        for record in adapter.browsers()
    ]


class JarMediaSite:
    def __init__(self) -> None:
        self.served: Counter[str] = Counter()
        site = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                site.served[self.path] += 1
                kind, body, caching = {
                    "/picture": ("text/html", PICTURE_PAGE, "no-store"),
                    "/empty": ("text/html", EMPTY_PAGE, "no-store"),
                    "/avatar.png": ("image/png", AVATAR, "max-age=600"),
                    "/data.json": (
                        "application/json",
                        json.dumps(
                            {"name": "Mara", "session_token": "hidden"}
                        ).encode(),
                        "no-store",
                    ),
                }.get(self.path, ("text/plain", b"", "no-store"))
                self.send_response(200 if body else 404)
                self.send_header("Content-Type", kind)
                self.send_header("Cache-Control", caching)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, format: str, *args: object) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    def url(self, path: str) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}{path}"

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


@parallel_live
@engine_neutral
class FirefoxPrivateMediaTests(FirefoxCase):
    async def test_each_jar_reads_only_its_own_received_and_cached_copies(
        self,
    ) -> None:
        browsing = await self.started()
        with JarMediaSite() as site:
            avatar = site.url("/avatar.png")
            main = await browsing.create_tab(site.url("/picture"))
            first = await browsing.create_tab(site.url("/picture"), jar="first")
            second = await browsing.create_tab(site.url("/empty"), jar="second")
            data = await browsing.page_data(first.tab_id)
            received = [
                await browsing.received_media(tab.tab_id, avatar)
                for tab in (main, first, second)
            ]
            served = site.served["/avatar.png"]

        self.assertEqual(2, len(browsing_profiles(browsing)))
        self.assertEqual(
            [{"name": "Mara", "session_token": REDACTED}],
            [json.loads(response.content) for response in data.responses],
        )
        expected = {"content": AVATAR, "declared_type": "image/png"}
        self.assertEqual([expected, expected, None], received)
        self.assertEqual(2, served)


if __name__ == "__main__":
    unittest.main()
