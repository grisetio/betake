from __future__ import annotations

import importlib.util
import io
import unittest
from typing import TYPE_CHECKING

from live_web.look_image import PixelBox

HAS_NUMPY = importlib.util.find_spec("numpy") is not None
if TYPE_CHECKING or HAS_NUMPY:
    import numpy as np
    from PIL import Image, ImageDraw, ImageFilter

    from live_web.image_measure import (
        change_across,
        change_between,
        change_of_pixels,
        matches_in,
    )


def scene() -> Image.Image:
    noise = np.random.default_rng(1).random((200, 320, 3)) * 255
    return (
        Image.fromarray(noise.astype("uint8"))
        .resize((640, 400), Image.Resampling.BICUBIC)
        .filter(ImageFilter.GaussianBlur(3))
    )


def png_of(image: Image.Image) -> bytes:
    output = io.BytesIO()
    image.save(output, format="PNG")
    return output.getvalue()


def plane(image: Image.Image) -> np.ndarray:
    return np.asarray(image.convert("L"), dtype=np.float64)


def tab_shape(
    draw: ImageDraw.ImageDraw,
    corner: tuple[int, int],
    fill: tuple[int, int, int, int],
    *,
    tab_on_top: bool = False,
) -> None:
    x, y = corner
    outline = (255, 255, 255, 220)
    draw.rectangle((x, y, x + 50, y + 50), fill=fill, outline=outline, width=2)
    if tab_on_top:
        tab = (x + 13, y - 12, x + 37, y + 12)
    else:
        tab = (x + 38, y + 13, x + 62, y + 37)
    draw.ellipse(tab, fill=fill, outline=outline, width=2)


@unittest.skipUnless(HAS_NUMPY, "the camoufox extra provides NumPy")
class MatchTests(unittest.TestCase):
    def test_a_light_shape_ranks_its_dark_twin_above_a_differently_shaped_one(
        self,
    ) -> None:
        image = scene()
        draw = ImageDraw.Draw(image, "RGBA")
        tab_shape(draw, (30, 150), (255, 255, 255, 120))
        tab_shape(draw, (400, 152), (0, 0, 0, 110))
        tab_shape(draw, (250, 150), (0, 0, 0, 110), tab_on_top=True)

        found = matches_in(
            png_of(image), PixelBox(26, 146, 80, 60), PixelBox(0, 0, 640, 400), 3
        )

        self.assertEqual(3, len(found))
        self.assertEqual(PixelBox(396, 148, 80, 60), found[0].box)
        self.assertGreater(found[0].score - found[1].score, 0.1)
        self.assertTrue(all(match.box.x > 100 for match in found))

    def test_search_stays_inside_the_given_area(self) -> None:
        image = scene()
        draw = ImageDraw.Draw(image, "RGBA")
        tab_shape(draw, (30, 150), (255, 255, 255, 120))
        tab_shape(draw, (400, 152), (0, 0, 0, 110))

        found = matches_in(
            png_of(image), PixelBox(26, 146, 80, 60), PixelBox(150, 100, 200, 150), 2
        )

        for match in found:
            self.assertGreaterEqual(match.box.x, 150)
            self.assertLessEqual(match.box.x + match.box.width, 350)

    def test_a_flat_template_has_no_matches(self) -> None:
        blank = Image.new("RGB", (100, 100), (200, 200, 200))

        self.assertEqual(
            (),
            matches_in(
                png_of(blank), PixelBox(0, 0, 20, 20), PixelBox(0, 0, 100, 100), 3
            ),
        )


@unittest.skipUnless(HAS_NUMPY, "the camoufox extra provides NumPy")
class ChangeTests(unittest.TestCase):
    def test_sliding_content_reports_its_shift(self) -> None:
        image = scene()
        before = plane(image.crop((200, 100, 360, 260)))
        after = plane(image.crop((188, 103, 348, 263)))

        change = change_between(before, after)

        self.assertAlmostEqual(12, change.dx, delta=0.2)
        self.assertAlmostEqual(-3, change.dy, delta=0.2)
        self.assertGreater(change.shift_score, 0.5)

    def test_turning_content_reports_degrees_clockwise(self) -> None:
        disc = scene().crop((200, 100, 400, 300))
        for clockwise in (30.0, -75.0, 7.5):
            with self.subTest(clockwise=clockwise):
                turned = disc.rotate(-clockwise, resample=Image.Resampling.BICUBIC)

                change = change_between(plane(disc), plane(turned))

                self.assertAlmostEqual(clockwise, change.degrees, delta=0.5)
                self.assertGreater(change.turn_score, 0.9)
                self.assertLess(change.shift_score, 0.3)

    def test_unchanged_content_neither_moves_nor_turns(self) -> None:
        disc = plane(scene().crop((200, 100, 300, 200)))

        change = change_between(disc, disc)

        self.assertEqual((0.0, 0.0), (round(change.dx, 3), round(change.dy, 3)))
        self.assertAlmostEqual(0.0, change.degrees, places=3)

    def test_crops_of_two_differently_scaled_images_compare_in_one_size(
        self,
    ) -> None:
        image = scene()
        half = image.resize((320, 200), Image.Resampling.LANCZOS)
        moved = Image.new("RGB", image.size)
        moved.paste(image, (10, 0))

        change = change_across(
            (png_of(half), (100.0, 50.0, 80.0, 80.0)),
            (png_of(moved), (200.0, 100.0, 160.0, 160.0)),
            (160, 160),
        )

        self.assertAlmostEqual(10, change.dx, delta=0.5)
        self.assertAlmostEqual(0, change.dy, delta=0.5)

    def test_pixels_of_different_sizes_are_not_compared(self) -> None:
        self.assertIsNone(
            change_of_pixels(
                png_of(Image.new("RGB", (20, 20))), png_of(Image.new("RGB", (21, 20)))
            )
        )
