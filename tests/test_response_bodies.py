from __future__ import annotations

import asyncio
import json
import unittest
from collections.abc import Awaitable, Coroutine
from unittest import mock

from betake.driver import DriverJsonResponse
from betake.page_data import REDACTED
from betake.response_bodies import ResponseBodies
from tests.hang_guard import HANG_GUARD_SECONDS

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
        declared_length: int | None = None,
    ) -> None:
        self.url = url
        self._body = body
        self.content_type = content_type
        self.navigation = navigation
        self.declared_length = declared_length
        self.request = object()
        self.body_reads = 0
        self.release = asyncio.Event()
        self.release.set()

    async def body(self) -> bytes:
        self.body_reads += 1
        await self.release.wait()
        return self._body


def respond(bodies: ResponseBodies, page: object, response: FakeResponse) -> None:
    bodies.responded(
        page,
        response.request,
        url=response.url,
        declared=response.content_type,
        length=response.declared_length,
        body=response.body,
        navigation=response.navigation,
    )


class SteppedTime:
    def __init__(self) -> None:
        self.now = 0.0
        self.reads = 0

    def monotonic(self) -> float:
        self.reads += 1
        return self.now

    async def advance(
        self, now: float, reader: asyncio.Task[tuple[DriverJsonResponse, ...]]
    ) -> None:
        self.now = now
        seen = self.reads
        while self.reads == seen and not reader.done():
            await asyncio.sleep(0)


async def guarded[Result](awaitable: Awaitable[Result]) -> Result:
    return await asyncio.wait_for(awaitable, HANG_GUARD_SECONDS)


def json_body(value: object) -> bytes:
    return json.dumps(value, separators=(",", ":")).encode()


