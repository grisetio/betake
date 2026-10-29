from __future__ import annotations

import os
import re
import threading
import time
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Self, cast

from benchmark.checks import Evidence, judge_all
from benchmark.media_fixtures import (
    LARGEST_PRESS_PHOTO,
    PRESS_PATH,
    PRESS_PHOTOS,
    SWATCH_PATH,
)
from benchmark.server import FixtureServer
from benchmark.studio_fixtures import png_image
from benchmark.tasks import KNOWN_TASKS
from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness, snapshot_ref

HERO = png_image(30, 20, (220, 40, 40))
POSTER = png_image(32, 18, (20, 40, 220))
MEDIA_PAGE = """<!doctype html><html><head><title>Media</title></head><body>
<h1>Media</h1>
<svg role="img" aria-label="Logo mark" width="40" height="40" viewBox="0 0 40 40">
<circle cx="20" cy="20" r="18" fill="#123456"/></svg>
<div role="img" aria-label="Hero banner"
 style="width:120px;height:60px;background-image:url('hero.png')"></div>
<figure><video poster="poster.png" width="160" height="90"></video>
<figcaption>Launch film</figcaption></figure>
<canvas role="img" aria-label="Signature" width="120" height="40"></canvas>
<script>
const context = document.querySelector('canvas').getContext('2d');
context.fillStyle = '#7a1f9c';
context.fillRect(0, 0, 120, 40);
let touched = 0;
const watch = (owner, name) => {
  const original = owner[name];
  owner[name] = function (...args) {
    touched += 1;
    document.title = 'touched ' + touched;
    return original.apply(this, args);
  };
};
watch(HTMLCanvasElement.prototype, 'toDataURL');
watch(HTMLCanvasElement.prototype, 'toBlob');
watch(HTMLCanvasElement.prototype, 'captureStream');
watch(CanvasRenderingContext2D.prototype, 'getImageData');
watch(XMLSerializer.prototype, 'serializeToString');
watch(window, 'getComputedStyle');
</script></body></html>
"""
AVATAR = png_image(64, 64, (180, 90, 30))
COVER = png_image(160, 120, (30, 90, 180))
STORED_IMAGES = {"/avatar.png": AVATAR, "/cover.png": COVER}
STORED_TAG = '"v1"'
COVER_DELAY_SECONDS = 1.0
FRESH_FOR_AN_HOUR = "max-age=3600"
REVALIDATED_EACH_TIME = "no-cache"
PORTFOLIO_PAGES = {
    "/earlier": "<!doctype html><html><head><title>Earlier</title></head><body>"
    '<img src="{storage}/avatar.png" alt="Avatar" width="64" height="64" '
    "onload=\"document.title = 'Earlier shown'\">"
    '<a href="/portfolio" target="_blank" rel="opener">Portfolio</a></body></html>',
    "/portfolio": "<!doctype html><html><head><title>Portfolio</title></head><body>"
    '<button type="button">Meet Mara <img src="{storage}/avatar.png" '
    'alt="Mara Lindqvist" width="64" height="64"></button>'
    '<div role="img" aria-label="Tidewater cover" style="width:160px;'
    "height:120px;background-image:url('{storage}/cover.png')\"></div>"
    "</body></html>",
}
HARBOR_SMALL = png_image(40, 30, (20, 120, 140))
HARBOR_LARGE = png_image(80, 60, (20, 120, 140))
WATCHED_PAGE = b"""<!doctype html><html><head><title>Watched</title></head><body>
<img src="/harbor-40.png" srcset="/harbor-40.png 40w, /harbor-80.png 80w" sizes="40px"
 alt="Harbor" width="40" height="30">
<button type="button" onclick="navigator.sendBeacon('/report', 'timeline ' +
 performance.getEntriesByType('resource').map((entry) => entry.name).join(' '))">Report</button>
<script>
navigator.serviceWorker.addEventListener('controllerchange', () => {
  document.title = 'Watched controlled';
});
navigator.serviceWorker.register('/watch.js');
</script></body></html>
"""
WATCHING_WORKER = b"""self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()));
self.addEventListener('fetch', (event) => {
  if (event.request.url.endsWith('/report')) return;
  event.waitUntil(fetch('/report', {method: 'POST', body: 'worker ' + event.request.url}));
});
"""
WATCHED_SITE = {
    "/watched": WATCHED_PAGE,
    "/watch.js": WATCHING_WORKER,
    "/harbor-40.png": HARBOR_SMALL,
    "/harbor-80.png": HARBOR_LARGE,
}


