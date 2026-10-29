from __future__ import annotations

import asyncio
import unittest

from live_web.downloads import DOWNLOAD_MAX_BYTES
from live_web.driver import DriverMediaBody, MediaKind
from live_web.page_media import (
    MediaResponses,
    SourceCandidate,
    data_url_body,
    is_storable,
    largest_source,
    media_file,
    parse_srcset,
)

PAGE = object()
BASE = "https://shop.test/gallery/"


class FakeRequest:
    def __init__(self, resource_type: str, url: str = "") -> None:
        self.resource_type = resource_type
        self.url = url

    @property
    def headers(self) -> dict[str, str]:
        raise AssertionError("request headers must never be read")


class FakeResponse:
    def __init__(
        self,
        url: str,
        body: bytes = b"\x89PNG",
        *,
        content_type: str = "image/png",
        resource_type: str = "image",
        status: int = 200,
    ) -> None:
        self.url = url
        self.status = status
        self._body = body
        self.headers = {"content-type": content_type, "set-cookie": "sid=1"}
        self.request = FakeRequest(resource_type, url)

    async def body(self) -> bytes:
        return self._body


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


class MediaResponsesTests(unittest.IsolatedAsyncioTestCase):
    async def test_received_media_is_read_back_by_url(self) -> None:
        media = MediaResponses()
        media.response(PAGE, FakeResponse("https://a.test/a.png", b"png"))
        media.response(
            PAGE,
            FakeResponse(
                "https://a.test/api",
                b"{}",
                content_type="application/json",
                resource_type="fetch",
            ),
        )

        self.assertEqual(
            DriverMediaBody(b"png", "image/png"),
            await media.received(PAGE, "https://a.test/a.png"),
        )
        self.assertIsNone(await media.received(PAGE, "https://a.test/api"))
        self.assertIsNone(await media.received(object(), "https://a.test/a.png"))

    async def test_failed_responses_are_not_media(self) -> None:
        media = MediaResponses()
        media.response(PAGE, FakeResponse("https://a.test/a.png", status=404))

        self.assertIsNone(await media.received(PAGE, "https://a.test/a.png"))

    async def test_a_revalidation_keeps_the_body_an_earlier_document_received(
        self,
    ) -> None:
        media = MediaResponses()
        media.response(PAGE, FakeResponse("https://a.test/a.png", b"png"))
        media.response(PAGE, FakeResponse("https://a.test/a.png", b"", status=304))

        self.assertEqual(
            DriverMediaBody(b"png", "image/png"),
            await media.received(PAGE, "https://a.test/a.png"),
        )

    async def test_a_tab_remembers_media_whose_latest_response_was_a_revalidation(
        self,
    ) -> None:
        media = MediaResponses()
        media.response(PAGE, FakeResponse("https://a.test/a.png", b"", status=304))
        media.response(PAGE, FakeResponse("https://a.test/b.png", b"", status=304))
        media.response(PAGE, FakeResponse("https://a.test/b.png", b"png"))

        self.assertTrue(media.revalidated(PAGE, "https://a.test/a.png#view"))
        self.assertFalse(media.revalidated(PAGE, "https://a.test/b.png"))
        self.assertFalse(media.revalidated(object(), "https://a.test/a.png"))
        media.forget(PAGE)
        self.assertFalse(media.revalidated(PAGE, "https://a.test/a.png"))

    async def test_urls_match_without_their_fragments(self) -> None:
        media = MediaResponses()
        arrived = media.expect(PAGE, "https://a.test/a.png#load")
        response = FakeResponse("https://a.test/a.png", b"png")

        media.response(PAGE, response)

        self.assertIs(response, await asyncio.wait_for(arrived, 1))
        media.unexpect(PAGE, "https://a.test/a.png#load")
        self.assertEqual(
            DriverMediaBody(b"png", "image/png"),
            await media.received(PAGE, "https://a.test/a.png#view"),
        )

    async def test_the_oldest_handles_go_past_the_bound(self) -> None:
        media = MediaResponses(max_entries=2)
        for index in range(3):
            media.response(PAGE, FakeResponse(f"https://a.test/{index}.png"))

        self.assertIsNone(await media.received(PAGE, "https://a.test/0.png"))
        self.assertIsNotNone(await media.received(PAGE, "https://a.test/2.png"))

    async def test_an_expected_url_resolves_with_its_response(self) -> None:
        media = MediaResponses()
        arrived = media.expect(PAGE, "https://a.test/big.png")
        response = FakeResponse("https://a.test/big.png")

        media.response(PAGE, response)

        self.assertIs(response, await asyncio.wait_for(arrived, 1))
        media.unexpect(PAGE, "https://a.test/big.png")

    async def test_media_the_tab_is_still_loading_is_read_back_once_it_arrives(
        self,
    ) -> None:
        media = MediaResponses()
        response = FakeResponse("https://a.test/cover.png", b"png")
        media.requested(PAGE, response.request)

        async def arrive() -> None:
            await asyncio.sleep(0.05)
            media.response(PAGE, response)
            media.request_ended(PAGE, response.request)

        arriving = asyncio.ensure_future(arrive())
        received = await media.received(
            PAGE, "https://a.test/cover.png#view", timeout_s=5
        )
        await arriving

        self.assertEqual(DriverMediaBody(b"png", "image/png"), received)

    async def test_media_the_tab_fails_to_load_stops_the_wait_without_a_body(
        self,
    ) -> None:
        media = MediaResponses()
        request = FakeRequest("image", "https://a.test/cover.png")
        media.requested(PAGE, request)
        asyncio.get_running_loop().call_soon(media.request_ended, PAGE, request)

        received = await asyncio.wait_for(
            media.received(PAGE, "https://a.test/cover.png", timeout_s=30), 1
        )

        self.assertIsNone(received)

    async def test_only_media_the_tab_is_loading_is_waited_for(self) -> None:
        media = MediaResponses()
        media.requested(PAGE, FakeRequest("fetch", "https://a.test/cover.png"))
        media.requested(PAGE, FakeRequest("image", "https://a.test/other.png"))
        media.requested(object(), FakeRequest("image", "https://a.test/cover.png"))

        received = await asyncio.wait_for(
            media.received(PAGE, "https://a.test/cover.png", timeout_s=30), 1
        )

        self.assertIsNone(received)

    async def test_forgetting_a_tab_drops_its_handles_and_waiters(self) -> None:
        media = MediaResponses()
        media.response(PAGE, FakeResponse("https://a.test/a.png"))
        arrived = media.expect(PAGE, "https://a.test/b.png")

        media.forget(PAGE)

        self.assertTrue(arrived.cancelled())
        self.assertIsNone(await media.received(PAGE, "https://a.test/a.png"))


if __name__ == "__main__":
    unittest.main()
