from __future__ import annotations

import random
import unittest
from collections.abc import Mapping, Sequence

from live_web.challenge_input import (
    CHECKBOX_SELECTORS,
    PATH_STEP_MIN_PX,
    PATH_STEPS,
    PRESS_DELAY_SECONDS,
    SETTLE_DELAY_SECONDS,
    STEP_DELAY_SECONDS,
    WIDGET_CHECKBOX_INSET,
    WIDGET_CHECKBOX_SIDE,
    WIDGET_READY_DELAY_SECONDS,
    Point,
    aim_inside,
    click_checkbox_with_pointer,
    pointer_path,
)

BOX = {"x": 400.0, "y": 300.0, "width": 24.0, "height": 24.0}


class FakeElement:
    def __init__(self, box: Mapping[str, float] | None, log: list[str]) -> None:
        self.box = box
        self.log = log

    async def bounding_box(self) -> Mapping[str, float] | None:
        return self.box

    async def scroll_into_view_if_needed(self, *, timeout: float) -> None:
        self.log.append("scroll")


class FakeLocator:
    def __init__(self, elements: Sequence[FakeElement]) -> None:
        self.elements = elements

    async def all(self) -> list[FakeLocator]:
        return [FakeLocator([element]) for element in self.elements]

    async def element_handle(self, *, timeout: float) -> FakeElement:
        return self.elements[0]


class FakeFrame:
    def __init__(
        self,
        found: Mapping[str, Sequence[FakeElement]] | None = None,
        *,
        url: str = "http://127.0.0.1:1/",
        element: FakeElement | None = None,
    ) -> None:
        self.found = {} if found is None else found
        self.selectors: list[str] = []
        self.url = url
        self.element = element

    def locator(self, selector: str) -> FakeLocator:
        self.selectors.append(selector)
        return FakeLocator(self.found.get(selector, ()))

    async def frame_element(self) -> FakeElement:
        if self.element is None:
            raise AssertionError("only widget frames are located by their element")
        return self.element

    async def wait_for_load_state(self, state: str, *, timeout: float) -> None:
        assert self.element is not None
        self.element.log.append(f"loaded:{state}")


class FakeMouse:
    def __init__(self, log: list[str]) -> None:
        self.log = log
        self.moves: list[Point] = []

    async def move(self, x: float, y: float) -> None:
        self.moves.append(Point(x, y))
        self.log.append("move")

    async def down(self) -> None:
        self.log.append("down")

    async def up(self) -> None:
        self.log.append("up")


class FakePage:
    def __init__(self, log: list[str], main: FakeFrame, *children: FakeFrame) -> None:
        self.log = log
        self.main_frame = main
        self.frames = [main, *children]
        self.mouse = FakeMouse(self.log)


class Sleeps:
    def __init__(self) -> None:
        self.delays: list[float] = []

    async def __call__(self, delay: float) -> None:
        self.delays.append(delay)


TURNSTILE_URL = (
    "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/b/turnstile/if/"
    "ov2/av0/rcv0/0/abc12/3x00000000000000000000FF/light/fbE/normal/auto/"
)
WIDGET_BOX = {"x": 8.0, "y": 100.0, "width": 300.0, "height": 65.0}


def checkbox(
    log: list[str], box: Mapping[str, float] | None = BOX
) -> Mapping[str, Sequence[FakeElement]]:
    return {CHECKBOX_SELECTORS[0]: [FakeElement(box, log)]}


def widget(
    log: list[str],
    box: Mapping[str, float] | None = WIDGET_BOX,
    url: str = TURNSTILE_URL,
) -> FakeFrame:
    return FakeFrame(url=url, element=FakeElement(box, log))


