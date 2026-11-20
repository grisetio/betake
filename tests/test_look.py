from __future__ import annotations

import json
import stat
import tempfile
import tomllib
import unittest
from collections.abc import Iterable, Sequence
from io import BytesIO
from pathlib import Path
from typing import TYPE_CHECKING, cast

from betake.broker import Broker
from betake.driver import (
    DriverAccessibilityNode,
    DriverBox,
    DriverClickable,
    DriverControlMark,
    DriverGeometry,
    DriverPageSnapshot,
    DriverPlacement,
    DriverPoint,
    DriverRenderedText,
    DriverSnapshotDocument,
    DriverTextChunk,
    DriverView,
    VisibleInputMarker,
)
from betake.look_image import (
    PINNED_NUMPY_VERSION,
    PINNED_PILLOW_VERSION,
    scale_view,
)
from tests.broker_client import (
    error_of,
    result_of,
    run_cli,
)
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
)

if TYPE_CHECKING:
    from PIL.Image import Image

URL = "https://example.test/"


def blank_png(width: int, height: int) -> bytes:
    from PIL import Image

    output = BytesIO()
    Image.new("RGB", (width, height), (255, 255, 255)).save(output, format="PNG")
    return output.getvalue()


def opened(png: bytes) -> Image:
    from PIL import Image

    return Image.open(BytesIO(png)).convert("RGB")


def broker(root: Path, driver: FakeDriver) -> Broker:
    return Broker(
        root / "broker.sock",
        driver=driver,
    )


def control(role: str, name: str, target: object) -> DriverAccessibilityNode:
    return DriverAccessibilityNode(role, name, target=target, interactive=True)


def cli_json(root: Path, *arguments: str) -> dict[str, object]:
    completed = run_cli(root, (*arguments, "--json"))
    return json.loads(completed.stdout)


class GearedDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.parts: dict[object, float] = {}
        self.pressed: DriverPoint | None = None

    async def drag_at(
        self,
        tab_id: str,
        start: DriverPoint,
        end: DriverPoint,
        *,
        scroll: DriverPoint,
        mark_visible_input: VisibleInputMarker,
        hold: bool = False,
    ) -> None:
        self.pressed = start
        await super().drag_at(
            tab_id,
            start,
            end,
            scroll=scroll,
            mark_visible_input=mark_visible_input,
            hold=hold,
        )

    async def geometry(
        self, tab_id: str, targets: Sequence[object], *, shown: bool = False
    ) -> DriverGeometry:
        held = self.held_pointers.get(tab_id)
        travel = (
            0.0 if held is None or self.pressed is None else held.x - self.pressed.x
        )

        def placed(target: object) -> DriverPlacement | None:
            times = self.parts.get(target)
            if times is None:
                return None
            x = 40 + times * travel
            return DriverPlacement(
                DriverBox(x, 60, 80, 20), DriverPoint(x, 60), DriverPoint(0, 0)
            )

        return DriverGeometry(
            DriverPoint(0, 0), tuple(placed(target) for target in targets)
        )


class LookDependencyTests(unittest.TestCase):
    def test_every_install_carries_the_pinned_imaging_look_needs(self) -> None:
        project = tomllib.loads(
            (Path(__file__).parents[1] / "pyproject.toml").read_text()
        )
        dependencies = project["project"]["dependencies"]
        self.assertIn(f"pillow=={PINNED_PILLOW_VERSION}", dependencies)
        self.assertIn(f"numpy=={PINNED_NUMPY_VERSION}", dependencies)