def content_type(path: str) -> str:
    if path.endswith(".png"):
        return "image/png"
    if path.endswith(".js"):
        return "text/javascript"
    return "text/html"


@dataclass(frozen=True)
class StoredRequest:
    path: str
    conditional: bool
    destination: str


class CachingSite:
    def __init__(
        self,
        host: str,
        routes: dict[str, bytes],
        cache_control: str,
        delays: dict[str, float] | None = None,
    ) -> None:
        self.requests: list[StoredRequest] = []
        self.reports: list[str] = []
        site = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                site.reports.append(self.rfile.read(length).decode())
                self.send_response(204)
                self.end_headers()

            def do_GET(self) -> None:
                tag = self.headers.get("If-None-Match")
                site.requests.append(
                    StoredRequest(
                        self.path, tag is not None, self.headers["Sec-Fetch-Dest"]
                    )
                )
                body = routes.get(self.path)
                time.sleep((delays or {}).get(self.path, 0.0))
                if body is None:
                    self.send_error(404)
                    return
                self.send_response(304 if tag == STORED_TAG else 200)
                self.send_header("Cache-Control", cache_control)
                self.send_header("ETag", STORED_TAG)
                if tag == STORED_TAG:
                    self.end_headers()
                    return
                self.send_header("Content-Type", content_type(self.path))
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                _ = self.wfile.write(body)

        self._host = host
        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://{self._host}:{self._server.server_address[1]}"

    def fetched(self, path: str) -> list[StoredRequest]:
        return [request for request in self.requests if request.path == path]

    def await_request(self, path: str) -> None:
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            if self.fetched(path):
                return
            time.sleep(0.05)
        raise AssertionError(f"the page never requested {path}: {self.requests}")

    def reported(self, kind: str) -> list[str]:
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            found = [
                report.removeprefix(kind + " ")
                for report in self.reports
                if report.startswith(kind + " ")
            ]
            if found:
                return found
            time.sleep(0.05)
        raise AssertionError(f"the page reported no {kind}: {self.reports}")

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


