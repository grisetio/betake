from __future__ import annotations

import asyncio
import json
import struct
import threading
import time
import unittest
import zlib
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Final, Self, cast
from urllib.parse import urlsplit

from live_web.firefox_channel import FirefoxChannel
from live_web.firefox_driver import FirefoxDriver
from tests.firefox_live_support import (
    FIREFOX_ENGINES,
    REPORT_TIMEOUT_SECONDS,
    FirefoxCase,
)
from tests.live_engines import engine_specific

CAMOUFOX_PAGE_DATA_TESTS: Final = "tests.test_camoufox_page_data.CamoufoxPageDataTests"
FIRST_BYTE_DELAY_SECONDS: Final = 0.4
STREAM_PAUSE_SECONDS: Final = 0.6
TIMING_TOLERANCE_MS: Final = 250.0
OBSERVED_HEADERS: Final = ("cache-control", "pragma", "if-none-match", "accept")
MEASURED_PATHS: Final = frozenset(
    {
        "/measure",
        "/cached.json",
        "/unstored.json",
        "/revalidated.json",
        "/picture.png",
        "/slow.json",
        "/stream.json",
        "/sw.js",
        "/sw/page",
        "/sw/data.json",
        "/sw/picture.png",
    }
)
MEASURE_PAGE: Final = """<!doctype html><title>Tap</title>
<img id="picture" src="/picture.png" alt="">
<script>
const serial = async (path, init) => (await (await fetch(path, init)).json()).serial;
const timed = async (path) => {
  const started = performance.now();
  const response = await fetch(path);
  const headers = performance.now() - started;
  const reader = response.body.getReader();
  const reads = [];
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    reads.push(performance.now() - started);
  }
  return { headers, first: reads[0], last: reads[reads.length - 1] };
};
const activated = (worker) => worker.state === "activated" ? Promise.resolve()
  : new Promise((resolve) => worker.addEventListener("statechange", () => {
      if (worker.state === "activated") resolve();
    }));
(async () => {
  const caching = {};
  for (const path of ["/cached.json", "/unstored.json", "/revalidated.json"]) {
    caching[path] = [await serial(path), await serial(path)];
  }
  await document.getElementById("picture").decode();
  caching["/picture.png"] = (await fetch("/picture.png")).status;
  const slow = await timed("/slow.json");
  const stream = await timed("/stream.json");
  const registration = await navigator.serviceWorker.register("/sw.js", { scope: "/sw/" });
  await activated(registration.installing || registration.waiting || registration.active);
  const message = new Promise((resolve) =>
    addEventListener("message", (event) => resolve(event.data), { once: true }));
  const frame = document.createElement("iframe");
  frame.src = "/sw/page";
  document.body.append(frame);
  const worker = await message;
  const resources = performance.getEntriesByType("resource")
    .map((entry) => [new URL(entry.name).pathname, entry.initiatorType, entry.transferSize === 0])
    .filter(([path]) => path !== "/favicon.ico")
    .sort();
  return { caching, slow, stream, worker, resources };
})().then((value) => value, (error) => ({ error: String(error) }))
  .then((value) => fetch("/report", { method: "POST", body: JSON.stringify(value) }));
</script>"""
CONTROLLED_PAGE: Final = """<!doctype html><title>Controlled</title><script>
(async () => {
  const bodies = [];
  for (const init of [{}, { cache: "no-store" }, { cache: "reload" }]) {
    bodies.push(await (await fetch("/sw/data.json", init)).json());
  }
  const image = new Image();
  image.src = "/sw/picture.png";
  await image.decode();
  const log = await (await fetch("/sw/log")).json();
  return { controlled: Boolean(navigator.serviceWorker.controller), bodies, log };
})().then((value) => value, (error) => ({ error: String(error) }))
  .then((value) => parent.postMessage(value, "*"));
</script>"""
SERVICE_WORKER: Final = """const seen = [];
self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));
self.addEventListener("fetch", (event) => {
  const url = new URL(event.request.url);
  if (url.pathname === "/sw/log") {
    event.respondWith(new Response(JSON.stringify(seen),
      { headers: { "Content-Type": "application/json" } }));
    return;
  }
  seen.push({
    path: url.pathname,
    destination: event.request.destination,
    mode: event.request.mode,
    cache: event.request.cache,
    headers: [...event.request.headers].sort(),
  });
  event.respondWith(fetch(event.request));
});"""


def png_chunk(kind: bytes, data: bytes) -> bytes:
    return (
        struct.pack(">I", len(data))
        + kind
        + data
        + struct.pack(">I", zlib.crc32(kind + data))
    )


PNG: Final = (
    b"\x89PNG\r\n\x1a\n"
    + png_chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0))
    + png_chunk(b"IDAT", zlib.compress(b"\x00\xff\x80\x00"))
    + png_chunk(b"IEND", b"")
)


class UntappedFirefoxDriver(FirefoxDriver):
    async def _watch_responses(self, channel: FirefoxChannel) -> None:
        pass