class ScaleViewTests(unittest.TestCase):
    def test_images_are_left_clean_and_boxes_keep_their_slots(self) -> None:
        view = DriverView(
            blank_png(200, 100),
            200,
            100,
            (DriverBox(40, 40, 60, 30), None, DriverBox(150, 60, 30, 30)),
        )

        image = scale_view(view, max_edge=1280)

        self.assertEqual((200, 100), (image.width, image.height))
        self.assertEqual(
            {(255, 255, 255)},
            set(cast("Iterable[tuple[int, int, int]]", opened(image.png).getdata())),
        )
        self.assertEqual(
            (DriverBox(40, 40, 60, 30), None, DriverBox(150, 60, 30, 30)), image.boxes
        )

    def test_large_views_shrink_to_the_edge_limit_and_boxes_follow(self) -> None:
        view = DriverView(
            blank_png(2000, 1000), 2000, 1000, (DriverBox(1000, 500, 400, 200),)
        )

        image = scale_view(view, max_edge=1000)

        self.assertEqual((1000, 500), (image.width, image.height))
        self.assertEqual((DriverBox(500, 250, 200, 100),), image.boxes)
        self.assertEqual(2.0, image.page_pixels_per_pixel)

    def test_small_views_enlarge_up_to_the_zoom_limit_only_when_allowed(
        self,
    ) -> None:
        view = DriverView(blank_png(100, 40), 100, 40, (DriverBox(10, 10, 20, 20),))

        zoomed = scale_view(view, max_edge=1280, max_zoom=4.0)
        wide = scale_view(
            DriverView(blank_png(640, 40), 640, 40, ()), max_edge=1280, max_zoom=4.0
        )
        unzoomed = scale_view(view, max_edge=1280)
        capped = scale_view(view, max_edge=1280, max_zoom=4.0, zoom_edge=640)
        kept = scale_view(
            DriverView(blank_png(800, 300), 800, 300, ()),
            max_edge=1280,
            max_zoom=4.0,
            zoom_edge=640,
        )

        self.assertEqual((400, 160), (zoomed.width, zoomed.height))
        self.assertEqual(0.25, zoomed.page_pixels_per_pixel)
        self.assertEqual((DriverBox(40, 40, 80, 80),), zoomed.boxes)
        self.assertEqual((1280, 80), (wide.width, wide.height))
        self.assertEqual((100, 40), (unzoomed.width, unzoomed.height))
        self.assertEqual((400, 160), (capped.width, capped.height))
        self.assertEqual((800, 300), (kept.width, kept.height))

    def test_a_denser_capture_of_the_same_page_gives_the_same_image(self) -> None:
        boxes = (DriverBox(10, 10, 20, 20),)
        sparse = DriverView(blank_png(100, 40), 100, 40, boxes)
        dense = DriverView(blank_png(200, 80), 100, 40, boxes)
        page = DriverView(blank_png(2880, 1478), 1440, 739, boxes)

        for options in ({}, {"max_zoom": 4.0, "zoom_edge": 640}):
            with self.subTest(**options):
                expected = scale_view(sparse, max_edge=1280, **options)
                image = scale_view(dense, max_edge=1280, **options)
                self.assertEqual(
                    (expected.width, expected.height, expected.boxes),
                    (image.width, image.height, image.boxes),
                )
                self.assertEqual(
                    expected.page_pixels_per_pixel, image.page_pixels_per_pixel
                )
        shrunk = scale_view(page, max_edge=1280)
        self.assertEqual((1280, 657), (shrunk.width, shrunk.height))