class ResponseBodiesTests(unittest.IsolatedAsyncioTestCase):
    async def kept(self, bodies: ResponseBodies, page: object = PAGE) -> list[object]:
        return [
            json.loads(item.content)
            for item in await bodies.captured(page, HANG_GUARD_SECONDS)
        ]

    async def test_json_bodies_are_kept_in_arrival_order_without_headers(
        self,
    ) -> None:
        bodies = ResponseBodies()
        respond(bodies, PAGE, FakeResponse("https://a.test/1", json_body({"a": 1})))
        respond(
            bodies,
            PAGE,
            FakeResponse("https://a.test/page", b"<html>", content_type="text/html"),
        )
        respond(
            bodies,
            PAGE,
            FakeResponse(
                "https://a.test/2?token=abc",
                json_body({"b": 2, "id_token": "t"}),
                content_type="application/problem+json; charset=utf-8",
            ),
        )

        captured = await bodies.captured(PAGE, HANG_GUARD_SECONDS)

        self.assertEqual(
            [("https://a.test/1", 7), ("https://a.test/2?token=[redacted]", 22)],
            [(item.url, item.size) for item in captured],
        )
        self.assertEqual(
            [{"a": 1}, {"b": 2, "id_token": REDACTED}],
            [json.loads(item.content) for item in captured],
        )
        stored = b"".join(item.content + item.url.encode() for item in captured)
        self.assertNotIn(b"abc", stored)

    async def test_bodies_that_are_too_large_or_not_json_are_skipped(self) -> None:
        bodies = ResponseBodies(max_body_bytes=16)
        declared = FakeResponse(
            "https://a.test/big", json_body([1]), declared_length=17
        )
        respond(bodies, PAGE, declared)
        respond(bodies, PAGE, FakeResponse("https://a.test/long", json_body([1] * 9)))
        respond(bodies, PAGE, FakeResponse("https://a.test/bad", b"{nope"))

        self.assertEqual([], await self.kept(bodies))
        self.assertEqual(0, declared.body_reads)

    async def test_the_oldest_bodies_are_evicted_past_the_entry_bound(self) -> None:
        bodies = ResponseBodies(max_entries=2)
        for index in range(4):
            respond(
                bodies, PAGE, FakeResponse(f"https://a.test/{index}", b"[%d]" % index)
            )

        self.assertEqual([[2], [3]], await self.kept(bodies))

    async def test_the_oldest_bodies_are_evicted_past_the_byte_bound(self) -> None:
        bodies = ResponseBodies(max_bytes=14)
        for value in ("aaaa", "bbbb", "cc"):
            respond(bodies, PAGE, FakeResponse("https://a.test/", json_body([value])))

        self.assertEqual([["bbbb"], ["cc"]], await self.kept(bodies))
        self.assertEqual(14, bodies.kept_bytes(PAGE))

    async def test_tabs_are_bounded_separately(self) -> None:
        bodies = ResponseBodies(max_entries=1)
        respond(bodies, PAGE, FakeResponse("https://a.test/", b"[1]"))
        respond(bodies, OTHER_PAGE, FakeResponse("https://b.test/", b"[2]"))

        self.assertEqual([[1]], await self.kept(bodies, PAGE))
        self.assertEqual([[2]], await self.kept(bodies, OTHER_PAGE))

    async def test_a_new_document_drops_what_the_old_one_received(self) -> None:
        bodies = ResponseBodies(fresh_document_s=0.0)
        respond(bodies, PAGE, FakeResponse("https://a.test/old", b"[1]"))
        await bodies.captured(PAGE, HANG_GUARD_SECONDS)
        late = FakeResponse("https://a.test/late", b"[2]")
        late.release.clear()
        respond(bodies, PAGE, late)
        respond(
            bodies,
            PAGE,
            FakeResponse("https://a.test/doc.json", b"[3]", navigation=True),
        )
        bodies.navigated(PAGE)
        late.release.set()
        respond(bodies, PAGE, FakeResponse("https://a.test/new", b"[4]"))

        self.assertEqual([[3], [4]], await self.kept(bodies))

    async def test_navigations_that_bring_no_new_document_keep_bodies(self) -> None:
        bodies = ResponseBodies(fresh_document_s=0.0)
        respond(bodies, PAGE, FakeResponse("https://a.test/1", b"[1]"))
        bodies.navigated(PAGE)
        respond(
            bodies,
            PAGE,
            FakeResponse("https://ads.test/frame", b"[2]"),
        )
        bodies.navigated(PAGE)

        self.assertEqual([[1], [2]], await self.kept(bodies))

    async def test_closing_the_tab_drops_its_bodies_and_pending_reads(self) -> None:
        bodies = ResponseBodies()
        respond(bodies, PAGE, FakeResponse("https://a.test/1", b"[1]"))
        await bodies.captured(PAGE, HANG_GUARD_SECONDS)
        pending = FakeResponse("https://a.test/2", b"[2]")
        pending.release.clear()
        respond(bodies, PAGE, pending)
        await asyncio.sleep(0)

        bodies.forget(PAGE)
        pending.release.set()
        await asyncio.sleep(0.01)

        self.assertEqual([], await self.kept(bodies))
        self.assertEqual(0, bodies.kept_bytes(PAGE))

    async def test_reset_drops_every_tab(self) -> None:
        bodies = ResponseBodies()
        respond(bodies, PAGE, FakeResponse("https://a.test/", b"[1]"))
        respond(bodies, OTHER_PAGE, FakeResponse("https://b.test/", b"[2]"))
        await bodies.captured(PAGE, HANG_GUARD_SECONDS)
        await bodies.captured(OTHER_PAGE, HANG_GUARD_SECONDS)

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
            respond(bodies, PAGE, response)
        for response in responses:
            response.release.set()

        self.assertEqual([[0], [1]], await self.kept(bodies))


