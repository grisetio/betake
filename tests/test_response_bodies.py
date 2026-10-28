from __future__ import annotations

import asyncio
import json
import unittest
from types import SimpleNamespace

from live_web.page_data import REDACTED
from live_web.response_bodies import ResponseBodies

PAGE = object()
OTHER_PAGE = object()


class FakeResponse:
    def __init__(
        self,
        url: str,
        body: bytes,
        *,
        content_type: str = "application/json",
        navigation: bool = False,
        child_frame: bool = False,
        declared_length: str | None = None,
    ) -> None:
        self.url = url
        self._body = body
        self.headers = {"content-type": content_type, "set-cookie": "sid=secret"}
        if declared_length is not None:
            self.headers["content-length"] = declared_length
        self.request = FakeRequest(navigation, child_frame)
        self.body_reads = 0
        self.release = asyncio.Event()
        self.release.set()

    async def body(self) -> bytes:
        self.body_reads += 1
        await self.release.wait()
        return self._body


class FakeRequest:
    def __init__(
        self,
        navigation: bool = False,
        child_frame: bool = False,
        resource_type: str = "fetch",
    ) -> None:
        self._navigation = navigation
        self.resource_type = resource_type
        self.frame = SimpleNamespace(parent_frame=object() if child_frame else None)

    def is_navigation_request(self) -> bool:
        return self._navigation

    @property
    def headers(self) -> dict[str, str]:
        raise AssertionError("request headers must never be read")

    async def all_headers(self) -> dict[str, str]:
        raise AssertionError("request headers must never be read")


def json_body(value: object) -> bytes:
    return json.dumps(value, separators=(",", ":")).encode()


