from __future__ import annotations

import unittest

from betake.downloads import DOWNLOAD_MAX_BYTES
from betake.driver import DriverMediaBody, MediaKind
from betake.page_media import (
    SourceCandidate,
    data_url_body,
    is_storable,
    largest_source,
    media_file,
    parse_srcset,
)

PAGE = object()
BASE = "https://shop.test/gallery/"


class SrcsetTests(unittest.TestCase):
    def test_candidates_keep_commas_inside_urls_and_read_descriptors(self) -> None:
        self.assertEqual(
            [
                SourceCandidate("https://cdn.test/w_400,h_300/a.jpg", 400),
                SourceCandidate("b.jpg", None, 2.0),
                SourceCandidate("c.jpg"),
                SourceCandidate("d.jpg", 1600),
            ],
            parse_srcset(
                "https://cdn.test/w_400,h_300/a.jpg 400w, b.jpg 2x,c.jpg,\n"
                "  d.jpg 1600w"
            ),
        )

    def test_the_widest_candidate_wins_across_picture_sources(self) -> None:
        self.assertEqual(
            "https://shop.test/gallery/wide-2000.avif",
            largest_source(
                base=BASE,
                src="photo.jpg",
                current_src=BASE + "photo-400.jpg",
                srcsets=[
                    "wide-1200.avif 1200w, wide-2000.avif 2000w",
                    "photo-400.jpg 400w, photo-1600.jpg 1600w",
                ],
                layout_width=200,
            ),
        )

    def test_density_candidates_scale_with_the_layout_width(self) -> None:
        self.assertEqual(
            "https://img.test/a@3x.png",
            largest_source(
                base=BASE,
                src="a.png",
                current_src="",
                srcsets=["a@2x.png 2x, https://img.test/a@3x.png 3x, a-500.png 500w"],
                layout_width=200,
            ),
        )

    def test_a_plain_image_uses_its_source_or_what_it_shows(self) -> None:
        self.assertEqual(
            BASE + "plain.png",
            largest_source(
                base=BASE,
                src=" plain.png ",
                current_src="",
                srcsets=[""],
                layout_width=0,
            ),
        )
        self.assertEqual(
            "blob:x",
            largest_source(
                base=BASE, src="", current_src="blob:x", srcsets=[], layout_width=0
            ),
        )
        self.assertIsNone(
            largest_source(
                base=BASE, src="", current_src="", srcsets=[], layout_width=0
            )
        )


class MediaFileTests(unittest.TestCase):
    def test_data_urls_are_decoded_without_a_request(self) -> None:
        self.assertEqual(
            DriverMediaBody(b"\x89PNG", "image/png"),
            data_url_body("data:image/png;base64,iVBORw=="),
        )
        self.assertEqual(
            DriverMediaBody(b"<svg/>", "image/svg+xml"),
            data_url_body("data:image/svg+xml,%3Csvg/%3E"),
        )
        self.assertIsNone(data_url_body("https://shop.test/a.png"))

    def test_names_follow_the_url_and_the_served_type(self) -> None:
        png = DriverMediaBody(b"x", "image/png")
        self.assertEqual(
            ("photo-1600.png", "image/png"),
            media_file(MediaKind.IMAGE, "https://a.test/i/photo-1600.png?s=1", png),
        )
        self.assertEqual(
            ("render.webp", "image/webp"),
            media_file(
                MediaKind.IMAGE,
                "https://a.test/render.php",
                DriverMediaBody(b"x", "image/webp; q=1"),
            ),
        )
        self.assertEqual(
            ("poster.jpg", "image/jpeg"),
            media_file(
                MediaKind.POSTER,
                "https://a.test/v/",
                DriverMediaBody(b"x", "image/jpeg"),
            ),
        )
        self.assertEqual(
            ("canvas.png", "image/png"), media_file(MediaKind.CANVAS, None, png)
        )
        self.assertEqual(
            ("hero.svg", "image/svg+xml"),
            media_file(
                MediaKind.BACKGROUND,
                "https://a.test/hero.svg",
                DriverMediaBody(b"<svg/>", "text/plain"),
            ),
        )
        self.assertEqual(
            ("login.html", "text/html"),
            media_file(
                MediaKind.IMAGE,
                "https://a.test/login.png",
                DriverMediaBody(b"<html>", "text/html; charset=utf-8"),
            ),
        )

    def test_only_bounded_image_files_are_stored(self) -> None:
        self.assertTrue(is_storable(DriverMediaBody(b"x"), "image/png"))
        self.assertFalse(is_storable(DriverMediaBody(b"x"), "text/html"))
        self.assertFalse(is_storable(DriverMediaBody(b""), "image/png"))
        self.assertFalse(
            is_storable(DriverMediaBody(b"x" * (DOWNLOAD_MAX_BYTES + 1)), "image/png")
        )


if __name__ == "__main__":
    unittest.main()
