from __future__ import annotations

import asyncio
import base64
import unittest
from collections.abc import Mapping
from typing import cast

from betake.driver import DriverBox, DriverPoint, DriverTextChunk
from betake.firefox_channel import driver_error
from betake.firefox_page import VIEWER_LOADING_DETAIL, WAIT_POLL_SECONDS
from betake.firefox_viewer import (
    VIEWER_LEFT_DETAIL,
    VIEWER_TEXT_CUT_DETAIL,
    viewer_frame,
    viewer_text,
)
from betake.observation import (
    ObservationAdapterError,
    ObservationAdapterFailure,
    ObservationEngine,
    ObservationEngineError,
    ObservationErrorCode,
)
from betake.output_bounds import HARD_OUTPUT_BYTES
from betake.protocol import ProtocolError
from betake.protocol.errors import (
    BROWSER_STATE_CHANGED,
    OBSERVATION_FAILED,
    OUTPUT_TOO_LARGE,
    WAIT_TIMEOUT,
)
from betake.shown_documents import VIEWER_DETAIL, ViewerShown
from tests.test_firefox_page import ScriptedPage

PAPER_TEXT = "Atlas of estuary channels\n\nPlate two shows the northern delta"
PNG = b"viewer-pixels"


class ViewerPage(ScriptedPage):
    def __init__(self, text_replies: list[object] | None = None) -> None:
        super().__init__(lambda *_: {"viewer": True})
        self.text_replies = text_replies or [{"text": PAPER_TEXT, "whole": True}]
        self.asked: list[tuple[str, Mapping[str, object]]] = []

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        assert params is not None
        if method == "viewer_text":
            self.asked.append((method, params))
            return self.text_replies.pop(0)
        if method == "viewer_view":
            self.asked.append((method, params))
            return {"viewport": [1440, 739], "scale": 2, "scroll": [0, 912]}
        if method == "page_image":
            self.asked.append((method, params))
            return {"png": base64.b64encode(PNG).decode()}
        return await super()._call(method, params)


class ViewerTextTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_pdf_tab_is_read_from_its_viewer(self) -> None:
        page = ViewerPage()

        rendered = await page.read_rendered_text("tab")

        self.assertEqual((DriverTextChunk(PAPER_TEXT),), rendered.parts)
        ((method, params),) = page.asked
        self.assertEqual("viewer_text", method)
        self.assertEqual(HARD_OUTPUT_BYTES, params["maxChars"])
        self.assertGreater(cast("int", params["waitMs"]), 0)

    async def test_a_pdf_still_loading_says_so(self) -> None:
        page = ViewerPage([{"loading": True}])

        with self.assertRaises(ProtocolError) as raised:
            await page.read_rendered_text("tab")

        self.assertEqual(
            (WAIT_TIMEOUT, VIEWER_LOADING_DETAIL),
            (raised.exception.code, raised.exception.detail),
        )

    async def test_waiting_for_text_keeps_polling_while_the_pdf_loads(self) -> None:
        page = ViewerPage([{"loading": True}, {"text": PAPER_TEXT, "whole": True}])

        await asyncio.wait_for(
            page.wait_for_text("tab", "northern delta", timeout_ms=5_000),
            WAIT_POLL_SECONDS * 5,
        )

        self.assertEqual(
            [0, 0], [params["waitMs"] for _, params in page.asked if params]
        )

    async def test_settling_a_pdf_tab_needs_no_page_script(self) -> None:
        page = ViewerPage()

        await asyncio.wait_for(
            page.settle("tab", quiet_ms=50, timeout_ms=5_000), WAIT_POLL_SECONDS
        )

        self.assertEqual(1, len(page.calls))

    def test_viewer_replies_are_text_loading_or_gone(self) -> None:
        self.assertEqual(PAPER_TEXT, viewer_text({"text": PAPER_TEXT, "whole": True}))
        self.assertIsNone(viewer_text({"loading": True}))
        for reply in ({"gone": True}, None):
            with self.assertRaises(ProtocolError) as raised:
                viewer_text(reply)
            self.assertEqual(
                (BROWSER_STATE_CHANGED, VIEWER_LEFT_DETAIL),
                (raised.exception.code, raised.exception.detail),
            )
        with self.assertRaises(ProtocolError) as raised:
            viewer_text({"whole": True})
        self.assertEqual(OBSERVATION_FAILED, raised.exception.code)

    def test_text_the_viewer_cut_short_is_refused_as_too_large(self) -> None:
        for reply in ({"text": PAPER_TEXT, "whole": False}, {"text": PAPER_TEXT}):
            with self.assertRaises(ProtocolError) as raised:
                viewer_text(reply)
            self.assertEqual(
                (OUTPUT_TOO_LARGE, VIEWER_TEXT_CUT_DETAIL),
                (raised.exception.code, raised.exception.detail),
            )


class ViewerLookTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_pdf_tab_is_imaged_through_its_viewer(self) -> None:
        page = ViewerPage()

        view = await page.capture_view("tab")

        self.assertEqual(PNG, view.png)
        self.assertEqual((1440, 739), (view.width, view.height))
        self.assertEqual(DriverPoint(0, 912), view.scroll)
        self.assertEqual((), view.marks)
        image = page.asked[-1][1]
        self.assertEqual(
            {"x": 0.0, "y": 0.0, "width": 1440.0, "height": 739.0}, image["rect"]
        )
        self.assertEqual(2.0, image["scale"])

    async def test_a_region_of_a_pdf_tab_is_enlarged(self) -> None:
        page = ViewerPage()

        view = await page.capture_view("tab", region=DriverBox(10, 20, 400, 200))

        self.assertEqual((400, 200), (view.width, view.height))
        self.assertEqual(DriverPoint(10, 20), view.origin)
        image = page.asked[-1][1]
        self.assertEqual(
            {"x": 10.0, "y": 20.0, "width": 400.0, "height": 200.0}, image["rect"]
        )
        self.assertEqual(2.0, image["scale"])

    def test_the_viewer_frame_is_checked(self) -> None:
        frame = viewer_frame({"viewport": [800, 600], "scale": 1, "scroll": [0, 0]})

        self.assertEqual(DriverBox(0, 0, 800, 600), frame.viewport)
        for reply in (
            {"viewport": [800, 600], "scale": 0, "scroll": [0, 0]},
            {"viewport": [0, 600], "scale": 1, "scroll": [0, 0]},
            {"gone": True},
        ):
            with self.assertRaises(ProtocolError):
                viewer_frame(reply)


class ViewerRefusalTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_snapshot_of_a_pdf_tab_names_the_commands_that_work(
        self,
    ) -> None:
        page = ViewerPage()

        with self.assertRaises(ObservationAdapterError) as adapted:
            await page.capture("tab")
        with self.assertRaises(ObservationEngineError) as raised:
            await ObservationEngine(page).snapshot("workspace", "tab")

        self.assertEqual(
            ObservationAdapterFailure.FILE_VIEWER, adapted.exception.failure
        )
        self.assertEqual(
            (ObservationErrorCode.OBSERVATION_FAILED, VIEWER_DETAIL),
            (raised.exception.code, raised.exception.detail),
        )

    async def test_page_scripts_on_a_pdf_tab_name_the_commands_that_work(
        self,
    ) -> None:
        page = ViewerPage()

        with self.assertRaises(ViewerShown) as raised:
            await page.run_page_script("tab", "() => 1")

        self.assertEqual(OBSERVATION_FAILED, raised.exception.code)

    def test_input_refused_by_the_viewer_names_the_commands_that_work(self) -> None:
        self.assertIsInstance(driver_error({"class": "viewer"}), ViewerShown)

    def test_the_refusal_is_one_line_naming_read_look_and_save(self) -> None:
        self.assertEqual(
            "the tab shows a PDF in the browser's viewer; use betake read, "
            "betake look or betake save",
            VIEWER_DETAIL,
        )


if __name__ == "__main__":
    unittest.main()
