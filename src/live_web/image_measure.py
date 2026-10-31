from __future__ import annotations

import itertools
from dataclasses import dataclass
from io import BytesIO
from typing import Final

import numpy as np
import numpy.typing as npt

from .look_image import MEASURE_MIN_SIDE, Change, LooseMatch, Match, PixelBox

SHIFT_BAND: Final = 0.12
TURN_STEPS: Final = 720
TURN_INNER_SHARE: Final = 0.2
MATCH_SELF_OVERLAP: Final = 0.5
LOOSE_TURN_STEP: Final = 10
LOOSE_SCALES: Final = tuple(2 ** (step / 4) for step in range(-2, 7))
LOOSE_AREA_LIMIT: Final = 200_000
LOOSE_SPARSE_SHARE: Final = 0.5
LOOSE_MIN_SIDE: Final = 7
LOOSE_NULL_SPREAD: Final = 4.0
INK_BACKGROUND_DISTANCE: Final = 60.0
INK_PLAIN_BORDER: Final = 24.0
INK_CLUSTERS: Final = 3

Plane = npt.NDArray[np.float64]
Field = npt.NDArray[np.complex128]


def gray_crop(
    png: bytes,
    area: tuple[float, float, float, float],
    size: tuple[int, int],
) -> Plane:
    from PIL import Image

    image = Image.open(BytesIO(png)).convert("L")
    left, top, width, height = area
    cropped = image.resize(
        size,
        Image.Resampling.BILINEAR,
        box=(left, top, left + width, top + height),
    )
    return np.asarray(cropped, dtype=np.float64)


def gray_plane(png: bytes) -> Plane:
    from PIL import Image

    return np.asarray(Image.open(BytesIO(png)).convert("L"), dtype=np.float64)


def colour_plane(png: bytes) -> Plane:
    from PIL import Image

    return np.asarray(Image.open(BytesIO(png)).convert("RGB"), dtype=np.float64)


def _sobel(plane: Plane) -> tuple[Plane, Plane]:
    padded = np.pad(plane, 1, mode="edge")
    gx = (padded[:-2, 2:] + 2 * padded[1:-1, 2:] + padded[2:, 2:]) - (
        padded[:-2, :-2] + 2 * padded[1:-1, :-2] + padded[2:, :-2]
    )
    gy = (padded[2:, :-2] + 2 * padded[2:, 1:-1] + padded[2:, 2:]) - (
        padded[:-2, :-2] + 2 * padded[:-2, 1:-1] + padded[:-2, 2:]
    )
    return gx, gy


def orientation_field(rgb: Plane) -> Field:
    xx = np.zeros(rgb.shape[:2])
    yy = np.zeros(rgb.shape[:2])
    xy = np.zeros(rgb.shape[:2])
    for channel in range(rgb.shape[2]):
        gx, gy = _sobel(rgb[..., channel])
        xx += gx * gx
        yy += gy * gy
        xy += gx * gy
    doubled = (xx - yy) + 2j * xy
    energy = np.abs(doubled)
    strength = np.sqrt(energy)
    knee = float(np.median(strength)) + 1e-9
    unit = np.where(energy > 0, doubled / np.maximum(energy, 1e-12), 0)
    return (unit * (strength / (strength + knee))).astype(np.complex128)


def _blurred(plane: Plane, sigma: float) -> Plane:
    reach = int(3 * sigma + 1)
    kernel = np.exp(-(np.arange(-reach, reach + 1) ** 2) / (2 * sigma**2))
    kernel /= kernel.sum()
    padded = np.pad(plane, reach, mode="edge")
    height, width = plane.shape
    rows = np.zeros((height, padded.shape[1]))
    for offset, weight in enumerate(kernel):
        rows += weight * padded[offset : offset + height]
    blurred = np.zeros((height, width))
    for offset, weight in enumerate(kernel):
        blurred += weight * rows[:, offset : offset + width]
    return blurred