class PointerPathTests(unittest.TestCase):
    def test_the_path_is_gradual_and_ends_on_the_target(self) -> None:
        start, end = Point(900.0, 100.0), Point(412.0, 312.0)

        path = pointer_path(start, end, random.Random(7))

        self.assertIn(len(path), PATH_STEPS)
        self.assertEqual(end, path[-1])
        total = ((start.x - end.x) ** 2 + (start.y - end.y) ** 2) ** 0.5
        steps = [
            ((a.x - b.x) ** 2 + (a.y - b.y) ** 2) ** 0.5
            for a, b in zip([start, *path], path, strict=False)
        ]
        self.assertLess(max(steps), total / 3)

    def test_a_short_move_takes_few_steps_close_to_its_line(self) -> None:
        start, end = Point(400.0, 300.0), Point(406.0, 300.0)

        for seed in range(20):
            path = pointer_path(start, end, random.Random(seed))
            with self.subTest(seed=seed):
                self.assertLessEqual(len(path), 6 / PATH_STEP_MIN_PX)
                self.assertEqual(end, path[-1])
                self.assertTrue(all(abs(point.y - 300.0) <= 1.5 for point in path))

    def test_a_still_pointer_moves_once(self) -> None:
        point = Point(400.0, 300.0)

        self.assertEqual([point], pointer_path(point, point, random.Random(1)))

    def test_paths_differ_between_clicks(self) -> None:
        start, end = Point(900.0, 100.0), Point(412.0, 312.0)

        paths = {
            tuple(pointer_path(start, end, random.Random(seed))) for seed in range(5)
        }

        self.assertGreater(len(paths), 1)

    def test_the_aim_stays_inside_the_box_away_from_its_edges(self) -> None:
        rng = random.Random(3)
        for _ in range(50):
            point = aim_inside(BOX, rng)
            self.assertGreaterEqual(point.x, BOX["x"] + BOX["width"] * 0.25)
            self.assertLessEqual(point.x, BOX["x"] + BOX["width"] * 0.75)
            self.assertGreaterEqual(point.y, BOX["y"] + BOX["height"] * 0.25)
            self.assertLessEqual(point.y, BOX["y"] + BOX["height"] * 0.75)


class CheckboxClickTests(unittest.IsolatedAsyncioTestCase):
    async def test_the_pointer_travels_then_settles_presses_and_releases(self) -> None:
        log: list[str] = []
        page = FakePage(log, FakeFrame(), FakeFrame(checkbox(log)))
        sleeps = Sleeps()

        clicked = await click_checkbox_with_pointer(
            page, rng=random.Random(1), sleep=sleeps
        )

        self.assertTrue(clicked)
        moves = page.mouse.moves
        self.assertGreater(len(moves), min(PATH_STEPS))
        final = moves[-1]
        self.assertTrue(BOX["x"] <= final.x <= BOX["x"] + BOX["width"])
        self.assertTrue(BOX["y"] <= final.y <= BOX["y"] + BOX["height"])
        self.assertEqual(["scroll"], log[:1])
        self.assertEqual(["down", "up"], log[-2:])
        self.assertEqual(
            ["move"] * len(moves), [entry for entry in log if entry == "move"]
        )
        self.assertEqual(len(moves) + 1, len(sleeps.delays))
        step_delays = sleeps.delays[:-2]
        self.assertTrue(
            all(
                STEP_DELAY_SECONDS[0] <= delay <= STEP_DELAY_SECONDS[1]
                for delay in step_delays
            )
        )
        settle, press = sleeps.delays[-2:]
        self.assertTrue(SETTLE_DELAY_SECONDS[0] <= settle <= SETTLE_DELAY_SECONDS[1])
        self.assertTrue(PRESS_DELAY_SECONDS[0] <= press <= PRESS_DELAY_SECONDS[1])

    async def test_the_pointer_never_jumps_straight_to_the_checkbox(self) -> None:
        log: list[str] = []
        page = FakePage(log, FakeFrame(checkbox(log)))

        await click_checkbox_with_pointer(page, rng=random.Random(2), sleep=Sleeps())

        inside = [
            point
            for point in page.mouse.moves
            if BOX["x"] <= point.x <= BOX["x"] + BOX["width"]
            and BOX["y"] <= point.y <= BOX["y"] + BOX["height"]
        ]
        self.assertLess(len(inside), len(page.mouse.moves) / 2)
        self.assertGreaterEqual(len(page.mouse.moves), min(PATH_STEPS))

    async def test_frames_inside_the_page_are_searched_before_the_page_itself(
        self,
    ) -> None:
        log: list[str] = []
        inner = {"x": 10.0, "y": 10.0, "width": 20.0, "height": 20.0}
        page = FakePage(
            log, FakeFrame(checkbox(log, BOX)), FakeFrame(checkbox(log, inner))
        )

        await click_checkbox_with_pointer(page, rng=random.Random(4), sleep=Sleeps())

        final = page.mouse.moves[-1]
        self.assertTrue(10.0 <= final.x <= 30.0)
        self.assertTrue(10.0 <= final.y <= 30.0)

    async def test_the_page_itself_is_searched_when_no_frame_has_a_checkbox(
        self,
    ) -> None:
        log: list[str] = []
        page = FakePage(log, FakeFrame(checkbox(log)), FakeFrame())

        self.assertTrue(
            await click_checkbox_with_pointer(
                page, rng=random.Random(5), sleep=Sleeps()
            )
        )

    async def test_role_checkboxes_are_found_too(self) -> None:
        log: list[str] = []
        found = {CHECKBOX_SELECTORS[1]: [FakeElement(BOX, log)]}
        page = FakePage(log, FakeFrame(), FakeFrame(found))

        self.assertTrue(
            await click_checkbox_with_pointer(
                page, rng=random.Random(6), sleep=Sleeps()
            )
        )

    async def test_hidden_and_tiny_checkboxes_are_not_clicked(self) -> None:
        log: list[str] = []
        tiny = {"x": 5.0, "y": 5.0, "width": 1.0, "height": 1.0}
        page = FakePage(
            log, FakeFrame(checkbox(log, None)), FakeFrame(checkbox(log, tiny))
        )

        clicked = await click_checkbox_with_pointer(
            page, rng=random.Random(8), sleep=Sleeps()
        )

        self.assertFalse(clicked)
        self.assertEqual([], page.log)

    async def test_a_page_without_checkboxes_is_left_untouched(self) -> None:
        log: list[str] = []
        page = FakePage(log, FakeFrame(), FakeFrame())

        clicked = await click_checkbox_with_pointer(page, sleep=Sleeps())

        self.assertFalse(clicked)
        self.assertEqual([], page.log)


class WidgetCheckboxClickTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_widget_without_a_reachable_checkbox_is_clicked_on_its_box(
        self,
    ) -> None:
        log: list[str] = []
        page = FakePage(log, FakeFrame(), widget(log))
        sleeps = Sleeps()

        clicked = await click_checkbox_with_pointer(
            page, rng=random.Random(9), sleep=sleeps
        )

        self.assertTrue(clicked)
        left = WIDGET_BOX["x"] + WIDGET_CHECKBOX_INSET
        top = WIDGET_BOX["y"] + (WIDGET_BOX["height"] - WIDGET_CHECKBOX_SIDE) / 2
        final = page.mouse.moves[-1]
        self.assertTrue(left <= final.x <= left + WIDGET_CHECKBOX_SIDE)
        self.assertTrue(top <= final.y <= top + WIDGET_CHECKBOX_SIDE)
        self.assertEqual(["loaded:load", "scroll"], log[:2])
        self.assertEqual(["down", "up"], log[-2:])
        ready = sleeps.delays[0]
        self.assertTrue(
            WIDGET_READY_DELAY_SECONDS[0] <= ready <= WIDGET_READY_DELAY_SECONDS[1]
        )

    async def test_a_reachable_checkbox_is_preferred_over_the_widget_box(
        self,
    ) -> None:
        log: list[str] = []
        page = FakePage(log, FakeFrame(), widget(log), FakeFrame(checkbox(log)))

        await click_checkbox_with_pointer(page, rng=random.Random(10), sleep=Sleeps())

        final = page.mouse.moves[-1]
        self.assertTrue(BOX["x"] <= final.x <= BOX["x"] + BOX["width"])
        self.assertNotIn("loaded:load", log)

    async def test_other_frames_and_hidden_or_small_widgets_are_not_clicked(
        self,
    ) -> None:
        log: list[str] = []
        small = {"x": 8.0, "y": 100.0, "width": 30.0, "height": 65.0}
        page = FakePage(
            log,
            FakeFrame(),
            widget(log, url="https://ads.example/turnstile/if/frame"),
            widget(log, box=None),
            widget(log, box=small),
        )

        clicked = await click_checkbox_with_pointer(
            page, rng=random.Random(11), sleep=Sleeps()
        )

        self.assertFalse(clicked)
        self.assertEqual([], page.mouse.moves)


if __name__ == "__main__":
    unittest.main()