class TapServer:
    def __init__(self) -> None:
        self.requests: list[tuple[str, ...]] = []
        self.reports: list[object] = []
        self.reported = threading.Event()
        served: Counter[str] = Counter()
        server = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                path = urlsplit(self.path).path
                server.requests.append(
                    (path, *(self.headers.get(name, "") for name in OBSERVED_HEADERS))
                )
                served[path] += 1
                if path == "/revalidated.json" and self.headers.get("If-None-Match"):
                    self.send_response(304)
                    self.send_header("ETag", '"same"')
                    self.send_header("Cache-Control", "no-cache")
                    self.end_headers()
                    return
                if path == "/stream.json":
                    self.stream()
                    return
                if path == "/slow.json":
                    time.sleep(FIRST_BYTE_DELAY_SECONDS)
                headers, body = self.route(path, served[path])
                self.send_response(200 if body is not None else 404)
                for name, value in headers:
                    self.send_header(name, value)
                body = body or b""
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def route(
                self, path: str, serial: int
            ) -> tuple[list[tuple[str, str]], bytes | None]:
                numbered = json.dumps({"serial": serial}).encode()
                json_type = ("Content-Type", "application/json")
                return {
                    "/measure": (
                        [("Content-Type", "text/html")],
                        MEASURE_PAGE.encode(),
                    ),
                    "/sw/page": (
                        [("Content-Type", "text/html")],
                        CONTROLLED_PAGE.encode(),
                    ),
                    "/sw.js": (
                        [
                            ("Content-Type", "text/javascript"),
                            ("Cache-Control", "no-cache"),
                        ],
                        SERVICE_WORKER.encode(),
                    ),
                    "/cached.json": (
                        [json_type, ("Cache-Control", "max-age=600")],
                        numbered,
                    ),
                    "/unstored.json": (
                        [json_type, ("Cache-Control", "no-store")],
                        numbered,
                    ),
                    "/revalidated.json": (
                        [json_type, ("Cache-Control", "no-cache"), ("ETag", '"same"')],
                        numbered,
                    ),
                    "/slow.json": (
                        [json_type, ("Cache-Control", "no-store")],
                        numbered,
                    ),
                    "/sw/data.json": (
                        [json_type, ("Cache-Control", "max-age=600")],
                        numbered,
                    ),
                    "/picture.png": (
                        [
                            ("Content-Type", "image/png"),
                            ("Cache-Control", "max-age=600"),
                        ],
                        PNG,
                    ),
                    "/sw/picture.png": (
                        [
                            ("Content-Type", "image/png"),
                            ("Cache-Control", "max-age=600"),
                        ],
                        PNG,
                    ),
                }.get(path, ([], None))

            def stream(self) -> None:
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(b'{"parts": ["first", ')
                self.wfile.flush()
                time.sleep(STREAM_PAUSE_SECONDS)
                self.wfile.write(b'"second"]}')

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                server.reports.append(json.loads(self.rfile.read(length)))
                server.reported.set()
                self.send_response(204)
                self.end_headers()

            def log_message(self, format: str, *args: object) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}/measure"

    async def report(self) -> dict[str, object]:
        reported = await asyncio.to_thread(self.reported.wait, REPORT_TIMEOUT_SECONDS)
        if not reported:
            raise AssertionError("the page sent no report")
        return cast("dict[str, object]", self.reports[-1])

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


def timing(report: dict[str, object], name: str) -> dict[str, float]:
    return cast("dict[str, float]", report.pop(name))


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_PAGE_DATA_TESTS)
class FirefoxResponseTapLiveTests(FirefoxCase):
    async def measured(
        self, driver: FirefoxDriver
    ) -> tuple[dict[str, object], list[tuple[str, ...]], set[str]]:
        await self.started(driver)
        with TapServer() as server:
            tab = await driver.create_tab(server.url)
            report = await server.report()
            held = await driver.page_data(tab.tab_id)
        await driver.stop()
        self.assertNotIn("error", report)
        requests = sorted(
            request for request in server.requests if request[0] in MEASURED_PATHS
        )
        return (
            report,
            requests,
            {urlsplit(response.url).path for response in held.responses},
        )

    async def test_a_page_sees_the_same_caching_timing_and_worker_fetches_with_the_tap_on(
        self,
    ) -> None:
        untapped, untapped_requests, untapped_held = await self.measured(
            UntappedFirefoxDriver(self.config())
        )
        tapped, tapped_requests, tapped_held = await self.measured(
            FirefoxDriver(self.config())
        )

        self.assertEqual(set(), untapped_held)
        self.assertLessEqual(
            {"/cached.json", "/slow.json", "/stream.json"}, tapped_held
        )
        timings = {
            name: (timing(untapped, name), timing(tapped, name))
            for name in ("slow", "stream")
        }
        for name, (before, after) in timings.items():
            for moment in ("headers", "first", "last"):
                self.assertAlmostEqual(
                    before[moment], after[moment], delta=TIMING_TOLERANCE_MS, msg=name
                )
        self.assertGreaterEqual(
            timings["slow"][1]["headers"], FIRST_BYTE_DELAY_SECONDS * 1000 * 0.9
        )
        streamed = timings["stream"][1]
        self.assertGreaterEqual(
            streamed["last"] - streamed["first"], STREAM_PAUSE_SECONDS * 1000 * 0.8
        )
        self.assertEqual(untapped, tapped)
        self.assertEqual(
            {
                "/cached.json": [1, 1],
                "/unstored.json": [1, 2],
                "/revalidated.json": [1, 1],
                "/picture.png": 200,
            },
            tapped["caching"],
        )
        worker = cast("dict[str, object]", tapped["worker"])
        self.assertIs(True, worker["controlled"])
        self.assertEqual(
            [{"serial": 1}, {"serial": 2}, {"serial": 3}], worker["bodies"]
        )
        self.assertEqual(untapped_requests, tapped_requests)


if __name__ == "__main__":
    unittest.main()
