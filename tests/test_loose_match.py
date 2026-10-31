from __future__ import annotations

import importlib.util
import io
import math
import unittest
from dataclasses import dataclass
from typing import TYPE_CHECKING

from live_web.look_image import PixelBox

HAS_NUMPY = importlib.util.find_spec("numpy") is not None
if TYPE_CHECKING or HAS_NUMPY:
    import numpy as np
    from PIL import Image, ImageDraw, ImageFilter, ImageFont

    from live_web.image_measure import distinct_picks, ink_weight, loose_matches
    from live_web.look_image import LooseMatch

LETTERS = "FGJKPQR47"
PICTURE = PixelBox(20, 20, 320, 220)
SAMPLE_ROW_Y = 260


@dataclass(frozen=True)
class Puzzle:
    png: bytes
    samples: tuple[PixelBox, ...]
    places: tuple[tuple[float, float], ...]


def png_of(image: Image.Image) -> bytes:
    output = io.BytesIO()
    image.save(output, format="PNG")
    return output.getvalue()


def photo(rng: np.random.Generator, width: int, height: int) -> Image.Image:
    rows = np.fft.fftfreq(height)[:, None]
    columns = np.fft.fftfreq(width)[None, :]
    falloff = np.hypot(rows, columns)
    falloff[0, 0] = 1
    shared = np.real(
        np.fft.ifft2(np.fft.fft2(rng.normal(size=(height, width))) / falloff)
    )
    channels = []
    for _channel in range(3):
        own = np.real(
            np.fft.ifft2(np.fft.fft2(rng.normal(size=(height, width))) / falloff)
        )
        mixed = 0.7 * shared + 0.3 * own
        mixed = (mixed - mixed.mean()) / mixed.std()
        channels.append(128 + rng.uniform(-40, 40) + 45 * mixed)
    pixels = np.stack(channels, axis=2) + rng.normal(0, 4, (height, width, 3))
    return Image.fromarray(np.clip(pixels, 0, 255).astype("uint8"))