class RequestsInFlightTests(unittest.IsolatedAsyncioTestCase):
    def stepped_time(self) -> SteppedTime:
        clock = SteppedTime()
        patcher = mock.patch("betake.response_bodies.time", clock)
        patcher.start()
        self.addCleanup(patcher.stop)
        return clock

    def without_waiting(
        self, capture: Coroutine[object, object, tuple[DriverJsonResponse, ...]]
    ) -> tuple[DriverJsonResponse, ...]:
        try:
            capture.send(None)
        except StopIteration as finished:
            return finished.value
        capture.close()
        self.fail("captured waited")

    async def test_an_idle_tab_is_listed_without_waiting(self) -> None:
        bodies = ResponseBodies()
        respond(bodies, PAGE, FakeResponse("https://a.test/1", b"[1]"))
        await bodies.captured(PAGE, HANG_GUARD_SECONDS)

        captured = self.without_waiting(bodies.captured(PAGE, HANG_GUARD_SECONDS))

        self.assertEqual(1, len(captured))
        self.assertEqual(0, bodies.loading(PAGE))

    async def test_a_request_answered_within_the_bound_is_listed(self) -> None:
        self.stepped_time()
        bodies = ResponseBodies()
        response = FakeResponse("https://a.test/late", b"[1]")
        bodies.started(PAGE, response.request)
        self.assertEqual(1, bodies.loading(PAGE))

        async def answer() -> None:
            await asyncio.sleep(0)
            respond(bodies, PAGE, response)
            bodies.request_ended(PAGE, response.request)

        answering = asyncio.ensure_future(answer())
        captured = await guarded(bodies.captured(PAGE, 1.0))
        await guarded(answering)

        self.assertEqual(["https://a.test/late"], [item.url for item in captured])
        self.assertEqual(0, bodies.loading(PAGE))

    async def test_requests_past_the_bound_are_counted(self) -> None:
        bodies = ResponseBodies()
        bodies.started(PAGE, object())
        reading = FakeResponse("https://a.test/slow", b"[1]")
        reading.release.clear()
        respond(bodies, PAGE, reading)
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
        clock = self.stepped_time()
        bodies = ResponseBodies(fresh_document_s=0.3)
        respond(
            bodies,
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
        capturing = asyncio.ensure_future(bodies.captured(PAGE, 1.0))
        await asyncio.sleep(0)

        await guarded(clock.advance(0.15, capturing))
        self.assertFalse(capturing.done())
        bodies.started(PAGE, late.request)
        await guarded(clock.advance(0.2, capturing))
        respond(bodies, PAGE, late)

        async def settle() -> None:
            while bodies.loading(PAGE):
                await asyncio.sleep(0)
            clock.now = 0.3

        await guarded(settle())
        captured = await guarded(capturing)
        again = self.without_waiting(bodies.captured(PAGE, 1.0))

        self.assertEqual(["https://a.test/rows"], [item.url for item in captured])
        self.assertEqual(captured, again)

    async def test_the_fresh_document_wait_stays_within_the_bound(self) -> None:
        clock = self.stepped_time()
        bodies = ResponseBodies(fresh_document_s=5.0)
        respond(
            bodies,
            PAGE,
            FakeResponse(
                "https://a.test/chart",
                b"<p>",
                content_type="text/html",
                navigation=True,
            ),
        )
        bodies.navigated(PAGE)

        async def pass_the_bound() -> None:
            await asyncio.sleep(0)
            clock.now = 0.2

        passing = asyncio.ensure_future(pass_the_bound())
        self.assertEqual((), await guarded(bodies.captured(PAGE, 0.2)))
        await guarded(passing)
        self.assertEqual(0, bodies.loading(PAGE))

    async def test_a_new_document_stops_counting_the_old_requests(self) -> None:
        bodies = ResponseBodies()
        bodies.started(PAGE, object())
        bodies.started(OTHER_PAGE, object())
        respond(
            bodies,
            PAGE,
            FakeResponse(
                "https://a.test/next",
                b"<p>",
                content_type="text/html",
                navigation=True,
            ),
        )
        bodies.navigated(PAGE)
        bodies.started(PAGE, object())

        self.assertEqual(1, bodies.loading(PAGE))
        self.assertEqual(1, bodies.loading(OTHER_PAGE))
        bodies.forget(OTHER_PAGE)
        bodies.reset()
        self.assertEqual(0, bodies.loading(PAGE))
        self.assertEqual(0, bodies.loading(OTHER_PAGE))


if __name__ == "__main__":
    unittest.main()
