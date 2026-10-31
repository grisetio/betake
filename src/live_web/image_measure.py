from __future__ import annotations

from io import BytesIO
from typing import Final

import numpy as np
import numpy.typing as npt

from .look_image import MEASURE_MIN_SIDE, Change, Match, PixelBox

SHIFT_BAND: Final = 0.12
TURN_STEPS: Final = 720
TURN_INNER_SHARE: Final = 0.2
MATCH_SELF_OVERLAP: Final = 0.5

Plane = npt.NDArray[np.float64]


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


def edge_plane(plane: Plane) -> Plane:
    padded = np.pad(plane, 1, mode="edge")
    gx = (padded[:-2, 2:] + 2 * padded[1:-1, 2:] + padded[2:, 2:]) - (
        padded[:-2, :-2] + 2 * padded[1:-1, :-2] + padded[2:, :-2]
    )
    gy = (padded[2:, :-2] + 2 * padded[2:, 1:-1] + padded[2:, 2:]) - (
        padded[:-2, :-2] + 2 * padded[:-2, 1:-1] + padded[:-2, 2:]
    )
    return np.hypot(gx, gy)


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