def letter(text: str, size: int, colour: tuple[int, int, int]) -> Image.Image:
    image = Image.new("RGBA", (size * 3 // 2, size * 3 // 2))
    ImageDraw.Draw(image).text(
        (image.width / 2, image.height / 2),
        text,
        font=ImageFont.load_default(size),
        fill=colour,
        anchor="mm",
    )
    return image


def icon(seed: int, size: int, colour: tuple[int, int, int]) -> Image.Image:
    shape = np.random.default_rng(seed)
    image = Image.new("RGBA", (size, size))
    draw = ImageDraw.Draw(image)
    centre = size / 2
    corners = int(shape.integers(3, 8))
    start = shape.uniform(0, 2 * math.pi)
    reaches = shape.uniform(0.25, 0.42, corners) * size
    draw.polygon(
        [
            (
                centre + reach * math.cos(start + 2 * math.pi * corner / corners),
                centre + reach * math.sin(start + 2 * math.pi * corner / corners),
            )
            for corner, reach in enumerate(reaches)
        ],
        fill=colour,
    )
    for _knob in range(int(shape.integers(1, 3))):
        angle = shape.uniform(0, 2 * math.pi)
        radius = shape.uniform(0.08, 0.14) * size
        x = centre + 0.38 * size * math.cos(angle)
        y = centre + 0.38 * size * math.sin(angle)
        draw.ellipse((x - radius, y - radius, x + radius, y + radius), fill=colour)
    angle = shape.uniform(0, 2 * math.pi)
    x = centre + 0.12 * size * math.cos(angle)
    y = centre + 0.12 * size * math.sin(angle)
    radius = 0.07 * size
    draw.ellipse((x - radius, y - radius, x + radius, y + radius), fill=(0, 0, 0, 0))
    return image


def colour_apart(rng: np.random.Generator, behind: np.ndarray) -> tuple[int, int, int]:
    while True:
        red, green, blue = (int(value) for value in rng.integers(0, 256, 3))
        if np.linalg.norm(np.array((red, green, blue)) - behind) >= 120:
            return red, green, blue


def scribble(
    rng: np.random.Generator, image: Image.Image, count: int, area: PixelBox
) -> None:
    draw = ImageDraw.Draw(image)
    for _line in range(count):
        draw.line(
            [
                (
                    float(rng.uniform(area.x, area.x + area.width)),
                    float(rng.uniform(area.y, area.y + area.height)),
                )
                for _point in range(3)
            ],
            fill=tuple(int(value) for value in rng.integers(0, 256, 3)),
            width=int(rng.integers(1, 3)),
        )


def puzzle(seed: int, *, letters: bool, lines: int = 4, asked: int = 4) -> Puzzle:
    rng = np.random.default_rng(seed)
    page = Image.new("RGB", (360, 330), (245, 245, 245))
    picture = photo(rng, PICTURE.width, PICTURE.height)
    behind = np.asarray(picture.filter(ImageFilter.BoxBlur(15)), dtype=np.float64)
    names = (
        [LETTERS[index] for index in rng.choice(len(LETTERS), asked + 1, replace=False)]
        if letters
        else [int(value) for value in rng.choice(10_000, asked + 1, replace=False)]
    )
    places: list[tuple[float, float]] = []
    while len(places) < len(names):
        place = (float(rng.uniform(35, 285)), float(rng.uniform(35, 185)))
        if all(math.dist(place, other) > 62 for other in places):
            places.append(place)

    def symbol(name: str | int, size: int, colour: tuple[int, int, int]) -> Image.Image:
        return (
            letter(str(name), size, colour)
            if isinstance(name, str)
            else icon(name, size, colour)
        )

    for name, (x, y) in zip(names, places, strict=True):
        shown = symbol(
            name, int(rng.integers(28, 39)), colour_apart(rng, behind[int(y), int(x)])
        ).rotate(float(rng.uniform(-50, 50)), Image.Resampling.BICUBIC, expand=True)
        picture.paste(
            shown, (int(x - shown.width / 2), int(y - shown.height / 2)), shown
        )
    scribble(rng, picture, lines, PixelBox(0, 0, PICTURE.width, PICTURE.height))
    page.paste(picture, (PICTURE.x, PICTURE.y))
    row = Image.new("RGB", (180, 50), (255, 255, 255))
    samples = []
    for index, name in enumerate(names[:asked]):
        red, green, blue = (int(value) for value in rng.integers(0, 200, 3))
        sample = symbol(
            name,
            int(rng.integers(22, 29)),
            (red, green, blue),
        ).rotate(float(rng.uniform(-20, 20)), Image.Resampling.BICUBIC, expand=True)
        x, y = 22 + index * 44, 25
        row.paste(
            sample, (int(x - sample.width / 2), int(y - sample.height / 2)), sample
        )
        nudge = rng.integers(-2, 3, 2)
        samples.append(
            PixelBox(
                PICTURE.x + x - 18 + int(nudge[0]),
                SAMPLE_ROW_Y + y - 18 + int(nudge[1]),
                36,
                36,
            )
        )
    scribble(rng, row, lines // 2, PixelBox(0, 0, row.width, row.height))
    page.paste(row, (PICTURE.x, SAMPLE_ROW_Y))
    return Puzzle(
        png_of(page),
        tuple(samples),
        tuple((PICTURE.x + x, PICTURE.y + y) for x, y in places[:asked]),
    )


def centre(match: LooseMatch) -> tuple[float, float]:
    return (
        match.box.x + match.box.width / 2,
        match.box.y + match.box.height / 2,
    )


def solved(
    found: tuple[tuple[LooseMatch, ...], ...], places: tuple
) -> tuple[int, bool]:
    hits = sum(
        bool(matches) and math.dist(centre(matches[0]), place) < 12
        for matches, place in zip(found, places, strict=True)
    )
    picks = distinct_picks(found)
    together = picks is not None and all(
        math.dist(centre(matches[index]), place) < 12
        for matches, index, place in zip(found, picks, places, strict=True)
    )
    return hits, together


@unittest.skipUnless(HAS_NUMPY, "the camoufox extra provides NumPy")
class LooseMatchTests(unittest.TestCase):
    def test_a_turned_larger_recoloured_copy_reports_its_turn_and_size(self) -> None:
        page = Image.new("RGB", (400, 200), (230, 230, 230))
        sample = letter("R", 40, (200, 30, 30))
        page.paste(sample, (10, 70), sample)
        copy = sample.resize((90, 90)).rotate(
            -40, Image.Resampling.BICUBIC, expand=True
        )
        copy = Image.composite(
            Image.new("RGBA", copy.size, (20, 60, 200, 255)), copy, copy
        )
        page.paste(copy, (220, 30), copy)

        (found,) = loose_matches(
            png_of(page), (PixelBox(15, 75, 50, 50),), PixelBox(100, 0, 300, 200), 3
        )

        best = found[0]
        self.assertAlmostEqual(40, best.degrees, delta=10)
        self.assertAlmostEqual(1.5, best.scale, delta=0.3)
        x, y = centre(best)
        self.assertAlmostEqual(220 + copy.width / 2, x, delta=3)
        self.assertAlmostEqual(30 + copy.height / 2, y, delta=3)
        self.assertGreater(best.standout, found[1].standout)

    def test_samples_find_their_turned_letters_in_order(self) -> None:
        hits, together = self.tally(range(6), letters=True, lines=0)

        self.assertGreaterEqual(hits, 21)
        self.assertGreaterEqual(together, 5)

    def test_scribbles_cost_some_letters_but_not_most(self) -> None:
        hits, _together = self.tally(range(6), letters=True, lines=4)

        self.assertGreaterEqual(hits, 13)

    def test_samples_find_their_turned_icons_through_scribbles(self) -> None:
        hits, together = self.tally(range(100, 106), letters=False, lines=4)

        self.assertGreaterEqual(hits, 18)
        self.assertGreaterEqual(together, 3)

    @staticmethod
    def tally(seeds: range, *, letters: bool, lines: int) -> tuple[int, int]:
        hits = together = 0
        for seed in seeds:
            case = puzzle(seed, letters=letters, lines=lines)
            found_hits, found_together = solved(
                loose_matches(case.png, case.samples, PICTURE, 3), case.places
            )
            hits += found_hits
            together += found_together
        return hits, together

    def test_distinct_picks_never_choose_one_place_twice(self) -> None:
        case = puzzle(7, letters=True, asked=2)
        twice = (case.samples[0], case.samples[0])

        found = loose_matches(case.png, twice, PICTURE, 3)
        picks = distinct_picks(found)

        assert picks is not None
        first, second = found[0][picks[0]], found[1][picks[1]]
        self.assertGreater(math.dist(centre(first), centre(second)), 12)

    def test_only_a_sample_on_a_plain_ground_is_cut_to_its_ink(self) -> None:
        plain = np.full((36, 36, 3), 250.0)
        plain[10:26, 16:20] = (200, 30, 30)
        plain[5:7, :] = (30, 200, 30)
        busy = np.random.default_rng(3).uniform(0, 255, (36, 36, 3))

        weight = ink_weight(plain)

        assert weight is not None
        self.assertGreater(weight[18, 18], 0.9)
        self.assertLess(weight[6, 2], 0.1)
        self.assertIsNone(ink_weight(busy))


if __name__ == "__main__":
    unittest.main()
