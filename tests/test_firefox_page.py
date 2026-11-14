from __future__ import annotations

import asyncio
import base64
import unittest
from collections.abc import Callable, Mapping
from typing import Final

from betake.driver import DriverBox, DriverFailureError, ElementInspectionKind
from betake.firefox_page import (
    CSS_PIXEL_SCALE,
    REPLACEMENT_POLL_SECONDS,
    SCALE_SOURCE,
    WAIT_POLL_SECONDS,
    FirefoxPageReads,
    FirefoxTarget,
)
from betake.observation import (
    ObservationAdapterError,
    ObservationAdapterFailure,
    ObservationFrame,
    ObservationLookupKind,
    ObservationNode,
)
from betake.protocol import ProtocolError
from betake.protocol.errors import OBSERVATION_FAILED, STALE_REF

URL: Final = "http://127.0.0.1/page"
FRAME_URL: Final = "http://127.0.0.1/frame"
TOP_DOCUMENT: Final = "top"
CHILD_DOCUMENT: Final = "child"
CHILD_FRAME: Final = 7

type Runner = Callable[[int, str, object, object], object]


def ready(document: str, entries: list[dict[str, object]], url: str = URL) -> object:
    return {
        "value": {"ready": True, "document": document, "url": url, "entries": entries}
    }


class ScriptedPage(FirefoxPageReads):
    def __init__(self, runner: Runner) -> None:
        self.runner = runner
        self.calls: list[tuple[int, str, object, object]] = []
        self.in_flight = 0
        self.frames: list[dict[str, object]] = [
            {"frame": 0, "parent": None, "url": URL},
            {"frame": CHILD_FRAME, "parent": 0, "url": FRAME_URL},
        ]

    def _handle(self, tab_id: str) -> str:
        return tab_id

    def _requests_holding(self, tab_id: str) -> int:
        return self.in_flight

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        assert params is not None
        if method == "describe_tab":
            return {"url": URL, "title": "page"}
        if method == "page_frames":
            return self.frames
        assert method == "page_run"
        frame, source = params["frame"], params["source"]
        assert isinstance(frame, int) and isinstance(source, str)
        call = (frame, source, params["arg"], params["receiver"])
        self.calls.append(call)
        return self.runner(*call)


def observing(frames: Mapping[int, object]) -> Runner:
    def run(frame: int, source: str, arg: object, receiver: object) -> object:
        assert "observe" in source
        return frames[frame]

    return run


