from __future__ import annotations

import importlib.util
import json
import tempfile
import unittest
from io import BytesIO
from pathlib import Path
from typing import TYPE_CHECKING, cast

from live_web.broker import Broker
from live_web.driver import (
    DriverBox,
    DriverPageSnapshot,
    DriverPoint,
    DriverSnapshotDocument,
)
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    error_of,
    result_of,
    run_cli,
)

HAS_NUMPY = importlib.util.find_spec("numpy") is not None
if TYPE_CHECKING or HAS_NUMPY:
    import numpy as np
    from PIL import Image, ImageDraw, ImageFilter, ImageFont

URL = "https://example.test/"
LIGHT = (255, 255, 255, 120)
DARK = (0, 0, 0, 110)


def textured(width: int, height: int) -> Image.Image:
    noise = np.random.default_rng(2).random((height // 2, width // 2, 3)) * 255
    return (
        Image.fromarray(noise.astype("uint8"))
        .resize((width, height), Image.Resampling.BICUBIC)
        .filter(ImageFilter.GaussianBlur(2))
    )


def png_of(image: Image.Image) -> bytes:
    output = BytesIO()
    image.save(output, format="PNG")
    return output.getvalue()


def tabbed(
    draw: ImageDraw.ImageDraw,
    corner: tuple[int, int],
    fill: tuple[int, int, int, int],
    *,
    tab_on_top: bool = False,
) -> None:
    x, y = corner
    outline = (255, 255, 255, 220)
    draw.rectangle((x, y, x + 40, y + 40), fill=fill, outline=outline, width=2)
    tab = (
        (x + 10, y - 10, x + 30, y + 10)
        if tab_on_top
        else (x + 30, y + 10, x + 50, y + 30)
    )
    draw.ellipse(tab, fill=fill, outline=outline, width=2)


def shapes_png() -> bytes:
    image = textured(320, 200)
    draw = ImageDraw.Draw(image, "RGBA")
    tabbed(draw, (20, 80), LIGHT)
    tabbed(draw, (120, 80), DARK, tab_on_top=True)
    tabbed(draw, (230, 82), DARK)
    return png_of(image)


def cli_json(root: Path, *arguments: str) -> dict[str, object]:
    return json.loads(run_cli(root, (*arguments, "--json")).stdout)


def scripted_driver(png: bytes) -> FakeDriver:
    driver = FakeDriver()
    driver.page_snapshot = DriverPageSnapshot(URL, DriverSnapshotDocument(()))
    driver.view_png = png
    driver.view_size = (320, 200)
    return driver


@unittest.skipUnless(HAS_NUMPY, "the camoufox extra provides NumPy")
class MatchCommandTests(unittest.TestCase):
    def test_match_lists_the_places_like_the_box_in_the_looks_pixels(self) -> None:
        driver = scripted_driver(shapes_png())
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(Broker(root / "broker.sock", driver=driver)):
                unseen = cli_json(root, "match", "16,66,60,60")
                self.assertIn("result", cli_json(root, "look"))
                matched = cli_json(root, "match", "16,66,60,60")
                plain = run_cli(root, ("match", "16,66,60,60", "--in", "100,0,220,200"))
                outside = cli_json(root, "match", "300,180,30,30")
                tiny = cli_json(root, "match", "16,66,4,60")
                narrow = cli_json(root, "match", "16,66,60,60", "--in", "0,0,50,200")

        self.assertEqual("invalid_target", error_of(unseen)["code"])
        templates = result_of(matched)["templates"]
        assert isinstance(templates, list)
        result = templates[0]
        self.assertEqual([16, 66, 60, 60], result["box"])
        assert isinstance(result["matches"], list)
        best, runner_up = result["matches"][0], result["matches"][1]
        self.assertEqual([226, 68, 60, 60], best["box"])
        self.assertGreater(best["score"], runner_up["score"])
        self.assertEqual(0, plain.returncode, plain.stderr)
        self.assertEqual(
            "in pixels of the latest look: box at 16,66 size 60x60",
            plain.stdout.splitlines()[0],
        )
        self.assertTrue(
            plain.stdout.splitlines()[1].startswith(
                "1. at 226,68, centre 256,98, offset 210,2 from the box, score "
            ),
            plain.stdout,
        )
        for refused in (outside, tiny, narrow):
            self.assertEqual("invalid_target", error_of(refused)["code"])

    def test_loose_match_finds_turned_resized_recoloured_copies_in_order(
        self,
    ) -> None:
        png, places = samples_and_picture()
        driver = scripted_driver(png)
        boxes = ("10,155,36,36", "60,155,36,36")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(Broker(root / "broker.sock", driver=driver)):
                self.assertIn("result", cli_json(root, "look"))
                found = cli_json(
                    root, "match", *boxes, "--in", "130,0,190,150", "--loose"
                )
                plain = run_cli(
                    root, ("match", *boxes, "--in", "130,0,190,150", "--loose")
                )

        result = result_of(found)
        templates = result["templates"]
        assert isinstance(templates, list)
        self.assertEqual([0, 0], result["picks"])
        for template, place, clockwise in zip(
            templates, places, (30, -45), strict=True
        ):
            best = template["matches"][0]
            x, y, width, height = best["box"]
            self.assertAlmostEqual(place[0], x + width / 2, delta=4)
            self.assertAlmostEqual(place[1], y + height / 2, delta=4)
            self.assertAlmostEqual(clockwise, best["turned"], delta=10)
            self.assertGreater(best["scale"], 1.1)
        self.assertEqual(0, plain.returncode, plain.stderr)
        lines = plain.stdout.splitlines()
        self.assertEqual("in pixels of the latest look:", lines[0])
        self.assertEqual("box 1 at 10,155 size 36x36", lines[1])
        self.assertRegex(
            lines[2],
            r"^1\. centre \d+,\d+, turned \d+° clockwise, [\d.]+x the box's size, "
            r"score [\d.]+, stands out [\d.]+$",
        )
        self.assertTrue(lines[-1].startswith("best distinct places, in box order: "))


def samples_and_picture() -> tuple[bytes, list[tuple[float, float]]]:
    image = textured(320, 200)
    draw = ImageDraw.Draw(image)
    draw.rectangle((0, 150, 120, 199), fill=(250, 250, 250))
    font = ImageFont.load_default(24)
    places = []
    for index, (text, clockwise, place) in enumerate(
        (("F", 30, (170, 50)), ("4", -45, (270, 100)))
    ):
        draw.text(
            (28 + 50 * index, 173), text, font=font, fill=(30, 30, 160), anchor="mm"
        )
        copy = Image.new("RGBA", (80, 80))
        ImageDraw.Draw(copy).text(
            (40, 40),
            text,
            font=ImageFont.load_default(36),
            fill=(250, 220, 40),
            anchor="mm",
        )
        copy = copy.rotate(-clockwise, Image.Resampling.BICUBIC)
        image.paste(copy, (place[0] - 40, place[1] - 40), copy)
        places.append(place)
    return png_of(image), places


def turned_middle(image: Image.Image, clockwise: float) -> Image.Image:
    turned = image.copy()
    disc = image.crop((110, 50, 210, 150)).rotate(
        -clockwise, resample=Image.Resampling.BICUBIC
    )
    mask = Image.new("L", (100, 100))
    ImageDraw.Draw(mask).ellipse((0, 0, 99, 99), fill=255)
    turned.paste(disc, (110, 50), mask)
    return turned


@unittest.skipUnless(HAS_NUMPY, "the camoufox extra provides NumPy")
class OrientCommandTests(unittest.TestCase):
    def test_orient_ranks_the_turn_that_puts_a_round_part_back(self) -> None:
        driver = scripted_driver(png_of(turned_middle(textured(320, 200), 40)))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(Broker(root / "broker.sock", driver=driver)):
                unseen = cli_json(root, "orient", "110,50,100,100")
                self.assertIn("result", cli_json(root, "look"))
                found = cli_json(root, "orient", "112,49,100,100")
                plain = run_cli(root, ("orient", "110,50,100,100"))

        self.assertEqual("invalid_target", error_of(unseen)["code"])
        result = result_of(found)
        centre = result["centre"]
        assert isinstance(centre, list)
        self.assertAlmostEqual(159.5, centre[0], delta=1.5)
        self.assertAlmostEqual(99.5, centre[1], delta=1.5)
        turns = result["turns"]
        assert isinstance(turns, list)
        self.assertAlmostEqual(-40, turns[0]["turned"], delta=4)
        self.assertGreater(turns[0]["score"], turns[1]["score"])
        self.assertIs(True, result["stands_out"])
        self.assertGreaterEqual(cast("float", result["lead"]), 0.15)
        self.assertIs(int, type(result["radius"]))
        self.assertEqual(0, plain.returncode, plain.stderr)
        lines = plain.stdout.splitlines()
        self.assertRegex(
            lines[0],
            r"^in pixels of the latest look, round part centred \d+,\d+ radius \d+$",
        )
        self.assertRegex(
            lines[1], r"^1\. turn (3[6-9]|4[0-4])° anticlockwise, stands out$"
        )
        self.assertRegex(lines[2], r"^2\. turn \d+° (anti)?clockwise$")


@unittest.skipUnless(HAS_NUMPY, "the camoufox extra provides NumPy")
class MeasureCommandTests(unittest.TestCase):
    def test_measure_reports_shift_and_turn_since_the_previous_look(self) -> None:
        image = textured(320, 200)
        shifted = Image.new("RGB", image.size)
        shifted.paste(image, (6, 0))
        driver = scripted_driver(png_of(image))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(Broker(root / "broker.sock", driver=driver)):
                self.assertIn("result", cli_json(root, "look"))
                alone = cli_json(root, "measure", "110,50,100,100")
                driver.view_png = png_of(shifted)
                self.assertIn("result", cli_json(root, "look"))
                slid = cli_json(root, "measure", "110,50,100,100")
                driver.view_png = png_of(turned_middle(shifted, 20))
                self.assertIn("result", cli_json(root, "look"))
                spun = run_cli(root, ("measure", "110,50,100,100"))
                spun_result = cli_json(root, "measure", "110,50,100,100")

        self.assertEqual("invalid_target", error_of(alone)["code"])
        moved = result_of(slid)["moved"]
        assert isinstance(moved, list)
        self.assertAlmostEqual(6, moved[0], delta=0.3)
        self.assertAlmostEqual(0, moved[1], delta=0.3)
        turned = result_of(spun_result)["turned"]
        assert isinstance(turned, float)
        self.assertAlmostEqual(20, turned, delta=1)
        self.assertEqual(0, spun.returncode, spun.stderr)
        self.assertRegex(
            spun.stdout,
            r"^in pixels of the latest look, since the previous look showing it, "
            r"box at 110,50 size 100x100 shifted -?\d+(\.\d)?,-?\d+(\.\d)? "
            r"\(score [\d.]+\) and turned (19|20|21)(\.\d)?° clockwise "
            r"\(score [\d.]+\)\n$",
        )

    def test_measure_skips_looks_taken_at_another_scroll(self) -> None:
        driver = scripted_driver(png_of(textured(320, 200)))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(Broker(root / "broker.sock", driver=driver)):
                self.assertIn("result", cli_json(root, "look"))
                driver.view_scroll = DriverPoint(0, 300)
                self.assertIn("result", cli_json(root, "look"))
                refused = cli_json(root, "measure", "10,10,50,50")

        self.assertEqual("invalid_target", error_of(refused)["code"])
        self.assertIn("earlier look", str(error_of(refused)["detail"]))


@unittest.skipUnless(HAS_NUMPY, "the camoufox extra provides NumPy")
class DragMeasureTests(unittest.TestCase):
    def test_a_drag_reports_how_the_measured_box_changed(self) -> None:
        image = textured(320, 200)
        before = image.crop((110, 50, 210, 150))
        after = turned_middle(image, -15).crop((110, 50, 210, 150))
        driver = scripted_driver(png_of(image))
        driver.view_png = png_of(image.resize((2560, 1600)))
        driver.view_size = (2560, 1600)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(Broker(root / "broker.sock", driver=driver)):
                self.assertIn("result", cli_json(root, "look"))
                outside = cli_json(
                    root,
                    "drag",
                    "--from",
                    "1,1",
                    "--by",
                    "5,0",
                    "--measure",
                    "1200,0,100,100",
                )
                driver.pixel_captures = [png_of(before), png_of(after)]
                plain = run_cli(
                    root,
                    (
                        "drag",
                        "--from",
                        "10,10",
                        "--by",
                        "20,0",
                        "--hold",
                        "--measure",
                        "55,25,50,50",
                    ),
                )
                driver.pixel_captures = [png_of(before), png_of(before)]
                released = cli_json(
                    root, "drag", "--release", "--measure", "55,25,50,50"
                )

        self.assertEqual("invalid_target", error_of(outside)["code"])
        self.assertEqual(0, plain.returncode, plain.stderr)
        self.assertRegex(
            plain.stdout,
            r"in pixels of the latest look, box at 55,25 size 50x50 shifted "
            r"-?[\d.]+,-?[\d.]+ \(score [\d.]+\) and turned 1[456](\.\d)?° "
            r"anticlockwise \(score [\d.]+\)\n",
        )
        self.assertEqual([DriverBox(110, 50, 100, 100)] * 4, driver.captured_boxes)
        measured = result_of(released)["measured"]
        assert isinstance(measured, dict)
        self.assertEqual([0.0, 0.0], measured["moved"])
        self.assertEqual(
            ["drag_at", "release_drag"],
            [call[0] for call in driver.action_calls],
        )
