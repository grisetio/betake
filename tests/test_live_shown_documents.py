from __future__ import annotations

import stat
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import cast

from tests.broker_test_support import RunningBroker
from tests.live_engines import engine_neutral, parallel_live, serial_live
from tests.live_support import LiveHarness
from tests.paper_site import (
    ATLAS,
    ATLAS_NAME,
    ATLAS_PATH,
    LANDING_PATH,
    NOTES_PATH,
    PAPER,
    PAPER_NAME,
    PAPER_PATH,
    REDIRECT_PATH,
    REVISED_PATH,
    PaperSite,
    revision,
)


class ShownDocumentHarness(LiveHarness):
    @contextmanager
    def browsing(self) -> Iterator[tuple[PaperSite, str]]:
        with PaperSite() as site, RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            yield site, self.session_name()
            self.stop_browser()

    def assert_paper_kept(self, saved: dict[str, object], final_url: str) -> None:
        path = Path(cast("str", saved.pop("path")))
        self.assertEqual(
            {
                "name": PAPER_NAME,
                "type": "application/pdf",
                "size": len(PAPER),
                "kind": "document",
                "final_url": final_url,
            },
            saved,
        )
        self.assertEqual(self.root / "downloads", path.parent)
        self.assertEqual(PAPER, path.read_bytes())
        self.assertEqual(0o600, stat.S_IMODE(path.lstat().st_mode))


@parallel_live
@engine_neutral
class LiveShownDocumentTests(ShownDocumentHarness, unittest.TestCase):
    def test_a_pdf_the_tab_shows_inline_is_saved_from_the_bytes_it_received(
        self,
    ) -> None:
        with self.browsing() as (site, session):
            opened = self.session_result(session, "tab", "new", site.url(REDIRECT_PATH))
            final_url = site.url(f"{PAPER_PATH}?from=doi")

            saved = self.session_result(session, "save")
            again = self.session_result(session, "save")

            self.assertEqual(final_url, opened["url"])
            self.assertNotIn("downloads", opened)
            self.assert_paper_kept(saved, final_url)
            self.assert_paper_kept(again, final_url)
            self.assertEqual(1, site.served[PAPER_PATH])
            self.assertEqual(1, site.served[REDIRECT_PATH])

    def test_a_file_restored_from_history_is_not_saved_from_a_later_load_of_its_address(
        self,
    ) -> None:
        with self.browsing() as (site, session):
            address = site.url(REVISED_PATH)
            self.session_result(session, "tab", "new", address)
            self.session_result(session, "open", site.url(NOTES_PATH))
            self.session_result(session, "open", address)
            later = self.session_result(session, "save")
            self.session_result(session, "back")
            self.session_result(session, "back")

            shown = self.session_result(session, "read")
            error = self.session_error(session, "save")

            self.assertEqual(revision(2), Path(cast("str", later["path"])).read_bytes())
            self.assertIn(revision(1).decode().strip(), str(shown["content"]))
            self.assertEqual(2, site.served[REVISED_PATH])
            self.assertEqual(1, site.served[NOTES_PATH])
            self.assertEqual("not_found", error["code"])
            self.assertIn("did not keep the bytes", str(error["detail"]))

    def test_without_a_ref_a_web_page_is_refused_with_what_save_keeps(
        self,
    ) -> None:
        with self.browsing() as (site, session):
            self.session_result(session, "tab", "new", site.url(PAPER_PATH))
            self.session_result(session, "open", site.url(LANDING_PATH))

            error = self.session_error(session, "save")

            self.assertEqual("not_found", error["code"])
            self.assertIn("the tab shows a web page", str(error["detail"]))
            self.assertIn("such as a PDF", str(error["detail"]))
            self.assertIn("save @REF keeps an image", str(error["detail"]))
            self.assertEqual([], list((self.root / "downloads").iterdir()))

    def test_open_tab_new_and_tab_list_name_the_file_a_tab_shows(self) -> None:
        with self.browsing() as (site, session):
            created = self.session_result(session, "tab", "new", site.url(PAPER_PATH))
            listed = self.session_result(session, "tab", "list")
            page = self.session_result(session, "open", site.url(LANDING_PATH))
            reopened = self.session_result(session, "back")
            plain = self.cli(session, "tab", "new", site.url(REVISED_PATH))

            shown = {"name": PAPER_NAME, "type": "application/pdf", "size": len(PAPER)}
            self.assertEqual(shown, created["file"])
            tabs = cast("list[dict[str, object]]", listed["tabs"])
            self.assertEqual([shown], [tab["file"] for tab in tabs])
            self.assertNotIn("file", page)
            self.assertEqual(
                shown["type"], cast("dict[str, object]", reopened["file"])["type"]
            )
            self.assertEqual(
                f'file: "revised.txt" text/plain {len(revision(1))} bytes',
                plain.stdout.splitlines()[-1],
            )
            self.assertEqual(1, site.served[REVISED_PATH])

    def test_a_large_pdf_fetched_in_ranges_by_the_viewer_is_saved_whole(
        self,
    ) -> None:
        with self.browsing() as (site, session):
            created = self.session_result(session, "tab", "new", site.url(ATLAS_PATH))

            saved = self.session_result(session, "save")

            path = Path(cast("str", saved.pop("path")))
            self.assertEqual(ATLAS, path.read_bytes())
            self.assertEqual(
                {
                    "name": ATLAS_NAME,
                    "type": "application/pdf",
                    "size": len(ATLAS),
                    "kind": "document",
                    "final_url": site.url(ATLAS_PATH),
                },
                saved,
            )
            self.assertEqual(
                len(ATLAS), cast("dict[str, object]", created["file"])["size"]
            )
            self.assertTrue(site.ranges, "the viewer asked for no byte range")
            self.assertEqual(1 + len(site.ranges), site.served[ATLAS_PATH])


@serial_live(
    reason="launches a private Firefox browser inside the 10 s tab.new timeout"
)
@engine_neutral
class LivePrivateShownDocumentTests(ShownDocumentHarness, unittest.TestCase):
    def test_a_private_tab_saves_the_pdf_it_shows_the_same_way(self) -> None:
        with self.browsing() as (site, session):
            self.session_result(
                session, "tab", "new", "--private", site.url(PAPER_PATH)
            )

            saved = self.session_result(session, "save")

            self.assert_paper_kept(saved, site.url(PAPER_PATH))
            self.assertEqual(1, site.served[PAPER_PATH])


if __name__ == "__main__":
    unittest.main()