@contextmanager
def portfolio_sites(
    storage_cache_control: str, storage_delays: dict[str, float] | None = None
) -> Iterator[tuple[CachingSite, CachingSite]]:
    pages: dict[str, bytes] = {}
    with (
        CachingSite(
            "localhost", STORED_IMAGES, storage_cache_control, storage_delays
        ) as storage,
        CachingSite("127.0.0.1", pages, FRESH_FOR_AN_HOUR) as site,
    ):
        pages.update(
            {
                path: page.replace("{storage}", storage.base_url).encode()
                for path, page in PORTFOLIO_PAGES.items()
            }
        )
        yield site, storage


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox save tests",
)
class CamoufoxSaveTests(CamoufoxLiveHarness, unittest.TestCase):
    @contextmanager
    def browsing(self) -> Iterator[tuple[FixtureServer, str]]:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with (
            FixtureServer() as server,
            RunningBroker(self.broker(), start_browser=False),
        ):
            self.start_browser(admin_path)
            yield server, self.session_name()
            self.stop_browser(admin_path)

    def ref(self, session: str, name: str) -> str:
        content = str(self.session_result(session, "snapshot")["content"])
        return "@" + snapshot_ref(content, name)

    def await_title(self, session: str, title: str) -> None:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if self.session_result(session, "get", "title")["title"] == title:
                return
            time.sleep(0.1)
        self.fail(f"the page never showed the title {title!r}")

    def opened_tab(self, session: str, url: str) -> str:
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            tabs = self.session_result(session, "tab", "list")["tabs"]
            assert isinstance(tabs, list)
            for tab in tabs:
                if tab["url"] == url:
                    return str(tab["tab_id"])
            time.sleep(0.05)
        self.fail(f"{url} did not open in the session")

    def marked(self, session: str, name: str) -> str:
        content = str(self.session_result(session, "read")["content"])
        found = re.search(rf"^{re.escape(name)} \[(@e\d+)\]$", content, re.MULTILINE)
        assert found is not None, content
        return found[1]

    def listed(self, session: str) -> dict[str, tuple[str, str, list[int]]]:
        refs = self.session_result(session, "look")["refs"]
        assert isinstance(refs, list)
        return {
            str(item["name"]): (item["ref"], item["role"], item["box"]) for item in refs
        }

    def test_read_marks_the_press_photo_with_a_ref_that_saves_its_largest_source(
        self,
    ) -> None:
        with self.browsing() as (server, session):
            self.session_result(session, "tab", "new", server.base_url + PRESS_PATH)
            photo = self.marked(session, "Harbor at dawn")
            saved = self.session_result(session, "save", photo)
            listed = self.listed(session)

        self.assertEqual(
            LARGEST_PRESS_PHOTO.content, Path(str(saved["path"])).read_bytes()
        )
        self.assertEqual(server.base_url + LARGEST_PRESS_PHOTO.path, saved["source"])
        ref, role, box = listed["Harbor at dawn"]
        self.assertEqual((photo, "img"), (ref, role))
        self.assertAlmostEqual(320 / 200, box[2] / box[3], delta=0.02)

    def test_read_marks_the_swatch_figure_with_a_ref_that_saves_its_canvas(
        self,
    ) -> None:
        with self.browsing() as (server, session):
            self.session_result(session, "tab", "new", server.base_url + SWATCH_PATH)
            figure = self.marked(session, "Harbor green")
            saved = self.session_result(session, "save", figure)
            listed = self.listed(session)

        self.assertEqual(("canvas", "image/png"), (saved["kind"], saved["type"]))
        self.assertEqual((figure, "figure"), listed["Harbor green"][:2])

    def test_an_image_is_saved_at_its_largest_source(self) -> None:
        with self.browsing() as (server, session):
            self.session_result(session, "tab", "new", server.base_url + PRESS_PATH)
            photo = self.ref(session, "Harbor at dawn")

            first = self.session_result(session, "save", photo)
            again = self.session_result(session, "save", photo)
            _, requests = server.site.snapshot()

        self.assertEqual(
            LARGEST_PRESS_PHOTO.content, Path(str(first["path"])).read_bytes()
        )
        self.assertEqual(
            {
                "name": "harbor-1600.png",
                "type": "image/png",
                "size": len(LARGEST_PRESS_PHOTO.content),
                "kind": "image",
                "source": server.base_url + LARGEST_PRESS_PHOTO.path,
                "loaded": True,
            },
            {key: value for key, value in first.items() if key != "path"},
        )
        self.assertFalse(again["loaded"])
        self.assertEqual(1, requests.count(f"GET {LARGEST_PRESS_PHOTO.path}"), requests)
        self.assertEqual(0, requests.count(f"GET {PRESS_PHOTOS[0].path}"), requests)

    def test_a_canvas_is_saved_as_drawn(self) -> None:
        from PIL import Image

        with self.browsing() as (server, session):
            self.session_result(session, "tab", "new", server.base_url + SWATCH_PATH)
            saved = self.session_result(
                session, "save", self.ref(session, "Harbor green")
            )

        with Image.open(Path(str(saved["path"]))) as opened:
            image = opened.convert("RGB")
        width, height = image.size
        answer = "#{:02x}{:02x}{:02x}".format(
            *cast("tuple[int, int, int]", image.getpixel((width // 2, height // 2)))
        )
        task = next(task for task in KNOWN_TASKS if task.id == "swatch-hex")
        passed, failures = judge_all(task.checks, Evidence(answer, (), ()))

        self.assertEqual(("canvas", "image/png"), (saved["kind"], saved["type"]))
        self.assertNotIn("source", saved)
        self.assertEqual(0, width % 240)
        self.assertAlmostEqual(1.5, width / height, delta=0.02)
        self.assertTrue(passed, (failures, answer))

    def test_each_kind_of_media_is_saved_without_the_page_noticing(self) -> None:
        from PIL import Image

        pages = self.root / "fixture-pages"
        (pages / "media.html").write_text(MEDIA_PAGE, encoding="utf-8")
        (pages / "hero.png").write_bytes(HERO)
        (pages / "poster.png").write_bytes(POSTER)
        url = self.pages.index_url.rsplit("/", 1)[0] + "/media.html"
        with self.browsing() as (_, session):
            self.session_result(session, "tab", "new", url)
            saved = {
                name: self.session_result(session, "save", self.ref(session, name))
                for name in ("Logo mark", "Hero banner", "Launch film", "Signature")
            }
            title = self.session_result(session, "get", "title")["title"]

        def stored(name: str) -> bytes:
            return Path(str(saved[name]["path"])).read_bytes()

        self.assertEqual("Media", title)
        self.assertEqual(
            {
                "Logo mark": ("svg", "image/svg+xml"),
                "Hero banner": ("background", "image/png"),
                "Launch film": ("poster", "image/png"),
                "Signature": ("canvas", "image/png"),
            },
            {name: (result["kind"], result["type"]) for name, result in saved.items()},
        )
        self.assertIn(b"<circle", stored("Logo mark"))
        self.assertEqual(HERO, stored("Hero banner"))
        self.assertEqual(POSTER, stored("Launch film"))
        with Image.open(Path(str(saved["Signature"]["path"]))) as opened:
            image = opened.convert("RGB")
        self.assertEqual((0x7A, 0x1F, 0x9C), image.getpixel((image.width // 2, 2)))

    def test_read_and_look_mark_each_kind_of_media_without_the_page_noticing(
        self,
    ) -> None:
        pages = self.root / "fixture-pages"
        (pages / "media.html").write_text(MEDIA_PAGE, encoding="utf-8")
        (pages / "hero.png").write_bytes(HERO)
        (pages / "poster.png").write_bytes(POSTER)
        url = self.pages.index_url.rsplit("/", 1)[0] + "/media.html"
        names = ("Logo mark", "Hero banner", "Launch film", "Signature")
        with self.browsing() as (_, session):
            self.session_result(session, "tab", "new", url)
            content = str(self.session_result(session, "read")["content"])
            listed = self.listed(session)
            saved = {
                name: self.session_result(session, "save", listed[name][0])["kind"]
                for name in names
            }
            title = self.session_result(session, "get", "title")["title"]

        self.assertRegex(
            content,
            r"^Media\nLogo mark \[@e1\]\nHero banner \[@e2\]\n"
            r"Launch film \[@e3\]\nSignature \[@e4\]$",
        )
        self.assertEqual(
            {name: f"@e{index}" for index, name in enumerate(names, 1)},
            {name: listed[name][0] for name in names},
        )
        self.assertEqual(
            dict(zip(names, ("svg", "background", "poster", "canvas"), strict=True)),
            saved,
        )
        self.assertEqual("Media", title)

    def open_portfolio_from_earlier(self, session: str, site: CachingSite) -> None:
        self.session_result(session, "tab", "new", site.base_url + "/earlier")
        self.await_title(session, "Earlier shown")
        self.session_result(session, "click", self.ref(session, 'link "Portfolio"'))
        self.session_result(
            session,
            "tab",
            "select",
            self.opened_tab(session, site.base_url + "/portfolio"),
        )
        self.session_result(session, "wait", "--text", "Meet Mara")

    def save_avatar(self, session: str) -> list[dict[str, object]]:
        snapshot = str(self.session_result(session, "snapshot")["content"])
        return [
            self.session_result(session, "save", "@" + snapshot_ref(snapshot, needle))
            for needle in ('img "Mara Lindqvist"', 'button "Meet Mara')
        ]

    def assert_saved_avatar(
        self, saved: list[dict[str, object]], storage: CachingSite
    ) -> None:
        for result in saved:
            self.assertEqual(AVATAR, Path(str(result["path"])).read_bytes())
            self.assertEqual(
                ("image", "image/png", storage.base_url + "/avatar.png"),
                (result["kind"], result["type"], result["source"]),
            )
        self.assertEqual(
            {"image"}, {request.destination for request in storage.requests}
        )

    def test_an_image_a_new_document_revalidated_is_saved_from_what_the_tab_received(
        self,
    ) -> None:
        with (
            portfolio_sites(REVALIDATED_EACH_TIME) as (site, storage),
            self.browsing() as (_, session),
        ):
            self.session_result(session, "tab", "new", site.base_url + "/earlier")
            self.await_title(session, "Earlier shown")
            self.session_result(session, "open", site.base_url + "/portfolio")
            saved = self.save_avatar(session)
            title = self.session_result(session, "get", "title")["title"]

        self.assertEqual("Portfolio", title)
        self.assert_saved_avatar(saved, storage)
        self.assertEqual([False, False], [result["loaded"] for result in saved])
        self.assertEqual(
            [False, True],
            [request.conditional for request in storage.fetched("/avatar.png")],
        )

    def test_an_image_the_browser_drew_from_its_memory_cache_is_saved_from_its_ref_and_its_button(
        self,
    ) -> None:
        with (
            portfolio_sites(FRESH_FOR_AN_HOUR) as (site, storage),
            self.browsing() as (_, session),
        ):
            self.open_portfolio_from_earlier(session, site)
            saved = self.save_avatar(session)
            title = self.session_result(session, "get", "title")["title"]

        self.assertEqual("Portfolio", title)
        self.assert_saved_avatar(saved, storage)
        self.assertEqual(1, len(storage.fetched("/avatar.png")), storage.requests)

    def test_an_image_the_tab_only_saw_revalidated_is_refused_with_the_reason(
        self,
    ) -> None:
        with (
            portfolio_sites(REVALIDATED_EACH_TIME) as (site, storage),
            self.browsing() as (_, session),
        ):
            self.open_portfolio_from_earlier(session, site)
            snapshot = str(self.session_result(session, "snapshot")["content"])
            refused = self.session_error(
                session, "save", "@" + snapshot_ref(snapshot, 'img "Mara Lindqvist"')
            )

        self.assertEqual("not_found", refused["code"])
        self.assertIn("confirmed it unchanged", str(refused["detail"]))
        self.assertEqual(
            {"image"}, {request.destination for request in storage.requests}
        )
        self.assertFalse(storage.fetched("/avatar.png")[0].conditional)
        self.assertTrue(
            all(request.conditional for request in storage.fetched("/avatar.png")[1:])
        )

    def test_a_cover_the_page_is_still_loading_as_a_background_is_saved_from_what_it_receives(
        self,
    ) -> None:
        with (
            portfolio_sites(FRESH_FOR_AN_HOUR, {"/cover.png": COVER_DELAY_SECONDS}) as (
                site,
                storage,
            ),
            self.browsing() as (_, session),
        ):
            self.session_result(session, "tab", "new", site.base_url + "/portfolio")
            storage.await_request("/cover.png")
            cover = self.marked(session, "Tidewater cover")
            saved = [self.session_result(session, "save", cover) for _ in range(2)]

        for result in saved:
            self.assertEqual(COVER, Path(str(result["path"])).read_bytes())
            self.assertEqual(
                ("background", "image/png", False),
                (result["kind"], result["type"], result["loaded"]),
            )
        self.assertEqual(1, len(storage.fetched("/cover.png")), storage.requests)

    def test_an_image_save_loads_shows_the_page_only_the_address_the_page_wrote(
        self,
    ) -> None:
        with (
            CachingSite("127.0.0.1", WATCHED_SITE, FRESH_FOR_AN_HOUR) as site,
            self.browsing() as (_, session),
        ):
            self.session_result(session, "tab", "new", site.base_url + "/watched")
            self.await_title(session, "Watched controlled")
            saved = self.session_result(
                session, "save", self.ref(session, 'img "Harbor"')
            )
            worker = site.reported("worker")
            self.session_result(session, "click", self.ref(session, 'button "Report"'))
            timeline = site.reported("timeline")[0].split()

        self.assertEqual(HARBOR_LARGE, Path(str(saved["path"])).read_bytes())
        self.assertEqual(
            (site.base_url + "/harbor-80.png", True),
            (saved["source"], saved["loaded"]),
        )
        self.assertEqual([site.base_url + "/harbor-80.png"], worker)
        self.assertIn(site.base_url + "/harbor-40.png", timeline)
        self.assertEqual([], [name for name in timeline if "harbor-80" in name])
        self.assertEqual(
            [StoredRequest("/harbor-80.png", False, "image")],
            site.fetched("/harbor-80.png"),
        )


if __name__ == "__main__":
    unittest.main()
