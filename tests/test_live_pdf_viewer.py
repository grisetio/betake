from __future__ import annotations

import time
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import cast

from PIL import Image

from betake.shown_documents import VIEWER_DETAIL
from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import engine_neutral
from tests.paper_site import PLATE_TEXTS, PLATES_PATH, PaperSite

DARK: int = 96
VIEWER_HISTORY_SECONDS: float = 1.5


def dark_pixels(path: Path) -> int:
    with Image.open(path) as image:
        histogram = image.convert("L").histogram()
    return sum(histogram[:DARK])


@engine_neutral
class LivePdfViewerTests(InProcessLiveHarness, unittest.TestCase):
    @contextmanager
    def showing_plates(self) -> Iterator[tuple[PaperSite, str]]:
        with (
            PaperSite() as site,
            RunningBroker(self.in_process_broker(), start_browser=False),
        ):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", site.url(PLATES_PATH))
            yield site, session
            self.stop_browser()

    def test_read_and_wait_take_the_text_of_a_pdf_from_the_viewer(self) -> None:
        with self.showing_plates() as (site, session):
            read = self.session_result(session, "read")
            self.session_result(session, "wait", "--text", PLATE_TEXTS[-1])

            self.assertEqual("\n\n".join(PLATE_TEXTS), read["content"])
            self.assertEqual(1, site.served[PLATES_PATH])

    def test_a_private_tab_reads_the_pdf_it_shows(self) -> None:
        with self.showing_plates() as (site, session):
            self.session_result(
                session, "tab", "new", "--private", site.url(PLATES_PATH)
            )

            read = self.session_result(session, "read")

            self.assertEqual("\n\n".join(PLATE_TEXTS), read["content"])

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


if __name__ == "__main__":
    unittest.main()
