from __future__ import annotations

import os
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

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
            *image.getpixel((width // 2, height // 2))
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


if __name__ == "__main__":
    unittest.main()