class FirefoxCaptureTests(unittest.IsolatedAsyncioTestCase):
    async def test_flat_entries_become_a_document_with_targets(self) -> None:
        page = ScriptedPage(
            observing(
                {
                    0: ready(
                        TOP_DOCUMENT,
                        [
                            {"depth": 0, "role": "main"},
                            {"depth": 1, "role": "button", "name": "Save", "ref": "1"},
                            {"depth": 1, "role": "text", "value": "note"},
                        ],
                    )
                }
            )
        )
        captured = await page.capture("tab")
        self.assertEqual(captured.url, URL)
        (document,) = captured.document.parts
        assert isinstance(document, ObservationNode)
        self.assertEqual(document.role, "document")
        (main,) = document.children
        assert isinstance(main, ObservationNode)
        button, text = main.children
        assert isinstance(button, ObservationNode) and isinstance(text, ObservationNode)
        self.assertEqual(button.target, FirefoxTarget(0, TOP_DOCUMENT, "1"))
        self.assertTrue(button.interactive)
        self.assertEqual((text.role, text.name), ("text", "note"))

    async def test_a_referenced_frame_carries_its_child_document(self) -> None:
        page = ScriptedPage(
            observing(
                {
                    0: ready(
                        TOP_DOCUMENT,
                        [
                            {
                                "depth": 0,
                                "role": "iframe",
                                "ref": "2",
                                "frame": CHILD_FRAME,
                            }
                        ],
                    ),
                    CHILD_FRAME: ready(
                        CHILD_DOCUMENT,
                        [{"depth": 0, "role": "link", "name": "Inner", "ref": "1"}],
                        FRAME_URL,
                    ),
                }
            )
        )
        captured = await page.capture("tab")
        (document,) = captured.document.parts
        assert isinstance(document, ObservationNode)
        (frame,) = document.children
        assert isinstance(frame, ObservationFrame) and frame.document is not None
        self.assertEqual(frame.url, FRAME_URL)
        self.assertEqual(frame.target, FirefoxTarget(0, TOP_DOCUMENT, "2"))
        (link,) = frame.document.parts
        assert isinstance(link, ObservationNode)
        self.assertEqual(link.target, FirefoxTarget(CHILD_FRAME, CHILD_DOCUMENT, "1"))

    async def test_an_unreadable_child_frame_is_an_empty_document(self) -> None:
        page = ScriptedPage(
            observing(
                {
                    0: ready(
                        TOP_DOCUMENT,
                        [
                            {
                                "depth": 0,
                                "role": "iframe",
                                "ref": "2",
                                "frame": CHILD_FRAME,
                            }
                        ],
                    ),
                    CHILD_FRAME: {"gone": True},
                }
            )
        )
        captured = await page.capture("tab")
        (document,) = captured.document.parts
        assert isinstance(document, ObservationNode)
        (frame,) = document.children
        assert isinstance(frame, ObservationFrame) and frame.document is not None
        self.assertEqual((frame.url, frame.document.parts), (FRAME_URL, ()))

    async def test_an_unnamed_control_takes_its_content_name(self) -> None:
        page = ScriptedPage(
            observing(
                {
                    0: ready(
                        TOP_DOCUMENT,
                        [
                            {
                                "depth": 0,
                                "role": "link",
                                "ref": "1",
                                "contentName": "Home",
                            },
                            {"depth": 1, "role": "img", "name": "logo", "ref": "2"},
                        ],
                    )
                }
            )
        )
        captured = await page.capture("tab")
        (document,) = captured.document.parts
        assert isinstance(document, ObservationNode)
        (link,) = document.children
        assert isinstance(link, ObservationNode)
        self.assertEqual(link.name, "Home")

    async def test_a_scoped_capture_of_a_detached_ref_reports_detachment(self) -> None:
        def run(frame: int, source: str, arg: object, receiver: object) -> object:
            if "observe" in source:
                return ready(TOP_DOCUMENT, [])
            return {"stale": True}

        with self.assertRaises(ObservationAdapterError) as raised:
            await ScriptedPage(run).capture(
                "tab", target=FirefoxTarget(0, TOP_DOCUMENT, "9")
            )
        self.assertIs(
            raised.exception.failure, ObservationAdapterFailure.TARGET_DETACHED
        )

    async def test_failed_observations_keep_a_driver_class(self) -> None:
        for outcome in (
            {"thrown": "TypeError: boom"},
            {
                "value": {
                    "ready": True,
                    "document": TOP_DOCUMENT,
                    "url": URL,
                    "entries": [{"depth": 2, "role": "main"}],
                }
            },
            {"unexpected": True},
        ):
            with (
                self.subTest(outcome=outcome),
                self.assertRaises(ObservationAdapterError) as raised,
            ):
                await ScriptedPage(observing({0: outcome})).capture("tab")
            self.assertIs(
                raised.exception.failure,
                ObservationAdapterFailure.ACCESSIBILITY_CAPTURE,
            )

    async def test_a_browser_page_is_its_own_observation_failure(self) -> None:
        with self.assertRaises(ObservationAdapterError) as raised:
            await ScriptedPage(observing({0: {"unavailable": True}})).capture("tab")

        self.assertIs(raised.exception.failure, ObservationAdapterFailure.BROWSER_PAGE)


class FirefoxFindTests(unittest.IsolatedAsyncioTestCase):
    async def test_role_find_returns_hits_and_reports_name_mismatches(self) -> None:
        page = ScriptedPage(
            observing(
                {
                    0: ready(
                        TOP_DOCUMENT,
                        [
                            {
                                "depth": 0,
                                "role": "button",
                                "name": "Save",
                                "ref": "1",
                                "hit": True,
                            },
                            {
                                "depth": 0,
                                "role": "button",
                                "name": "Open",
                                "ref": "2",
                                "hit": False,
                            },
                        ],
                    )
                }
            )
        )
        (found,) = await page.find(
            "tab", ObservationLookupKind.ROLE, "button", name="save"
        )
        self.assertEqual(found.target, FirefoxTarget(0, TOP_DOCUMENT, "1"))
        missed = await page.find(
            "tab", ObservationLookupKind.ROLE, "button", name="close"
        )
        self.assertTrue(missed)
        self.assertTrue(all(match.name_mismatch for match in missed))

    async def test_text_find_reports_the_entry_text(self) -> None:
        page = ScriptedPage(
            observing(
                {
                    0: ready(
                        TOP_DOCUMENT,
                        [
                            {"depth": 0, "role": "paragraph", "ref": "1", "hit": True},
                            {"depth": 1, "role": "text", "value": "hello"},
                            {
                                "depth": 1,
                                "role": "link",
                                "name": "there",
                                "ref": "2",
                                "hit": False,
                            },
                        ],
                    )
                }
            )
        )
        found = await page.find("tab", ObservationLookupKind.TEXT, "hello")
        self.assertEqual(
            [(match.role, match.text) for match in found],
            [("paragraph", "hello there")],
        )

    async def test_an_unknown_role_finds_nothing_without_reading_the_page(self) -> None:
        page = ScriptedPage(observing({}))
        self.assertEqual(
            await page.find("tab", ObservationLookupKind.ROLE, "not-a-role"), ()
        )
        self.assertEqual(page.calls, [])


class FirefoxReadFailureTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_throwing_page_script_is_an_observation_failure(self) -> None:
        page = ScriptedPage(lambda *_: {"thrown": "Error: nope"})
        with self.assertRaises(DriverFailureError) as raised:
            await page.run_page_script("tab", "() => 1")
        self.assertEqual(raised.exception.code, OBSERVATION_FAILED)

    async def test_a_stale_element_read_is_a_stale_ref(self) -> None:
        page = ScriptedPage(lambda *_: {"stale": True})
        with self.assertRaises(ProtocolError) as raised:
            await page.inspect_element(
                "tab",
                target=FirefoxTarget(0, TOP_DOCUMENT, "1"),
                kind=ElementInspectionKind.VALUE,
            )
        self.assertEqual(raised.exception.code, STALE_REF)

    async def test_lists_with_detached_elements_are_retried_with_live_ones(
        self,
    ) -> None:
        kept = FirefoxTarget(0, TOP_DOCUMENT, "1")
        gone = FirefoxTarget(0, TOP_DOCUMENT, "2")

        def run(frame: int, source: str, arg: object, receiver: object) -> object:
            if "betakePage.live" in source:
                return {"value": [True, False]}
            assert isinstance(arg, dict)
            if len(arg["elements"]) == 2:
                return {"stale": True}
            return {"value": ["row text"]}

        page = ScriptedPage(run)
        self.assertEqual(await page.row_texts("tab", [kept, gone]), ("row text", None))


class FirefoxSettleTests(unittest.IsolatedAsyncioTestCase):
    async def test_settle_retries_at_once_in_the_document_that_replaced_its_own(
        self,
    ) -> None:
        replies = iter(({"gone": True}, {"value": None}))
        page = ScriptedPage(lambda *_: next(replies))

        await asyncio.wait_for(
            page.settle("tab", quiet_ms=50, timeout_ms=5_000), WAIT_POLL_SECONDS / 2
        )

        self.assertEqual(2, len(page.calls))

    async def test_settle_polls_briefly_until_a_replacement_document_is_current(
        self,
    ) -> None:
        replies = iter(({"gone": True}, {"gone": True}, {"value": None}))
        page = ScriptedPage(lambda *_: next(replies))
        loop = asyncio.get_running_loop()
        started = loop.time()

        await asyncio.wait_for(
            page.settle("tab", quiet_ms=50, timeout_ms=5_000), WAIT_POLL_SECONDS
        )

        self.assertGreaterEqual(loop.time() - started, REPLACEMENT_POLL_SECONDS)
        self.assertEqual(3, len(page.calls))

    async def test_settle_holds_while_the_page_has_requests_in_flight(self) -> None:
        page = ScriptedPage(lambda *_: {"value": None})
        page.in_flight = 1

        settling = asyncio.ensure_future(
            page.settle("tab", quiet_ms=50, timeout_ms=5_000)
        )
        await asyncio.sleep(WAIT_POLL_SECONDS * 3)
        self.assertFalse(settling.done())
        page.in_flight = 0

        await asyncio.wait_for(settling, WAIT_POLL_SECONDS * 2)

    async def test_requests_that_never_end_hold_a_settle_only_to_its_timeout(
        self,
    ) -> None:
        page = ScriptedPage(lambda *_: {"value": None})
        page.in_flight = 1

        await asyncio.wait_for(
            page.settle("tab", quiet_ms=50, timeout_ms=300), WAIT_POLL_SECONDS * 5
        )


if __name__ == "__main__":
    unittest.main()


VIEWPORT_SOURCE: Final = "() => [window.innerWidth, window.innerHeight]"


class PicturedPage(ScriptedPage):
    def __init__(self, device_scale: float) -> None:
        def run(frame: int, source: str, arg: object, receiver: object) -> object:
            if source == VIEWPORT_SOURCE:
                return {"value": [800, 600]}
            assert source == SCALE_SOURCE
            return {"value": device_scale}

        super().__init__(run)
        self.images: list[Mapping[str, object]] = []

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        if method != "page_image":
            return await super()._call(method, params)
        assert params is not None
        self.images.append(params)
        return {"png": base64.b64encode(b"pixels").decode()}


class FirefoxPixelTests(unittest.IsolatedAsyncioTestCase):
    async def test_pixels_are_read_at_css_scale_from_the_whole_pixels_in_view(
        self,
    ) -> None:
        page = PicturedPage(2.0)

        pixels = await page.capture_pixels("tab", DriverBox(790.5, -4.2, 20, 10))
        outside = await page.capture_pixels("tab", DriverBox(900, 10, 20, 10))

        self.assertEqual(b"pixels", pixels)
        self.assertIsNone(outside)
        (image,) = page.images
        self.assertEqual(CSS_PIXEL_SCALE, image["scale"])
        self.assertEqual(
            {"x": 790.0, "y": 0.0, "width": 10.0, "height": 6.0}, image["rect"]
        )

    async def test_a_region_renders_at_its_enlargement_or_the_device_scale(
        self,
    ) -> None:
        for device_scale, area, expected in (
            (1.0, DriverBox(0, 0, 45, 23), 4.0),
            (1.0, DriverBox(0, 0, 400, 200), 1.6),
            (2.0, DriverBox(0, 0, 800, 600), 2.0),
        ):
            with self.subTest(device_scale=device_scale, area=area):
                page = PicturedPage(device_scale)
                self.assertAlmostEqual(expected, await page._region_scale("tab", area))
