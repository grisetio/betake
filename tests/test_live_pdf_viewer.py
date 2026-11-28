from __future__ import annotations

import time
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import cast

from PIL import Image

from tests.live_engines import engine_neutral, parallel_live, serial_live
from tests.live_support import LiveHarness
from tests.paper_site import CORRUPT_PATH, PLATE_TEXTS, PLATES_PATH, PaperSite

VIEWER_DETAIL = (
    "the tab shows a PDF in the browser's viewer; use betake read, betake look or "
    "betake save"
)

DARK: int = 96
VIEWER_HISTORY_SECONDS: float = 1.5


def dark_pixels(path: Path) -> int:
    with Image.open(path) as image:
        histogram = image.convert("L").histogram()
    return sum(histogram[:DARK])


class PdfViewerHarness(LiveHarness):
    @contextmanager
    def showing_plates(self) -> Iterator[tuple[PaperSite, str]]:
        with PaperSite() as site, self.broker():
            session = self.session_name()
            self.session_result(session, "tab", "new", site.url(PLATES_PATH))
            yield site, session


@parallel_live
@engine_neutral
class LivePdfViewerTests(PdfViewerHarness, unittest.TestCase):
    shared_broker = True

    def test_read_and_wait_take_the_text_of_a_pdf_from_the_viewer(self) -> None:
        with self.showing_plates() as (site, session):
            read = self.session_result(session, "read")
            self.session_result(session, "wait", "--text", PLATE_TEXTS[-1])

            self.assertEqual("\n\n".join(PLATE_TEXTS), read["content"])
            self.assertEqual(1, site.served[PLATES_PATH])

    def test_fetch_finds_lines_in_a_pdf(self) -> None:
        with self.showing_plates() as (site, session):
            fetched = self.session_result(
                session, "fetch", site.url(PLATES_PATH), "--find", "northern"
            )

            (page,) = cast("list[dict[str, object]]", fetched["pages"])
            self.assertEqual(1, page["matches"])
            self.assertIn(PLATE_TEXTS[1], str(page["content"]))
            self.assertEqual(2, site.served[PLATES_PATH])

    def test_look_images_the_viewer_and_a_region_of_it(self) -> None:
        with self.showing_plates() as (site, session):
            plain = self.session_result(session, "look")
            time.sleep(VIEWER_HISTORY_SECONDS)
            region = self.session_result(session, "look", "--region", "0,0,640,320")

            for looked in (plain, region):
                path = Path(cast("str", looked["path"]))
                self.assertGreater(dark_pixels(path), 0, looked)
                self.assertEqual([], looked["refs"])
            self.assertEqual([0, 0, 640, 320], region["region"])
            self.assertEqual(1, site.served[PLATES_PATH])

    def test_look_images_a_malformed_pdf_promptly(self) -> None:
        with PaperSite() as site, self.broker():
            session = self.session_name()
            self.session_result(session, "tab", "new", site.url(CORRUPT_PATH))
            started = time.monotonic()
            looked = self.session_result(session, "look")
            elapsed = time.monotonic() - started

            path = Path(cast("str", looked["path"]))
            self.assertGreater(dark_pixels(path), 0, looked)
            self.assertEqual([], looked["refs"])
            self.assertLess(elapsed, 5.0)
            self.assertEqual(1, site.served[CORRUPT_PATH])

    def test_commands_that_need_the_page_name_those_that_work_on_a_pdf(
        self,
    ) -> None:
        with self.showing_plates() as (_site, session):
            for command in (
                ("snapshot",),
                ("find", "text", "Atlas"),
                ("press", "End"),
                ("scroll", "down", "300"),
            ):
                error = self.session_error(session, *command)

                self.assertEqual(
                    {"code": "observation_failed", "detail": VIEWER_DETAIL},
                    {key: error[key] for key in ("code", "detail")},
                    command,
                )


@serial_live(
    reason="launches a private Firefox browser inside the 10 s tab.new timeout"
)
@engine_neutral
class LivePrivatePdfViewerTests(PdfViewerHarness, unittest.TestCase):
    def test_a_private_tab_reads_the_pdf_it_shows(self) -> None:
        with self.showing_plates() as (site, session):
            self.session_result(
                session, "tab", "new", "--private", site.url(PLATES_PATH)
            )

            read = self.session_result(session, "read")

            self.assertEqual("\n\n".join(PLATE_TEXTS), read["content"])


if __name__ == "__main__":
    unittest.main()
