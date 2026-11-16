from __future__ import annotations

import base64
import json
import unittest
from collections.abc import Mapping

from betake.downloads import DOWNLOAD_MAX_BYTES
from betake.driver import DriverMediaBody
from betake.firefox_data import (
    DATA_BODY_EVENT,
    DATA_REQUEST_ENDED_EVENT,
    DATA_REQUEST_EVENT,
    DATA_RESPONSE_EVENT,
    FirefoxPageData,
    FirefoxResponseTap,
    data_watch_request,
    decoded_body,
    media_reply_body,
)
from betake.page_data import DATA_BODY_MAX_BYTES, REDACTED
from betake.page_media import NOT_MODIFIED
from betake.protocol import ProtocolError
from betake.response_bodies import ResponseBodies

TAB = "1"
PNG = b"\x89PNG\r\n\x1a\nmedia"


def wire(content: bytes) -> str:
    return base64.urlsafe_b64encode(content).decode()


def responded(
    request: str, url: str, *, body: bool = True, **extra: object
) -> dict[str, object]:
    return {
        "name": DATA_RESPONSE_EVENT,
        "request": request,
        "url": url,
        "declared": "application/json",
        "length": None,
        "body": body,
        **extra,
    }


def arrived(request: str, content: bytes | str | None) -> dict[str, object]:
    return {
        "name": DATA_BODY_EVENT,
        "request": request,
        "body": wire(content) if isinstance(content, bytes) else content,
    }


class FirefoxResponseTapTests(unittest.IsolatedAsyncioTestCase):
    def tap(self) -> FirefoxResponseTap:
        return FirefoxResponseTap(ResponseBodies(fresh_document_s=0.0))

    async def kept(self, tap: FirefoxResponseTap) -> list[tuple[str, object]]:
        return [
            (item.url, json.loads(item.content))
            for item in await tap.captured(TAB, 1.0)
        ]

    async def test_bodies_the_parent_sends_are_kept_with_secrets_blanked(self) -> None:
        tap = self.tap()
        tap.event(TAB, responded("7", "https://a.test/me?token=abc"))
        tap.event(TAB, arrived("7", b'{"name":"a","access_token":"t"}'))

        self.assertEqual(
            [
                (
                    "https://a.test/me?token=[redacted]",
                    {"name": "a", "access_token": REDACTED},
                )
            ],
            await self.kept(tap),
        )

    async def test_responses_without_a_usable_body_are_not_listed(self) -> None:
        tap = self.tap()
        tap.event(TAB, responded("1", "https://a.test/skipped", body=False))
        tap.event(TAB, responded("2", "https://a.test/failed"))
        tap.event(TAB, arrived("2", None))
        tap.event(TAB, responded("3", "https://a.test/garbled"))
        tap.event(TAB, arrived("3", "not base64!"))
        tap.event(TAB, responded("4", "https://a.test/kept"))
        tap.event(TAB, arrived("4", b"[4]"))

        self.assertEqual([("https://a.test/kept", [4])], await self.kept(tap))

    async def test_a_new_document_drops_the_old_documents_bodies(self) -> None:
        tap = self.tap()
        tap.event(TAB, responded("1", "https://a.test/old"))
        tap.event(TAB, arrived("1", b"[1]"))
        tap.event(
            TAB, responded("2", "https://a.test/page", body=False, navigation=True)
        )
        tap.navigated(TAB)
        tap.event(TAB, responded("3", "https://a.test/new"))
        tap.event(TAB, arrived("3", b"[3]"))

        self.assertEqual([("https://a.test/new", [3])], await self.kept(tap))

    async def test_open_requests_are_counted_until_they_end(self) -> None:
        tap = self.tap()
        tap.event(TAB, {"name": DATA_REQUEST_EVENT, "request": "1"})
        tap.event(TAB, {"name": DATA_REQUEST_EVENT, "request": "2"})
        tap.event(TAB, {"name": DATA_REQUEST_ENDED_EVENT, "request": "1"})

        self.assertEqual(1, tap.loading(TAB))

    async def test_requests_hold_a_settle_until_they_stop(self) -> None:
        tap = self.tap()
        tap.event(TAB, {"name": DATA_REQUEST_EVENT, "request": "1"})
        tap.event(TAB, responded("1", "https://a.test/listing", body=False))

        self.assertEqual(1, tap.holding(TAB))
        tap.event(TAB, {"name": DATA_REQUEST_ENDED_EVENT, "request": "1"})
        self.assertEqual(0, tap.holding(TAB))

    async def test_requests_stay_in_flight_until_they_stop(self) -> None:
        tap = self.tap()
        tap.event(TAB, {"name": DATA_REQUEST_EVENT, "request": "1"})

        self.assertEqual(1, tap.in_flight(TAB, 60))
        self.assertEqual(0, tap.in_flight("other-tab", 60))
        tap.event(TAB, {"name": DATA_REQUEST_ENDED_EVENT, "request": "1"})
        self.assertEqual(0, tap.in_flight(TAB, 60))

    async def test_forgetting_a_tab_cancels_bodies_still_on_their_way(self) -> None:
        tap = self.tap()
        tap.event(TAB, responded("1", "https://a.test/pending"))
        tap.forget(TAB)
        tap.event(TAB, arrived("1", b"[1]"))

        self.assertEqual([], await self.kept(tap))