class ResponseBodiesTests(unittest.IsolatedAsyncioTestCase):
    async def kept(self, bodies: ResponseBodies, page: object = PAGE) -> list[object]:
        return [json.loads(item.content) for item in await bodies.captured(page, 1.0)]

    async def test_json_bodies_are_kept_in_arrival_order_without_headers(
        self,
    ) -> None:
        bodies = ResponseBodies()
        bodies.response(PAGE, FakeResponse("https://a.test/1", json_body({"a": 1})))
        bodies.response(
            PAGE,
            FakeResponse("https://a.test/page", b"<html>", content_type="text/html"),
        )
        bodies.response(
            PAGE,
            FakeResponse(
                "https://a.test/2?token=abc",
                json_body({"b": 2, "id_token": "t"}),
                content_type="application/problem+json; charset=utf-8",
            ),
        )

        captured = await bodies.captured(PAGE, 1.0)

        self.assertEqual(
            [("https://a.test/1", 7), ("https://a.test/2?token=[redacted]", 22)],
            [(item.url, item.size) for item in captured],
        )
        self.assertEqual(
            [{"a": 1}, {"b": 2, "id_token": REDACTED}],
            [json.loads(item.content) for item in captured],
        )
        stored = b"".join(item.content + item.url.encode() for item in captured)
        self.assertNotIn(b"sid=secret", stored)
        self.assertNotIn(b"abc", stored)

    async def test_bodies_that_are_too_large_or_not_json_are_skipped(self) -> None:
        bodies = ResponseBodies(max_body_bytes=16)
        declared = FakeResponse(
            "https://a.test/big", json_body([1]), declared_length="17"
        )
        bodies.response(PAGE, declared)
        bodies.response(PAGE, FakeResponse("https://a.test/long", json_body([1] * 9)))
        bodies.response(PAGE, FakeResponse("https://a.test/bad", b"{nope"))

        self.assertEqual([], await self.kept(bodies))
        self.assertEqual(0, declared.body_reads)

    async def test_the_oldest_bodies_are_evicted_past_the_entry_bound(self) -> None:
        bodies = ResponseBodies(max_entries=2)
        for index in range(4):
            bodies.response(
                PAGE, FakeResponse(f"https://a.test/{index}", b"[%d]" % index)
            )

        self.assertEqual([[2], [3]], await self.kept(bodies))

    async def test_the_oldest_bodies_are_evicted_past_the_byte_bound(self) -> None:
        bodies = ResponseBodies(max_bytes=14)
        for value in ("aaaa", "bbbb", "cc"):
            bodies.response(PAGE, FakeResponse("https://a.test/", json_body([value])))

        self.assertEqual([["bbbb"], ["cc"]], await self.kept(bodies))
        self.assertEqual(14, bodies.kept_bytes(PAGE))

    async def test_tabs_are_bounded_separately(self) -> None:
        bodies = ResponseBodies(max_entries=1)
        bodies.response(PAGE, FakeResponse("https://a.test/", b"[1]"))
        bodies.response(OTHER_PAGE, FakeResponse("https://b.test/", b"[2]"))

        self.assertEqual([[1]], await self.kept(bodies, PAGE))
        self.assertEqual([[2]], await self.kept(bodies, OTHER_PAGE))

    async def test_a_new_document_drops_what_the_old_one_received(self) -> None:
        bodies = ResponseBodies(fresh_document_s=0.0)
        bodies.response(PAGE, FakeResponse("https://a.test/old", b"[1]"))
        await bodies.captured(PAGE, 1.0)
        late = FakeResponse("https://a.test/late", b"[2]")
        late.release.clear()
        bodies.response(PAGE, late)
        bodies.response(
            PAGE,
            FakeResponse("https://a.test/doc.json", b"[3]", navigation=True),
        )
        bodies.navigated(PAGE)
        late.release.set()
        bodies.response(PAGE, FakeResponse("https://a.test/new", b"[4]"))

        self.assertEqual([[3], [4]], await self.kept(bodies))

    async def test_same_document_and_child_frame_navigations_keep_bodies(
        self,
    ) -> None:
        bodies = ResponseBodies(fresh_document_s=0.0)
        bodies.response(PAGE, FakeResponse("https://a.test/1", b"[1]"))
        bodies.navigated(PAGE)
        bodies.response(
            PAGE,
            FakeResponse(
                "https://ads.test/frame", b"[2]", navigation=True, child_frame=True
            ),
        )
        bodies.navigated(PAGE)

        self.assertEqual([[1], [2]], await self.kept(bodies))

    async def test_closing_the_tab_drops_its_bodies_and_pending_reads(self) -> None:
        bodies = ResponseBodies()
        bodies.response(PAGE, FakeResponse("https://a.test/1", b"[1]"))
        await bodies.captured(PAGE, 1.0)
        pending = FakeResponse("https://a.test/2", b"[2]")
        pending.release.clear()
        bodies.response(PAGE, pending)
        await asyncio.sleep(0)

        bodies.forget(PAGE)
        pending.release.set()
        await asyncio.sleep(0.01)

        self.assertEqual([], await self.kept(bodies))
        self.assertEqual(0, bodies.kept_bytes(PAGE))

    async def test_reset_drops_every_tab(self) -> None:
        bodies = ResponseBodies()
        bodies.response(PAGE, FakeResponse("https://a.test/", b"[1]"))
        bodies.response(OTHER_PAGE, FakeResponse("https://b.test/", b"[2]"))
        await bodies.captured(PAGE, 1.0)
        await bodies.captured(OTHER_PAGE, 1.0)

        bodies.reset()

        self.assertEqual([], await self.kept(bodies, PAGE))
        self.assertEqual([], await self.kept(bodies, OTHER_PAGE))

    async def test_concurrent_reads_per_tab_are_bounded(self) -> None:
        bodies = ResponseBodies(max_reading=2)
        responses = [
            FakeResponse(f"https://a.test/{index}", b"[%d]" % index)
            for index in range(4)
        ]
        for response in responses:
            response.release.clear()
            bodies.response(PAGE, response)
        for response in responses:
            response.release.set()

        self.assertEqual([[0], [1]], await self.kept(bodies))