class LookContractTests(unittest.TestCase):
    def scripted_driver(self) -> tuple[FakeDriver, object, object]:
        link, hidden = object(), object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            URL,
            DriverSnapshotDocument(
                (control("link", "Next page", link), control("button", "Menu", hidden))
            ),
        )
        driver.rendered_text = DriverRenderedText(
            (
                DriverTextChunk("Next page"),
                DriverControlMark(link),
                DriverTextChunk("\nMenu"),
                DriverControlMark(hidden),
            )
        )
        driver.view_png = blank_png(320, 200)
        driver.view_size = (320, 200)
        driver.mark_boxes = {link: DriverBox(40, 60, 80, 20)}
        return driver, link, hidden

    def test_look_saves_a_private_clean_image_and_lists_refs_that_act(
        self,
    ) -> None:
        driver, link, hidden = self.scripted_driver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                result = cli_json(root, "look")["result"]
                assert isinstance(result, dict)
                image = Path(str(result["path"]))
                self.assertEqual(root / "looks", image.parent)
                self.assertEqual(".png", image.suffix)
                self.assertEqual(0o600, stat.S_IMODE(image.stat().st_mode))
                pixels = opened(image.read_bytes())
                clicked = run_cli(root, ("click", "@e1", "--json"))
                beyond = cli_json(root, "click", "@e2")

        self.assertEqual({"path", "width", "height", "zoom", "refs"}, set(result))
        self.assertEqual(
            [
                {
                    "ref": "@e1",
                    "role": "link",
                    "name": "Next page",
                    "box": [40, 60, 80, 20],
                }
            ],
            result["refs"],
        )
        self.assertEqual(1, result["zoom"])
        self.assertEqual((320, 200), (result["width"], result["height"]))
        self.assertEqual(
            {(255, 255, 255)},
            set(cast("Iterable[tuple[int, int, int]]", pixels.getdata())),
        )
        self.assertEqual([("tab-1", None, (link, hidden))], driver.view_calls)
        self.assertEqual(0, clicked.returncode, clicked.stdout)
        self.assertEqual([("click", link)], [(c[0], c[2]) for c in driver.action_calls])
        self.assertEqual("not_found", error_of(beyond)["code"])

    def test_clickables_without_refs_get_listed_refs_that_act_on_them(
        self,
    ) -> None:
        driver, _link, _hidden = self.scripted_driver()
        swatch = object()
        driver.view_clickables = (
            DriverClickable(swatch, DriverBox(200, 120, 40, 40), None),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                result = cli_json(root, "look")["result"]
                assert isinstance(result, dict)
                clicked = run_cli(root, ("click", "@e2", "--json"))

        self.assertEqual(
            {
                "ref": "@e2",
                "role": "clickable",
                "name": None,
                "box": [200, 120, 40, 40],
            },
            result["refs"][-1],
        )
        self.assertEqual(0, clicked.returncode, clicked.stdout)
        self.assertEqual(
            [("click", swatch)], [(c[0], c[2]) for c in driver.action_calls]
        )

    def test_look_lists_named_media_with_their_boxes_after_the_controls(
        self,
    ) -> None:
        driver, link, hidden = self.scripted_driver()
        photo, swatch, unnamed = object(), object(), object()
        driver.page_snapshot = DriverPageSnapshot(
            URL,
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode("img", "Harbor at dawn", target=photo),
                    DriverAccessibilityNode("img", None, target=unnamed),
                    control("link", "Next page", link),
                    DriverAccessibilityNode("figure", "Harbor green", target=swatch),
                    control("button", "Menu", hidden),
                )
            ),
        )
        driver.mark_boxes = {
            link: DriverBox(40, 60, 80, 20),
            photo: DriverBox(0, 100, 160, 100),
        }
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                result = cli_json(root, "look")["result"]
                assert isinstance(result, dict)

        self.assertEqual(
            [
                {
                    "ref": "@e1",
                    "role": "link",
                    "name": "Next page",
                    "box": [40, 60, 80, 20],
                },
                {
                    "ref": "@e2",
                    "role": "img",
                    "name": "Harbor at dawn",
                    "box": [0, 100, 160, 100],
                },
            ],
            result["refs"],
        )
        self.assertEqual([("tab-1", None, (link, hidden))], driver.view_calls)
        self.assertEqual([(photo, swatch)], driver.view_media)

    def test_points_are_read_in_the_pixels_of_the_refs_latest_look(self) -> None:
        driver, link, _hidden = self.scripted_driver()
        driver.view_png = blank_png(2560, 400)
        driver.view_size = (2560, 400)
        driver.view_origin = DriverPoint(0, 300)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                self.assertIn("result", cli_json(root, "read"))
                before = run_cli(root, ("click", "@e1", "--at", "10,20", "--json"))
                looked = cli_json(root, "look", "@e1")["result"]
                after = run_cli(
                    root, ("drag", "@e1", "--from", "10,20", "--by", "-5,0")
                )

        assert isinstance(looked, dict)
        self.assertEqual((1280, 200), (looked["width"], looked["height"]))
        self.assertEqual(1, before.returncode, before.stdout)
        self.assertIn("run look @e1 first", before.stdout)
        self.assertEqual(0, after.returncode, after.stdout)
        self.assertEqual(
            [
                (
                    "drag",
                    "tab-1",
                    link,
                    DriverPoint(20, 340),
                    None,
                    None,
                    DriverPoint(-10, 0),
                ),
            ],
            driver.action_calls,
        )

    def test_an_offset_for_a_ref_is_read_in_the_pixels_of_the_latest_look(
        self,
    ) -> None:
        driver, link, _hidden = self.scripted_driver()
        driver.view_png = blank_png(2560, 400)
        driver.view_size = (2560, 400)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                self.assertIn("result", cli_json(root, "read"))
                unseen = cli_json(root, "drag", "@e1", "--by", "-5,0")
                self.assertIn("result", cli_json(root, "look"))
                after_page = run_cli(root, ("drag", "@e1", "--by", "-5,0"))
                driver.view_png = blank_png(160, 40)
                driver.view_size = (160, 40)
                self.assertIn("result", cli_json(root, "look", "@e1"))
                after_ref = run_cli(root, ("drag", "@e1", "--by", "-5,0"))

        self.assertEqual("invalid_target", error_of(unseen)["code"])
        self.assertIn("run look first", cast("str", error_of(unseen)["detail"]))
        self.assertEqual(0, after_page.returncode, after_page.stdout)
        self.assertEqual(0, after_ref.returncode, after_ref.stdout)
        self.assertEqual(
            [DriverPoint(-10, 0), DriverPoint(-1, 0)],
            [call[6] for call in driver.action_calls],
        )
        self.assertEqual([link, link], [call[2] for call in driver.action_calls])

    def test_points_without_a_ref_are_read_in_the_pixels_of_the_pages_look(
        self,
    ) -> None:
        driver, _link, _hidden = self.scripted_driver()
        driver.view_png = blank_png(2560, 400)
        driver.view_size = (2560, 400)
        driver.view_scroll = DriverPoint(0, 900)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                unseen = cli_json(root, "click", "--at", "10,20")
                self.assertIn("result", cli_json(root, "look"))
                clicked = run_cli(root, ("click", "--at", "10,20", "--json"))
                self.assertIn("result", cli_json(root, "look", "@e1"))
                again = run_cli(root, ("click", "--at", "30,40", "--json"))
                dragged = run_cli(
                    root, ("drag", "--from", "10,20", "--to", "30,40", "--json")
                )
                nudged = run_cli(
                    root, ("drag", "--from", "10,20", "--by", "-5,0", "--json")
                )

        self.assertEqual("invalid_target", error_of(unseen)["code"])
        self.assertIn("run look first", cast("str", error_of(unseen)["detail"]))
        self.assertEqual(0, clicked.returncode, clicked.stdout)
        self.assertEqual(0, again.returncode, again.stdout)
        self.assertEqual(0, dragged.returncode, dragged.stdout)
        self.assertEqual(0, nudged.returncode, nudged.stdout)
        self.assertEqual(
            [
                ("click_at", "tab-1", DriverPoint(20, 40), DriverPoint(0, 900)),
                ("click_at", "tab-1", DriverPoint(60, 80), DriverPoint(0, 900)),
                (
                    "drag_at",
                    "tab-1",
                    DriverPoint(20, 40),
                    DriverPoint(60, 80),
                    DriverPoint(0, 900),
                ),
                (
                    "drag_at",
                    "tab-1",
                    DriverPoint(20, 40),
                    DriverPoint(10, 40),
                    DriverPoint(0, 900),
                ),
            ],
            driver.action_calls,
        )

    def test_regions_are_parts_of_the_plain_look_and_points_use_the_enlargement(
        self,
    ) -> None:
        driver, _link, _hidden = self.scripted_driver()
        driver.view_png = blank_png(2560, 400)
        driver.view_size = (2560, 400)
        driver.view_scroll = DriverPoint(0, 900)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                unseen = cli_json(root, "look", "--region", "0,0,10,10")
                self.assertIn("result", cli_json(root, "look"))
                driver.view_png = blank_png(40, 20)
                driver.view_size = (40, 20)
                zoomed = run_cli(root, ("look", "--region", "100,50,20,10"))
                clicked = run_cli(root, ("click", "--at", "8,4", "--json"))
                outside = cli_json(root, "look", "--region", "1200,50,81,10")
                driver.view_png = blank_png(160, 80)
                driver.view_size = (160, 80)
                again = cli_json(root, "look", "--region", "40,20,80,40")

        self.assertEqual("invalid_target", error_of(unseen)["code"])
        self.assertEqual(0, zoomed.returncode, zoomed.stderr)
        self.assertEqual(
            "image 160x80: region 100,50,20,10 of the page's plain look, "
            "enlarged 8x; points without a ref use this image's pixels; "
            "--region still uses the plain look's pixels",
            zoomed.stdout.splitlines()[1],
        )
        self.assertEqual(0, clicked.returncode, clicked.stdout)
        self.assertEqual("invalid_target", error_of(outside)["code"])
        self.assertIn("1280x200", cast("str", error_of(outside)["detail"]))
        self.assertEqual([40, 20, 80, 40], result_of(again)["region"])
        self.assertEqual(8, result_of(again)["enlarged"])
        self.assertEqual(
            [None, DriverBox(200, 100, 40, 20), DriverBox(80, 40, 160, 80)],
            driver.view_regions,
        )
        self.assertEqual(
            [("click_at", "tab-1", DriverPoint(202, 101), DriverPoint(0, 900))],
            driver.action_calls,
        )

    def test_points_and_boxes_outside_a_region_image_name_that_image(
        self,
    ) -> None:
        driver, _link, _hidden = self.scripted_driver()
        driver.view_png = blank_png(2560, 400)
        driver.view_size = (2560, 400)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                self.assertIn("result", cli_json(root, "look"))
                plain = cli_json(root, "click", "--at", "1280,20")
                driver.view_png = blank_png(40, 20)
                driver.view_size = (40, 20)
                self.assertIn(
                    "result", cli_json(root, "look", "--region", "100,50,20,10")
                )
                refusals = [
                    cli_json(root, "click", "--at", "900,150"),
                    cli_json(root, "drag", "--from", "10,10", "--to", "300,10"),
                    cli_json(root, "orient", "600,100,50,50"),
                    cli_json(root, "match", "10,10,20,20", "--in", "0,0,400,80"),
                ]

        self.assertIn(
            "the latest look image, 1280x200", cast("str", error_of(plain)["detail"])
        )
        for refused in refusals:
            detail = cast("str", error_of(refused)["detail"])
            self.assertEqual("invalid_target", error_of(refused)["code"])
            self.assertIn("the latest look image, 160x80", detail)
            self.assertIn("region 100,50,20,10 of the plain look", detail)
            self.assertIn("look without --region", detail)
        self.assertEqual([], driver.action_calls)

    def test_a_region_is_refused_once_the_page_scrolled_since_its_look(
        self,
    ) -> None:
        driver, _link, _hidden = self.scripted_driver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                self.assertIn("result", cli_json(root, "look"))
                driver.view_scroll = DriverPoint(0, 300)
                moved = cli_json(root, "look", "--region", "10,10,40,40")
                points = run_cli(root, ("click", "--at", "10,10", "--json"))

        self.assertEqual("invalid_target", error_of(moved)["code"])
        self.assertIn("scrolled", cast("str", error_of(moved)["detail"]))
        self.assertEqual(0, points.returncode, points.stdout)
        self.assertEqual(
            [("click_at", "tab-1", DriverPoint(10, 10), DriverPoint(0, 0))],
            driver.action_calls,
        )

    def test_a_held_drag_moves_on_and_lets_go_only_when_asked(self) -> None:
        driver, _link, _hidden = self.scripted_driver()
        driver.view_png = blank_png(2560, 400)
        driver.view_size = (2560, 400)
        driver.view_scroll = DriverPoint(0, 900)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                idle = cli_json(root, "drag", "--release")
                self.assertIn("result", cli_json(root, "look"))
                pressed = run_cli(
                    root, ("drag", "--from", "10,20", "--to", "30,40", "--hold")
                )
                clicked = cli_json(root, "click", "--at", "10,20")
                restarted = cli_json(root, "drag", "--from", "1,1", "--to", "2,2")
                nudged = cli_json(root, "drag", "--by", "5,0", "--hold")
                dropped = cli_json(root, "drag", "--to", "40,40")
                late = cli_json(root, "drag", "--by", "5,0")
                cli_json(root, "drag", "--from", "1,1", "--to", "2,2", "--hold")
                released = cli_json(root, "drag", "--release")

        self.assertEqual("invalid_target", error_of(idle)["code"])
        self.assertEqual(0, pressed.returncode, pressed.stdout)
        self.assertIn("the button is still down", pressed.stdout)
        for refused in (clicked, restarted):
            self.assertEqual("invalid_target", error_of(refused)["code"])
            self.assertIn("drag --release", cast("str", error_of(refused)["detail"]))
        self.assertIs(True, result_of(nudged)["holding"])
        self.assertNotIn("holding", result_of(dropped))
        self.assertEqual("invalid_target", error_of(late)["code"])
        self.assertNotIn("holding", result_of(released))
        self.assertEqual(
            [
                (
                    "drag_at",
                    "tab-1",
                    DriverPoint(20, 40),
                    DriverPoint(60, 80),
                    DriverPoint(0, 900),
                ),
                ("drag_held", "tab-1", DriverPoint(70, 80), None, True),
                ("drag_held", "tab-1", DriverPoint(80, 80), DriverPoint(0, 900), False),
                (
                    "drag_at",
                    "tab-1",
                    DriverPoint(2, 2),
                    DriverPoint(4, 4),
                    DriverPoint(0, 900),
                ),
                ("release_drag", "tab-1"),
            ],
            driver.action_calls,
        )

    def test_letting_go_right_after_a_part_moved_out_of_step_says_so(self) -> None:
        driver = GearedDriver()
        scripted, handle, tile = self.scripted_driver()
        driver.page_snapshot = scripted.page_snapshot
        driver.rendered_text = scripted.rendered_text
        driver.view_png, driver.view_size = scripted.view_png, scripted.view_size
        driver.mark_boxes = {**scripted.mark_boxes, tile: DriverBox(40, 100, 80, 20)}
        driver.parts = {handle: 1.0, tile: 1.06}
        press = ("drag", "--from", "10,20", "--by", "100,0", "--hold")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                self.assertIn("result", cli_json(root, "look"))
                held = cli_json(root, *press)
                unchecked = cli_json(root, "drag", "--release")
                self.assertIn("result", cli_json(root, *press))
                self.assertIn("result", cli_json(root, "look"))
                looked = cli_json(root, "drag", "--release")
                self.assertIn("result", cli_json(root, *press))
                corrected = cli_json(root, "drag", "--by", "-6,0", "--hold")
                after_correction = cli_json(root, "drag", "--release")

        self.assertEqual(
            [
                {
                    "ref": "@e2",
                    "by": [106, 0],
                    "pointer": [100, 0],
                    "times": 1.06,
                    "correct_by": [-6, 0],
                }
            ],
            result_of(held)["out_of_step"],
        )
        self.assertEqual(["@e2"], result_of(unchecked)["released_out_of_step"])
        self.assertNotIn("out_of_step", result_of(corrected))
        for released in (looked, after_correction):
            self.assertNotIn("released_out_of_step", result_of(released))

    def test_letting_go_says_whether_the_pages_pixels_changed(self) -> None:
        driver, _link, _hidden = self.scripted_driver()
        driver.pixels_before = b"before"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                self.assertIn("result", cli_json(root, "look"))
                drag = ("drag", "--from", "10,20", "--to", "30,40", "--hold")
                self.assertIn("result", cli_json(root, *drag))
                self.assertIn("result", cli_json(root, "look", "--region", "0,0,8,8"))
                driver.pixels_after = b"after"
                changed = run_cli(root, ("drag", "--release"))
                self.assertIn("result", cli_json(root, *drag))
                driver.pixels_after = b"before"
                unchanged = run_cli(root, ("drag", "--release"))

        self.assertEqual(0, changed.returncode, changed.stderr)
        self.assertIn("let go; the page's pixels changed", changed.stdout)
        self.assertIn("let go; the page's pixels did not change", unchanged.stdout)
        self.assertNotIn("pixels around the point", changed.stdout)

    def test_letting_go_watches_the_pixels_while_the_page_settles(self) -> None:
        driver, _link, _hidden = self.scripted_driver()
        driver.pixels_before = b"before"
        driver.pixels_after = b"before"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                self.assertIn("result", cli_json(root, "look"))
                drag = ("drag", "--from", "10,20", "--to", "30,40", "--hold")
                self.assertIn("result", cli_json(root, *drag))
                driver.pixel_captures = [b"before", b"before", b"after"]
                late = cli_json(root, "drag", "--release")

        self.assertIs(True, result_of(late)["redrawn_on_release"])
        self.assertEqual([], driver.pixel_captures)

    def test_a_sub_pixel_nudge_moves_one_page_pixel(self) -> None:
        driver, _link, _hidden = self.scripted_driver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                self.assertIn("result", cli_json(root, "look"))
                drag = ("drag", "--from", "10,20", "--to", "30,40", "--hold")
                self.assertIn("result", cli_json(root, *drag))
                self.assertIn("result", cli_json(root, "look", "--region", "0,0,8,8"))
                held = driver.held_pointers["tab-1"]
                down = run_cli(root, ("drag", "--by", "0,1", "--hold"))
                moved = driver.held_pointers["tab-1"]
                left = cli_json(root, "drag", "--by", "-1,0", "--hold")
                shifted = driver.held_pointers["tab-1"]
                coarse = cli_json(root, "drag", "--by", "0,40", "--hold")

        self.assertEqual(0, down.returncode, down.stderr)
        self.assertIn("under one page pixel", down.stdout)
        self.assertEqual(DriverPoint(held.x, held.y + 1), moved)
        self.assertIs(True, result_of(left)["nudged"])
        self.assertEqual(DriverPoint(moved.x - 1, moved.y), shifted)
        self.assertNotIn("nudged", result_of(coarse))

    def test_held_steps_land_on_whole_page_pixels_that_read_back_as_asked(
        self,
    ) -> None:
        driver, _link, _hidden = self.scripted_driver()
        driver.view_png = blank_png(1440, 900)
        driver.view_size = (1440, 900)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                self.assertIn("result", cli_json(root, "look"))
                drag = ("drag", "--from", "101,51", "--by", "40,0", "--hold")
                self.assertIn("result", cli_json(root, *drag))
                for step in ("1,0", "3,0", "-2,1"):
                    self.assertIn(
                        "result", cli_json(root, "drag", "--by", step, "--hold")
                    )
                self.assertIn("result", cli_json(root, "drag", "--release"))

        self.assertEqual(
            [
                (
                    "drag_at",
                    "tab-1",
                    DriverPoint(114, 57),
                    DriverPoint(159, 57),
                    DriverPoint(0, 0),
                ),
                ("drag_held", "tab-1", DriverPoint(160, 57), None, True),
                ("drag_held", "tab-1", DriverPoint(163, 57), None, True),
                ("drag_held", "tab-1", DriverPoint(161, 58), None, True),
                ("release_drag", "tab-1"),
            ],
            driver.action_calls,
        )

    def test_a_point_click_says_whether_the_pixels_around_it_changed(self) -> None:
        driver, _link, _hidden = self.scripted_driver()
        driver.pixels_before = b"before"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                self.assertIn("result", cli_json(root, "look"))
                driver.pixels_after = b"after"
                changed = run_cli(root, ("click", "--at", "100,50"))
                driver.pixels_after = b"before"
                unchanged = run_cli(root, ("click", "--at", "100,50"))
                driver.pixels_after = None
                unseen = cli_json(root, "click", "--at", "100,50")

        self.assertEqual(0, changed.returncode, changed.stderr)
        self.assertIn("the page's pixels around the point changed", changed.stdout)
        self.assertIn("pixels around the point did not change", unchanged.stdout)
        self.assertNotIn("drawn_at_point", result_of(unseen))
        self.assertEqual(DriverBox(76, 26, 48, 48), driver.watched[0])

    def test_look_at_a_ref_captures_that_element(self) -> None:
        driver, link, _hidden = self.scripted_driver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                self.assertIn("result", cli_json(root, "read"))
                self.assertIn("result", cli_json(root, "look", "@e1"))

        self.assertIs(link, driver.view_calls[-1][1])

    def test_plain_output_is_the_image_path(self) -> None:
        driver, _link, _hidden = self.scripted_driver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                completed = run_cli(root, ("look",))
                lines = completed.stdout.splitlines()
                printed = Path(lines[0])
                exists = printed.is_file()

        self.assertEqual(0, completed.returncode, completed.stderr)
        self.assertEqual(root / "looks", printed.parent)
        self.assertTrue(exists)
        self.assertEqual(
            [
                (
                    "image 320x200: plain look of the page; points without a ref "
                    "and look --region use this image's pixels"
                ),
                '@e1 link "Next page" at 40,60 size 80x20',
            ],
            lines[1:],
        )

    def test_elements_keep_their_refs_across_looks(self) -> None:
        driver, _link, _hidden = self.scripted_driver()
        swatch, added = object(), object()
        driver.view_clickables = (
            DriverClickable(swatch, DriverBox(200, 120, 40, 40), None),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                first = cli_json(root, "look")["result"]
                second = cli_json(root, "look")["result"]
                driver.view_clickables = (
                    *driver.view_clickables,
                    DriverClickable(added, DriverBox(250, 120, 40, 40), None),
                )
                third = cli_json(root, "look")["result"]

        assert isinstance(first, dict)
        assert isinstance(second, dict)
        assert isinstance(third, dict)
        self.assertEqual(["@e1", "@e2"], [entry["ref"] for entry in first["refs"]])
        self.assertEqual(first["refs"], second["refs"])
        self.assertEqual(
            ["@e1", "@e2", "@e3"], [entry["ref"] for entry in third["refs"]]
        )

    def test_a_refs_look_lists_it_once_under_its_own_ref(self) -> None:
        driver, link, _hidden = self.scripted_driver()
        driver.view_png = blank_png(160, 100)
        driver.view_size = (160, 100)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                self.assertIn("result", cli_json(root, "read"))
                completed = run_cli(root, ("look", "@e1"))
                pixels = opened(Path(completed.stdout.splitlines()[0]).read_bytes())
                clicked = run_cli(root, ("click", "@e1", "--json"))

        self.assertEqual(0, completed.returncode, completed.stderr)
        self.assertEqual(
            [
                (
                    "image 640x400: plain look of @e1 at 4x the page's size; "
                    "points and offsets for @e1 and look @e1 --region "
                    "use this image's pixels"
                ),
                '@e1 link "Next page" at 0,0 size 640x400',
            ],
            completed.stdout.splitlines()[1:],
        )
        self.assertEqual((255, 255, 255), pixels.getpixel((162, 242)))
        self.assertEqual(0, clicked.returncode, clicked.stdout)
        self.assertEqual([("click", link)], [(c[0], c[2]) for c in driver.action_calls])


if __name__ == "__main__":
    unittest.main()