def ink_weight(rgb: Plane) -> Plane | None:
    border = np.concatenate((rgb[0], rgb[-1], rgb[:, 0], rgb[:, -1]))
    background = np.median(border, axis=0)
    if np.median(np.linalg.norm(border - background, axis=1)) > INK_PLAIN_BORDER:
        return None
    distance = np.linalg.norm(rgb - background, axis=2)
    inked = distance > INK_BACKGROUND_DISTANCE
    if inked.sum() < MEASURE_MIN_SIDE:
        return None
    colours = rgb[inked]
    order = np.argsort(distance[inked])
    centres = colours[order[np.linspace(0, len(order) - 1, INK_CLUSTERS).astype(int)]]
    labels = np.zeros(len(colours), dtype=np.intp)
    for _round in range(12):
        labels = np.argmin(
            ((colours[:, None, :] - centres[None]) ** 2).sum(axis=2), axis=1
        )
        centres = np.array(
            [
                colours[labels == cluster].mean(axis=0)
                if (labels == cluster).any()
                else centres[cluster]
                for cluster in range(len(centres))
            ]
        )
    height, width = distance.shape
    rows, columns = np.nonzero(inked)
    central = np.exp(
        -((columns - (width - 1) / 2) ** 2 + (rows - (height - 1) / 2) ** 2)
        / (2 * (min(height, width) / 3) ** 2)
    )
    weights = np.bincount(labels, central, minlength=len(centres))
    chosen = np.zeros(distance.shape)
    chosen[rows, columns] = labels == int(np.argmax(weights))
    return np.clip(_blurred(chosen, 2.0) * 3, 0, 1)


def _sample(plane: Plane, xs: Plane, ys: Plane) -> Plane:
    height, width = plane.shape
    left = np.clip(np.floor(xs).astype(np.intp), 0, width - 2)
    top = np.clip(np.floor(ys).astype(np.intp), 0, height - 2)
    across = np.clip(xs - left, 0, 1)
    down = np.clip(ys - top, 0, 1)
    upper = plane[top, left] * (1 - across) + plane[top, left + 1] * across
    lower = plane[top + 1, left] * (1 - across) + plane[top + 1, left + 1] * across
    return upper * (1 - down) + lower * down


def _turned(field: Field, scale: float, degrees: float) -> tuple[Field, Plane]:
    height, width = field.shape
    radius = min(height, width) / 2
    half = int(np.ceil(radius * scale))
    down, across = np.mgrid[-half : half + 1, -half : half + 1].astype(np.float64)
    angle = np.radians(degrees)
    xs = (across * np.cos(angle) + down * np.sin(angle)) / scale + (width - 1) / 2
    ys = (down * np.cos(angle) - across * np.sin(angle)) / scale + (height - 1) / 2
    turned = (_sample(field.real, xs, ys) + 1j * _sample(field.imag, xs, ys)) * (
        np.exp(2j * angle)
    )
    disc = (across**2 + down**2 <= (radius * scale) ** 2).astype(np.float64)
    return turned * disc, disc


@dataclass
class _LooseSurface:
    standout: Plane
    score: Plane
    degrees: Plane
    scale: Plane

    def keep(
        self,
        placed: tuple[slice, slice],
        standout: Plane,
        score: Plane,
        degrees: Plane,
        scale: float,
    ) -> None:
        better = standout > self.standout[placed]
        self.standout[placed] = np.where(better, standout, self.standout[placed])
        self.score[placed] = np.where(better, score, self.score[placed])
        self.degrees[placed] = np.where(better, degrees, self.degrees[placed])
        self.scale[placed] = np.where(better, scale, self.scale[placed])


def _standout(scores: Plane, count: float) -> Plane:
    middle = float(np.median(scores))
    spread = max(
        float(np.median(np.abs(scores - middle))) * 1.4826,
        LOOSE_NULL_SPREAD / np.sqrt(count),
    )
    return (scores - middle) / spread