class FirefoxDataWireTests(unittest.TestCase):
    def test_bodies_decode_only_within_their_bound(self) -> None:
        self.assertEqual(b"[1]", decoded_body(wire(b"[1]"), 3))
        self.assertIsNone(decoded_body(wire(b"[1]"), 2))
        self.assertIsNone(decoded_body("%%%", 3))
        self.assertIsNone(decoded_body(None, 3))

    def test_media_replies_carry_their_bytes_and_declared_type(self) -> None:
        self.assertEqual(
            DriverMediaBody(PNG, "image/png"),
            media_reply_body({"body": wire(PNG), "type": "image/png"}),
        )
        self.assertEqual(
            DriverMediaBody(PNG, None), media_reply_body({"body": wire(PNG)})
        )
        self.assertIsNone(media_reply_body({}))
        self.assertIsNone(media_reply_body(None))

    def test_the_parent_is_given_the_brokers_bounds(self) -> None:
        request = json.loads(json.dumps(data_watch_request()))

        self.assertEqual(
            (DATA_BODY_MAX_BYTES, DOWNLOAD_MAX_BYTES),
            (request["json"]["maxBodyBytes"], request["media"]["maxBodyBytes"]),
        )


class ScriptedPage(FirefoxPageData):
    def __init__(self, replies: Mapping[str, object], *, drawn: bool) -> None:
        self._tap = FirefoxResponseTap()
        self.replies = replies
        self.drawn = drawn
        self.calls: list[str] = []

    def _handle(self, tab_id: str) -> str:
        return tab_id

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        self.calls.append(method)
        if method == "page_run":
            return {"value": self.drawn}
        return self.replies.get(method, {})


class FirefoxRequestMediaTests(unittest.IsolatedAsyncioTestCase):
    async def requested(
        self, replies: Mapping[str, object], *, drawn: bool = True
    ) -> tuple[DriverMediaBody | ProtocolError, list[str]]:
        page = ScriptedPage(replies, drawn=drawn)
        try:
            return await page.request_media(TAB, "https://a.test/a.png"), page.calls
        except ProtocolError as error:
            return error, page.calls

    async def test_the_bytes_the_load_received_are_returned(self) -> None:
        body, calls = await self.requested(
            {"media_arrived": {"status": 200, "body": wire(PNG), "type": "image/png"}}
        )

        self.assertEqual(DriverMediaBody(PNG, "image/png"), body)
        self.assertNotIn("media_cached", calls)

    async def test_a_revalidated_load_is_refused(self) -> None:
        refused, _ = await self.requested({"media_arrived": {"status": NOT_MODIFIED}})

        self.assertIsInstance(refused, ProtocolError)
        self.assertIn("confirmed it unchanged", str(refused))

    async def test_an_image_drawn_from_memory_is_read_from_the_browsers_cache(
        self,
    ) -> None:
        body, _ = await self.requested(
            {
                "media_arrived": {"status": None, "revalidated": False},
                "media_cached": {"body": wire(PNG), "type": "image/png"},
            }
        )

        self.assertEqual(DriverMediaBody(PNG, "image/png"), body)

    async def test_an_image_drawn_from_memory_without_a_cached_copy_is_refused(
        self,
    ) -> None:
        refused, _ = await self.requested(
            {"media_arrived": {"status": None, "revalidated": False}}
        )

        self.assertIsInstance(refused, ProtocolError)
        self.assertIn("memory cache", str(refused))

    async def test_a_source_that_never_loaded_is_refused(self) -> None:
        refused, calls = await self.requested(
            {"media_arrived": {"status": None, "revalidated": False}}, drawn=False
        )

        self.assertIsInstance(refused, ProtocolError)
        self.assertNotIn("media_cached", calls)


if __name__ == "__main__":
    unittest.main()
