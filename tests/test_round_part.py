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

    from live_web.image_measure import ROUND_CLEAR_LEAD, round_part
    from tests.test_loose_match import photo

SIDE = 300


def png_of(image: Image.Image) -> bytes:
    output = io.BytesIO()
    image.save(output, format="PNG")
    return output.getvalue()


def shapes(rng: np.random.Generator) -> Image.Image:
    image = Image.new(
        "RGB", (SIDE, SIDE), tuple(int(v) for v in rng.integers(0, 256, 3))
    )
    draw = ImageDraw.Draw(image)
    for _shape in range(40):
        x, y = (float(value) for value in rng.uniform(0, SIDE, 2))
        reach = float(rng.uniform(10, 70))
        fill = tuple(int(value) for value in rng.integers(0, 256, 3))
        if rng.random() < 0.5:
            draw.ellipse((x - reach, y - reach, x + reach, y + reach), fill=fill)
        else:
            draw.polygon(
                [
                    (x + float(dx), y + float(dy))
                    for dx, dy in rng.uniform(-reach, reach, (3, 2))
                ],
                fill=fill,
            )
    return image.filter(ImageFilter.GaussianBlur(1))


def turned_part(
    seed: int,
    *,
    ring: int,
    ring_colour: tuple[int, int, int] = (255, 255, 255),
    source: str = "photo",
) -> tuple[bytes, PixelBox, float]:
    rng = np.random.default_rng(seed)
    picture = photo(rng, SIDE, SIDE) if source == "photo" else shapes(rng)
    radius = int(rng.integers(50, 95))
    clockwise = float(rng.uniform(-180, 180))
    centre = SIDE // 2
    corner = centre - radius
    disc = picture.crop((corner, corner, corner + 2 * radius, corner + 2 * radius))
    disc = disc.rotate(-clockwise, Image.Resampling.BICUBIC)
    mask = Image.new("L", disc.size)
    ImageDraw.Draw(mask).ellipse((0, 0, 2 * radius - 1, 2 * radius - 1), fill=255)
    picture.paste(disc, (corner, corner), mask)
    if ring:
        ImageDraw.Draw(picture).ellipse(
            (
                corner - ring // 2,
                corner - ring // 2,
                corner + 2 * radius + ring // 2,
                corner + 2 * radius + ring // 2,
            ),
            outline=ring_colour,
            width=ring,
        )
    noisy = np.asarray(picture, dtype=np.float64) + rng.normal(0, 3, (SIDE, SIDE, 3))
    nudge = rng.integers(-2, 3, 3)
    box = PixelBox(
        corner + int(nudge[0]) - int(nudge[2]),
        corner + int(nudge[1]) - int(nudge[2]),
        2 * radius + 2 * int(nudge[2]),
        2 * radius + 2 * int(nudge[2]),
    )
    return (
        png_of(Image.fromarray(np.clip(noisy, 0, 255).astype("uint8"))),
        box,
        -clockwise,
    )


def miss(found: float, wanted: float) -> float:
    return abs((found - wanted + 180) % 360 - 180)


@unittest.skipUnless(HAS_NUMPY, "the camoufox extra provides NumPy")
class RoundPartTests(unittest.TestCase):
    @staticmethod
    def tally(
        seeds: range,
        *,
        ring: int,
        ring_colour: tuple[int, int, int] = (255, 255, 255),
        source: str = "photo",
    ) -> tuple[int, int]:
        first = listed = 0
        for seed in seeds:
            png, box, wanted = turned_part(
                seed, ring=ring, ring_colour=ring_colour, source=source
            )
            turns = round_part(png, box, 3).turns
            misses = [miss(turn.degrees, wanted) for turn in turns] or [180.0]
            first += misses[0] <= 5
            listed += min(misses) <= 5
        return first, listed

    def test_a_part_without_a_ring_turns_back_into_its_picture(self) -> None:
        first, _listed = self.tally(range(8), ring=0)

        self.assertGreaterEqual(first, 7)

    def test_a_thin_light_ring_still_lets_the_picture_continue(self) -> None:
        first, listed = self.tally(range(8), ring=4)

        self.assertGreaterEqual(first, 5)
        self.assertGreaterEqual(listed, 6)

    def test_a_wide_dark_ring_over_drawn_shapes_still_ranks_the_answer(self) -> None:
        _first, listed = self.tally(
            range(8), ring=10, ring_colour=(20, 20, 20), source="shapes"
        )

        self.assertGreaterEqual(listed, 5)

    def test_a_leader_that_stands_out_is_the_answer(self) -> None:
        verdicts = []
        for ring in (0, 4):
            for seed in range(8):
                png, box, wanted = turned_part(seed, ring=ring)
                part = round_part(png, box, 3)
                verdicts.append(
                    (
                        part.lead >= ROUND_CLEAR_LEAD,
                        miss(part.turns[0].degrees, wanted) <= 5,
                    )
                )

        self.assertGreaterEqual(sum(clear for clear, _right in verdicts), 10)
        self.assertTrue(all(right for clear, right in verdicts if clear))

    def test_the_outline_is_found_from_a_rough_box(self) -> None:
        png, box, _wanted = turned_part(3, ring=4)
        rough = PixelBox(box.x + 3, box.y - 2, box.width + 4, box.height + 4)

        part = round_part(png, rough, 3)

        self.assertAlmostEqual(SIDE // 2 - 0.5, part.x, delta=1.5)
        self.assertAlmostEqual(SIDE // 2 - 0.5, part.y, delta=1.5)

    def test_a_part_with_nothing_around_it_has_no_turns(self) -> None:
        image = Image.new("RGB", (SIDE, SIDE), (255, 255, 255))
        disc = photo(np.random.default_rng(4), 160, 160)
        mask = Image.new("L", disc.size)
        ImageDraw.Draw(mask).ellipse((0, 0, 159, 159), fill=255)
        image.paste(disc, (70, 70), mask)

        part = round_part(png_of(image), PixelBox(70, 70, 160, 160), 3)

        self.assertEqual((), part.turns)


if __name__ == "__main__":
    unittest.main()