def _loose_surface(searched: Field, pattern: Field) -> _LooseSurface:
    height, width = searched.shape
    spectrum = np.fft.fft2(searched)
    power = np.fft.fft2(np.abs(searched) ** 2)
    surface = _LooseSurface(
        np.full((height, width), -np.inf),
        np.zeros((height, width)),
        np.zeros((height, width)),
        np.ones((height, width)),
    )
    for scale in LOOSE_SCALES:
        _flat, disc = _turned(pattern, scale, 0.0)
        side = disc.shape[0]
        if side < LOOSE_MIN_SIDE or side > min(height, width):
            continue
        rows, columns = height - side + 1, width - side + 1
        inside = disc > 0
        disc_spectrum = np.conj(np.fft.fft2(disc, (height, width)))
        sums = np.fft.ifft2(spectrum * disc_spectrum)[:rows, :columns]
        squares = np.real(np.fft.ifft2(power * disc_spectrum))[:rows, :columns]
        spread = np.sqrt(np.maximum(squares - np.abs(sums) ** 2 / inside.sum(), 1e-9))
        level = np.full((rows, columns), -np.inf)
        level_degrees = np.zeros((rows, columns))
        for degrees in range(-180, 180, LOOSE_TURN_STEP):
            turned, _disc = _turned(pattern, scale, degrees)
            centred = np.where(inside, turned - turned[inside].mean(), 0)
            norm = float(np.sqrt((np.abs(centred) ** 2).sum()))
            if norm == 0:
                continue
            correlated = np.fft.ifft2(
                spectrum * np.conj(np.fft.fft2(centred, (height, width)))
            )[:rows, :columns].real
            scores = correlated / spread / norm
            better = scores > level
            level = np.where(better, scores, level)
            level_degrees = np.where(better, degrees, level_degrees)
        if not np.isfinite(level).any():
            continue
        placed = (
            slice(side // 2, side // 2 + rows),
            slice(side // 2, side // 2 + columns),
        )
        surface.keep(
            placed, _standout(level, float(inside.sum())), level, level_degrees, scale
        )
    return surface


def loose_matches(
    png: bytes, templates: tuple[PixelBox, ...], area: PixelBox, limit: int
) -> tuple[tuple[LooseMatch, ...], ...]:
    rgb = colour_plane(png)
    shrink = min(1.0, float(np.sqrt(LOOSE_AREA_LIMIT / (area.width * area.height))))
    field = orientation_field(rgb)
    searched = field[area.y : area.y + area.height, area.x : area.x + area.width]
    if shrink < 1.0:
        searched = _resized(searched, shrink)
    found: list[tuple[LooseMatch, ...]] = []
    for template in templates:
        pattern = field[
            template.y : template.y + template.height,
            template.x : template.x + template.width,
        ]
        weight = ink_weight(
            rgb[
                template.y : template.y + template.height,
                template.x : template.x + template.width,
            ]
        )
        if weight is not None:
            pattern = pattern * weight
        if shrink < 1.0:
            pattern = _resized(pattern, shrink)
        surface = _loose_surface(searched, pattern)
        found.append(_loose_peaks(surface, template, area, shrink, limit))
    return tuple(found)


def _resized(field: Field, shrink: float) -> Field:
    height, width = field.shape
    rows = max(1, round(height * shrink))
    columns = max(1, round(width * shrink))
    ys = np.repeat(
        ((np.arange(rows, dtype=np.float64) + 0.5) / shrink - 0.5)[:, None],
        columns,
        axis=1,
    )
    xs = np.repeat(
        ((np.arange(columns, dtype=np.float64) + 0.5) / shrink - 0.5)[None, :],
        rows,
        axis=0,
    )
    return _sample(field.real, xs, ys) + 1j * _sample(field.imag, xs, ys)


def _loose_peaks(
    surface: _LooseSurface,
    template: PixelBox,
    area: PixelBox,
    shrink: float,
    limit: int,
) -> tuple[LooseMatch, ...]:
    standout = surface.standout.copy()
    radius = min(template.width, template.height) / 2
    found: list[LooseMatch] = []
    while len(found) < limit:
        row, column = np.unravel_index(int(np.argmax(standout)), standout.shape)
        if not np.isfinite(standout[row, column]):
            break
        scale = float(surface.scale[row, column])
        reach = max(1, int(radius * scale * shrink * 0.8))
        centre_x = area.x + (column + 0.5) / shrink - 0.5
        centre_y = area.y + (row + 0.5) / shrink - 0.5
        standout[
            max(0, row - reach) : row + reach + 1,
            max(0, column - reach) : column + reach + 1,
        ] = -np.inf
        if (
            template.x <= centre_x < template.x + template.width
            and template.y <= centre_y < template.y + template.height
        ):
            continue
        side = 2 * radius * scale
        found.append(
            LooseMatch(
                PixelBox(
                    round(centre_x - side / 2),
                    round(centre_y - side / 2),
                    round(side),
                    round(side),
                ),
                float(surface.score[row, column]),
                float(surface.standout[row, column]),
                float(surface.degrees[row, column]),
                scale,
            )
        )
    return tuple(found)


def distinct_picks(
    candidates: tuple[tuple[LooseMatch | Match, ...], ...],
) -> tuple[int, ...] | None:
    best: tuple[float, tuple[int, ...]] | None = None
    for choice in itertools.product(*(range(len(found)) for found in candidates)):
        picked = [found[index] for found, index in zip(candidates, choice, strict=True)]
        if any(
            _overlapping(first.box, second.box)
            for first, second in itertools.combinations(picked, 2)
        ):
            continue
        total = sum(
            match.standout if isinstance(match, LooseMatch) else match.score
            for match in picked
        )
        if best is None or total > best[0]:
            best = (total, choice)
    return None if best is None else best[1]


def _overlapping(first: PixelBox, second: PixelBox) -> bool:
    first_x = first.x + first.width / 2
    first_y = first.y + first.height / 2
    second_x = second.x + second.width / 2
    second_y = second.y + second.height / 2
    reach = min(first.width, first.height, second.width, second.height) / 2
    return abs(first_x - second_x) < reach and abs(first_y - second_y) < reach


def edge_plane(plane: Plane) -> Plane:
    return np.hypot(*_sobel(plane))


def _window_sums(plane: Plane, height: int, width: int) -> Plane:
    summed = np.zeros((plane.shape[0] + 1, plane.shape[1] + 1))
    summed[1:, 1:] = plane.cumsum(axis=0).cumsum(axis=1)
    return (
        summed[height:, width:]
        - summed[:-height, width:]
        - summed[height:, :-width]
        + summed[:-height, :-width]
    )


def _shared(starts: npt.NDArray[np.intp], start: int, side: int) -> Plane:
    return np.clip(
        np.minimum(starts + side, start + side) - np.maximum(starts, start), 0, None
    ).astype(np.float64)


def best_matches(
    edges: Plane, template: PixelBox, area: PixelBox, limit: int
) -> tuple[Match, ...]:
    pattern = edges[
        template.y : template.y + template.height,
        template.x : template.x + template.width,
    ]
    searched = edges[area.y : area.y + area.height, area.x : area.x + area.width]
    height, width = pattern.shape
    centred = pattern - pattern.mean()
    pattern_norm = float(np.sqrt((centred**2).sum()))
    if pattern_norm == 0 or searched.shape[0] < height or searched.shape[1] < width:
        return ()
    spectrum = np.fft.rfft2(searched) * np.conj(np.fft.rfft2(centred, searched.shape))
    correlated = np.fft.irfft2(spectrum, searched.shape)
    rows, columns = searched.shape[0] - height + 1, searched.shape[1] - width + 1
    correlated = correlated[:rows, :columns]
    count = height * width
    sums = _window_sums(searched, height, width)
    squares = _window_sums(searched**2, height, width)
    spread = np.sqrt(np.maximum(squares - sums**2 / count, 0))
    scores = np.where(
        spread > 1e-9, correlated / np.maximum(spread, 1e-9) / pattern_norm, 0.0
    )
    shared = np.outer(
        _shared(area.y + np.arange(rows), template.y, height),
        _shared(area.x + np.arange(columns), template.x, width),
    )
    scores[shared > MATCH_SELF_OVERLAP * count] = -np.inf
    found: list[Match] = []
    while len(found) < limit:
        row, column = np.unravel_index(int(np.argmax(scores)), scores.shape)
        score = float(scores[row, column])
        if not score > 0:
            break
        found.append(
            Match(
                PixelBox(area.x + int(column), area.y + int(row), width, height),
                score,
            )
        )
        scores[
            max(0, row - height // 2) : row + height // 2 + 1,
            max(0, column - width // 2) : column + width // 2 + 1,
        ] = -np.inf
    return tuple(found)


def _peak_offset(before: float, peak: float, after: float) -> float:
    curvature = before - 2 * peak + after
    if curvature >= 0:
        return 0.0
    return float(np.clip(0.5 * (before - after) / curvature, -0.5, 0.5))


def _shift(before: Plane, after: Plane) -> tuple[float, float, float]:
    height, width = before.shape
    window = np.outer(np.hanning(height), np.hanning(width))
    first = np.fft.fft2((before - before.mean()) * window)
    second = np.fft.fft2((after - after.mean()) * window)
    cross = np.conj(first) * second
    rows = np.fft.fftfreq(height)[:, None]
    columns = np.fft.fftfreq(width)[None, :]
    weights = np.exp(-(rows**2 + columns**2) / (2 * SHIFT_BAND**2))
    surface = np.real(
        np.fft.ifft2(weights * cross / np.maximum(np.abs(cross), 1e-12))
    ) / float(weights.mean())
    row, column = np.unravel_index(int(np.argmax(surface)), surface.shape)
    row_offset = _peak_offset(
        surface[(row - 1) % height, column],
        surface[row, column],
        surface[(row + 1) % height, column],
    )
    column_offset = _peak_offset(
        surface[row, (column - 1) % width],
        surface[row, column],
        surface[row, (column + 1) % width],
    )
    dy = (row if row <= height // 2 else row - height) + row_offset
    dx = (column if column <= width // 2 else column - width) + column_offset
    return float(dx), float(dy), float(max(0.0, surface[row, column]))


def _rings(plane: Plane) -> tuple[Plane, npt.NDArray[np.float64]]:
    height, width = plane.shape
    outer = min(height, width) / 2 - 1
    radii = np.linspace(outer * TURN_INNER_SHARE, outer, max(4, int(outer * 0.8)))
    angles = np.arange(TURN_STEPS) * (2 * np.pi / TURN_STEPS)
    xs = (width - 1) / 2 + radii[:, None] * np.cos(angles)[None, :]
    ys = (height - 1) / 2 + radii[:, None] * np.sin(angles)[None, :]
    left = np.clip(np.floor(xs).astype(np.intp), 0, width - 2)
    top = np.clip(np.floor(ys).astype(np.intp), 0, height - 2)
    across, down = xs - left, ys - top
    upper = plane[top, left] * (1 - across) + plane[top, left + 1] * across
    lower = plane[top + 1, left] * (1 - across) + plane[top + 1, left + 1] * across
    sampled = upper * (1 - down) + lower * down
    return sampled - sampled.mean(axis=1, keepdims=True), radii


def _turn(before: Plane, after: Plane) -> tuple[float, float]:
    first, radii = _rings(before)
    second, _radii = _rings(after)
    weights = radii[:, None]
    spectrum = (np.conj(np.fft.rfft(first, axis=1)) * np.fft.rfft(second, axis=1)) * (
        weights
    )
    profile = np.fft.irfft(spectrum.sum(axis=0), TURN_STEPS)
    energy = float(np.sqrt((weights * first**2).sum() * (weights * second**2).sum()))
    step = int(np.argmax(profile))
    offset = _peak_offset(
        profile[(step - 1) % TURN_STEPS],
        profile[step],
        profile[(step + 1) % TURN_STEPS],
    )
    degrees = (step + offset) * 360 / TURN_STEPS
    if degrees > 180:
        degrees -= 360
    score = 0.0 if energy == 0 else float(profile[step]) / energy
    return float(degrees), max(0.0, score)


def change_between(before: Plane, after: Plane) -> Change:
    if before.shape != after.shape or min(before.shape) < MEASURE_MIN_SIDE:
        raise ValueError("planes must share a shape of at least the minimum side")
    dx, dy, shift_score = _shift(before, after)
    degrees, turn_score = _turn(before, after)
    return Change(dx, dy, shift_score, degrees, turn_score)


def matches_in(
    png: bytes, template: PixelBox, area: PixelBox, limit: int
) -> tuple[Match, ...]:
    return best_matches(edge_plane(gray_plane(png)), template, area, limit)


def change_across(
    before: tuple[bytes, tuple[float, float, float, float]],
    after: tuple[bytes, tuple[float, float, float, float]],
    size: tuple[int, int],
) -> Change:
    return change_between(gray_crop(*before, size), gray_crop(*after, size))


def change_of_pixels(before: bytes, after: bytes) -> Change | None:
    first, second = gray_plane(before), gray_plane(after)
    if first.shape != second.shape or min(first.shape) < MEASURE_MIN_SIDE:
        return None
    return change_between(first, second)