class RequestsInFlightTests(unittest.IsolatedAsyncioTestCase):
    async def test_an_idle_tab_is_listed_without_waiting(self) -> None:
        bodies = ResponseBodies()
        bodies.response(PAGE, FakeResponse("https://a.test/1", b"[1]"))
        await bodies.captured(PAGE, 1.0)
        loop = asyncio.get_running_loop()
        started = loop.time()

        captured = await bodies.captured(PAGE, 1.0)

        self.assertLess(loop.time() - started, 0.01)
        self.assertEqual(1, len(captured))
        self.assertEqual(0, bodies.loading(PAGE))

    async def test_a_request_answered_within_the_bound_is_listed(self) -> None:
        bodies = ResponseBodies()
        response = FakeResponse("https://a.test/late", b"[1]")
        bodies.requested(PAGE, response.request)
        self.assertEqual(1, bodies.loading(PAGE))

        async def answer() -> None:
            await asyncio.sleep(0.1)
            bodies.response(PAGE, response)
            bodies.request_ended(PAGE, response.request)

        answering = asyncio.ensure_future(answer())
        captured = await bodies.captured(PAGE, 1.0)
        await answering

        self.assertEqual(["https://a.test/late"], [item.url for item in captured])
        self.assertEqual(0, bodies.loading(PAGE))

    async def test_requests_past_the_bound_are_counted(self) -> None:
        bodies = ResponseBodies()
        bodies.requested(PAGE, FakeRequest())
        reading = FakeResponse("https://a.test/slow", b"[1]")
        reading.release.clear()
        bodies.response(PAGE, reading)
        loop = asyncio.get_running_loop()
        started = loop.time()

        captured = await bodies.captured(PAGE, 0.2)

        self.assertGreaterEqual(loop.time() - started, 0.2)
        self.assertEqual((), captured)
        self.assertEqual(2, bodies.loading(PAGE))
        reading.release.set()

    async def test_a_fresh_document_waits_for_requests_not_yet_reported(
        self,
    ) -> None:
        bodies = ResponseBodies(fresh_document_s=0.3)
        bodies.response(
            PAGE,
            FakeResponse(
                "https://a.test/chart",
                b"<p>",
                content_type="text/html",
                navigation=True,
            ),
        )
        bodies.navigated(PAGE)
        late = FakeResponse("https://a.test/rows", b"[1]")

        async def report() -> None:
            await asyncio.sleep(0.15)
            bodies.requested(PAGE, late.request)
            await asyncio.sleep(0.05)
            bodies.response(PAGE, late)

        reporting = asyncio.ensure_future(report())
        captured = await bodies.captured(PAGE, 1.0)
        await reporting
        loop = asyncio.get_running_loop()
        started = loop.time()
        again = await bodies.captured(PAGE, 1.0)

        self.assertEqual(["https://a.test/rows"], [item.url for item in captured])
        self.assertEqual(captured, again)
        self.assertLess(loop.time() - started, 0.01)

    async def test_the_fresh_document_wait_stays_within_the_bound(self) -> None:
        bodies = ResponseBodies(fresh_document_s=5.0)
        bodies.response(
            PAGE,
            FakeResponse(
                "https://a.test/chart",
                b"<p>",
                content_type="text/html",
                navigation=True,
            ),
        )
        bodies.navigated(PAGE)
        loop = asyncio.get_running_loop()
        started = loop.time()

        self.assertEqual((), await bodies.captured(PAGE, 0.2))
        self.assertLess(loop.time() - started, 0.5)
        self.assertEqual(0, bodies.loading(PAGE))

    async def test_only_requests_that_may_return_json_are_counted(self) -> None:
        bodies = ResponseBodies()
        for resource_type in ("document", "script", "image", "stylesheet"):
            bodies.requested(PAGE, FakeRequest(resource_type=resource_type))
        xhr = FakeRequest(resource_type="xhr")
        bodies.requested(PAGE, xhr)
        page = FakeResponse("https://a.test/page", b"<p>", content_type="text/html")
        bodies.requested(PAGE, page.request)

        self.assertEqual(2, bodies.loading(PAGE))
        bodies.response(PAGE, page)
        self.assertEqual(1, bodies.loading(PAGE))
        bodies.request_ended(PAGE, xhr)
        self.assertEqual(0, bodies.loading(PAGE))

    async def test_a_new_document_stops_counting_the_old_requests(self) -> None:
        bodies = ResponseBodies()
        bodies.requested(PAGE, FakeRequest())
        bodies.requested(OTHER_PAGE, FakeRequest())
        bodies.response(
            PAGE,
            FakeResponse(
                "https://a.test/next",
                b"<p>",
                content_type="text/html",
                navigation=True,
            ),
        )
        bodies.navigated(PAGE)
        bodies.requested(PAGE, FakeRequest())

        self.assertEqual(1, bodies.loading(PAGE))
        self.assertEqual(1, bodies.loading(OTHER_PAGE))
        bodies.forget(OTHER_PAGE)
        bodies.reset()
        self.assertEqual(0, bodies.loading(PAGE))
        self.assertEqual(0, bodies.loading(OTHER_PAGE))


if __name__ == "__main__":
    unittest.main()
