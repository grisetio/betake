from __future__ import annotations

import itertools
from dataclasses import dataclass
from io import BytesIO
from typing import TYPE_CHECKING, Final

import numpy as np
import numpy.typing as npt

from .look_image import (
    MEASURE_MIN_SIDE,
    Change,
    LooseMatch,
    Match,
    PixelBox,
    RoundPart,
    Turn,
)

SHIFT_BAND: Final = 0.12
TURN_STEPS: Final = 720
TURN_INNER_SHARE: Final = 0.2
MATCH_SELF_OVERLAP: Final = 0.5
LOOSE_TURN_STEP: Final = 10
LOOSE_SCALES: Final = tuple(2 ** (step / 4) for step in range(-1, 4))
LOOSE_AREA_LIMIT: Final = 200_000
LOOSE_UPSCALE_LIMIT: Final = 2.0
LOOSE_CROP_MARGIN: Final = 2
LOOSE_CANDIDATES: Final = 8
LOOSE_REFINE_SHIFT: Final = 2
LOOSE_REFINE_SCALES: Final = tuple(2 ** (step / 16) for step in range(-2, 3))
LOOSE_REFINE_TURNS: Final = (-5.0, -2.5, 0.0, 2.5, 5.0)
LOOSE_MIN_SIDE: Final = 7
LOOSE_NULL_SPREAD: Final = 4.0
ROUND_SEARCH_SHIFT: Final = 5
ROUND_SEARCH_GROWTH: Final = 0.1
ROUND_FIT_REACH: Final = 3.0
ROUND_BAND_REACH: Final = 0.3
ROUND_BAND_FALLOFF: Final = 0.04
ROUND_BOUNDARY_GAP: Final = 3.0
ROUND_QUIET_SHARE: Final = 0.35
ROUND_QUIET_MARGIN: Final = 3
ROUND_EXTRAPOLATION: Final = 0.5
ROUND_SMOOTHING_DEGREES: Final = 4.0
ROUND_GRAIN_WEIGHT: Final = 3.0
ROUND_GRAIN_SIGMA: Final = 2.5
ROUND_TURN_SEPARATION: Final = 12
ROUND_CLEAR_LEAD: Final = 0.15
INK_BACKGROUND_DISTANCE: Final = 60.0
INK_PLAIN_BORDER: Final = 24.0
INK_CLUSTERS: Final = 3

if TYPE_CHECKING:
    from PIL import Image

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


def _field_knee(rgb: Plane) -> float:
    xx, yy, xy = _structure(rgb)
    return float(np.median(np.sqrt(np.abs((xx - yy) + 2j * xy)))) + 1e-9


def _structure(rgb: Plane) -> tuple[Plane, Plane, Plane]:
    xx = np.zeros(rgb.shape[:2])
    yy = np.zeros(rgb.shape[:2])
    xy = np.zeros(rgb.shape[:2])
    for channel in range(rgb.shape[2]):
        gx, gy = _sobel(rgb[..., channel])
        xx += gx * gx
        yy += gy * gy
        xy += gx * gy
    return xx, yy, xy


def orientation_field(rgb: Plane, knee: float | None = None) -> Field:
    xx, yy, xy = _structure(rgb)
    doubled = (xx - yy) + 2j * xy
    energy = np.abs(doubled)
    strength = np.sqrt(energy)
    if knee is None:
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


def _sample[Sampled: (Plane, Field)](plane: Sampled, xs: Plane, ys: Plane) -> Sampled:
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
    turned = _sample(field, xs, ys) * np.exp(2j * angle)
    disc = (across**2 + down**2 <= (radius * scale) ** 2).astype(np.float64)
    return turned * disc, disc


@dataclass
class _LooseSurface:
    score: Plane
    standout: Plane
    degrees: Plane
    scale: Plane

    def keep(
        self,
        placed: tuple[slice, slice],
        score: Plane,
        standout: Plane,
        degrees: Plane,
        scale: float,
    ) -> None:
        better = score > self.score[placed]
        self.score[placed] = np.where(better, score, self.score[placed])
        self.standout[placed] = np.where(better, standout, self.standout[placed])
        self.degrees[placed] = np.where(better, degrees, self.degrees[placed])
        self.scale[placed] = np.where(better, scale, self.scale[placed])


@dataclass(frozen=True)
class _LooseCandidate:
    row: int
    column: int
    score: float
    standout: float
    degrees: float
    scale: float


def _standout(scores: Plane, count: float) -> Plane:
    middle = float(np.median(scores))
    spread = max(
        float(np.median(np.abs(scores - middle))) * 1.4826,
        LOOSE_NULL_SPREAD / np.sqrt(count),
    )
    return (scores - middle) / spread


def _fast_length(size: int) -> int:
    length = size
    while True:
        rest = length
        for factor in (2, 3, 5):
            while rest % factor == 0:
                rest //= factor
        if rest == 1:
            return length
        length += 1


@dataclass(frozen=True)
class _Searched:
    field: Field
    shape: tuple[int, int]
    parts: Field


def _searched(field: Field) -> _Searched:
    height, width = field.shape
    shape = (_fast_length(height), _fast_length(width))
    parts = np.stack((field.real, field.imag, np.abs(field) ** 2))
    return _Searched(field, shape, _padded_spectrum(parts, shape))


def _padded_spectrum(planes: Plane, shape: tuple[int, int]) -> Field:
    return np.fft.fft(np.fft.rfft(planes, shape[1], axis=-1), shape[0], axis=-2)


def _correlated(
    spectrum: Field, shape: tuple[int, int], rows: int, columns: int, start: int = 0
) -> Plane:
    return np.fft.irfft(
        np.fft.ifft(spectrum, axis=-2)[..., start : start + rows, :], shape[1]
    )[..., start : start + columns]


def _loose_surface(searched: _Searched, pattern: Field) -> _LooseSurface:
    height, width = searched.field.shape
    shape = searched.shape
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
        real_sums, imaginary_sums, squares = _correlated(
            searched.parts * np.conj(_padded_spectrum(disc, shape)),
            shape,
            rows,
            columns,
        )
        spread = np.sqrt(
            np.maximum(
                squares - (real_sums**2 + imaginary_sums**2) / inside.sum(), 1e-9
            )
        )
        level = np.full((2, rows, columns), -np.inf)
        level_degrees = np.zeros((2, rows, columns))
        for degrees in range(-180, 0, LOOSE_TURN_STEP):
            turned, _disc = _turned(pattern, scale, degrees)
            centred: Field = np.where(inside, turned - turned[inside].mean(), 0)
            norm = float(np.sqrt((np.abs(centred) ** 2).sum()))
            if norm == 0:
                continue
            centred_parts = _padded_spectrum(
                np.stack((centred.real, centred.imag)), shape
            )
            for half, spectrum, start in (
                (0, np.conj(centred_parts), 0),
                (1, centred_parts, side - 1),
            ):
                scores = (
                    _correlated(
                        (searched.parts[:2] * spectrum).sum(axis=0),
                        shape,
                        rows,
                        columns,
                        start,
                    )
                    / spread
                    / norm
                )
                better = scores > level[half]
                level[half] = np.where(better, scores, level[half])
                level_degrees[half] = np.where(
                    better, degrees + 180 * half, level_degrees[half]
                )
        reflected = level[1] > level[0]
        level = np.where(reflected, level[1], level[0])
        level_degrees = np.where(reflected, level_degrees[1], level_degrees[0])
        if not np.isfinite(level).any():
            continue
        placed = (
            slice(side // 2, side // 2 + rows),
            slice(side // 2, side // 2 + columns),
        )
        surface.keep(
            placed, level, _standout(level, float(inside.sum())), level_degrees, scale
        )
    return surface


def _resampled_crop(image: Image.Image, box: PixelBox, factor: float) -> Plane:
    from PIL import Image

    before_x = min(LOOSE_CROP_MARGIN, box.x)
    before_y = min(LOOSE_CROP_MARGIN, box.y)
    after_x = min(LOOSE_CROP_MARGIN, image.width - box.x - box.width)
    after_y = min(LOOSE_CROP_MARGIN, image.height - box.y - box.height)
    left, top = box.x - before_x, box.y - before_y
    right = box.x + box.width + max(0, after_x)
    bottom = box.y + box.height + max(0, after_y)
    resized = image.resize(
        (
            max(1, round((right - left) * factor)),
            max(1, round((bottom - top) * factor)),
        ),
        Image.Resampling.BICUBIC,
        box=(left, top, right, bottom),
    )
    pixels = np.asarray(resized, dtype=np.float64)
    trim_y, trim_x = round(before_y * factor), round(before_x * factor)
    return pixels[
        trim_y : trim_y + round(box.height * factor),
        trim_x : trim_x + round(box.width * factor),
    ]


def loose_matches(
    png: bytes, templates: tuple[PixelBox, ...], area: PixelBox, limit: int
) -> tuple[tuple[LooseMatch, ...], ...]:
    from PIL import Image

    image = Image.open(BytesIO(png)).convert("RGB")
    factor = min(
        LOOSE_UPSCALE_LIMIT,
        float(np.sqrt(LOOSE_AREA_LIMIT / (area.width * area.height))),
    )
    searched_rgb = _resampled_crop(image, area, factor)
    knee = _field_knee(searched_rgb)
    searched = _searched(orientation_field(searched_rgb, knee))
    found: list[tuple[LooseMatch, ...]] = []
    for template in templates:
        template_rgb = _resampled_crop(image, template, factor)
        pattern = orientation_field(template_rgb, knee)
        weight = ink_weight(template_rgb)
        if weight is not None:
            pattern = pattern * weight
        surface = _loose_surface(searched, pattern)
        candidates = _loose_candidates(surface, template, area, factor)
        refined = sorted(
            (_refined(searched.field, pattern, candidate) for candidate in candidates),
            key=lambda candidate: -candidate.score,
        )
        found.append(
            tuple(
                _loose_match(candidate, template, area, factor)
                for candidate in refined[:limit]
            )
        )
    return tuple(found)


def _loose_candidates(
    surface: _LooseSurface, template: PixelBox, area: PixelBox, factor: float
) -> list[_LooseCandidate]:
    score = surface.score.copy()
    radius = min(template.width, template.height) / 2
    found: list[_LooseCandidate] = []
    while len(found) < LOOSE_CANDIDATES:
        row, column = np.unravel_index(int(np.argmax(score)), score.shape)
        if not np.isfinite(score[row, column]):
            break
        scale = float(surface.scale[row, column])
        reach = max(1, int(radius * scale * factor * 0.8))
        score[
            max(0, row - reach) : row + reach + 1,
            max(0, column - reach) : column + reach + 1,
        ] = -np.inf
        centre_x = area.x + (column + 0.5) / factor - 0.5
        centre_y = area.y + (row + 0.5) / factor - 0.5
        if (
            template.x <= centre_x < template.x + template.width
            and template.y <= centre_y < template.y + template.height
        ):
            continue
        found.append(
            _LooseCandidate(
                int(row),
                int(column),
                float(surface.score[row, column]),
                float(surface.standout[row, column]),
                float(surface.degrees[row, column]),
                scale,
            )
        )
    return found


def _refined(
    searched: Field, pattern: Field, candidate: _LooseCandidate
) -> _LooseCandidate:
    best = candidate
    height, width = searched.shape
    reach = LOOSE_REFINE_SHIFT
    for scale_step in LOOSE_REFINE_SCALES:
        scale = candidate.scale * scale_step
        _flat, disc = _turned(pattern, scale, 0.0)
        side = disc.shape[0]
        half = side // 2
        top = candidate.row - half - reach
        left = candidate.column - half - reach
        if top < 0 or left < 0 or top + side + 2 * reach > height:
            continue
        if left + side + 2 * reach > width:
            continue
        patch = searched[top : top + side + 2 * reach, left : left + side + 2 * reach]
        windows = np.lib.stride_tricks.sliding_window_view(patch, (side, side))
        inside = disc > 0
        count = float(inside.sum())
        sums = np.einsum("ijkl,kl->ij", windows, disc)
        squares = np.einsum("ijkl,kl->ij", np.abs(windows) ** 2, disc)
        spread = np.sqrt(np.maximum(squares - np.abs(sums) ** 2 / count, 1e-9))
        for turn_step in LOOSE_REFINE_TURNS:
            degrees = candidate.degrees + turn_step
            turned, _disc = _turned(pattern, scale, degrees)
            centred = np.where(inside, turned - turned[inside].mean(), 0)
            norm = float(np.sqrt((np.abs(centred) ** 2).sum()))
            if norm == 0:
                continue
            scores = (
                np.einsum("ijkl,kl->ij", windows, np.conj(centred)).real / spread / norm
            )
            row, column = np.unravel_index(int(np.argmax(scores)), scores.shape)
            if scores[row, column] > best.score:
                best = _LooseCandidate(
                    candidate.row + int(row) - reach,
                    candidate.column + int(column) - reach,
                    float(scores[row, column]),
                    candidate.standout,
                    degrees,
                    scale,
                )
    return best


def _loose_match(
    candidate: _LooseCandidate, template: PixelBox, area: PixelBox, factor: float
) -> LooseMatch:
    radius = min(template.width, template.height) / 2
    centre_x = area.x + (candidate.column + 0.5) / factor - 0.5
    centre_y = area.y + (candidate.row + 0.5) / factor - 0.5
    side = 2 * radius * candidate.scale
    return LooseMatch(
        PixelBox(
            round(centre_x - side / 2),
            round(centre_y - side / 2),
            round(side),
            round(side),
        ),
        candidate.score,
        candidate.standout,
        (candidate.degrees + 180) % 360 - 180,
        candidate.scale,
    )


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
        total = sum(match.score for match in picked)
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


def _ring_samples(rgb: Plane, x: float, y: float, radii: Plane, angles: Plane) -> Plane:
    xs = x + radii[:, None] * np.cos(angles)[None, :]
    ys = y + radii[:, None] * np.sin(angles)[None, :]
    return np.stack(
        [_sample(rgb[..., channel], xs, ys) for channel in range(rgb.shape[2])],
        axis=2,
    )


def _ridge(rgb: Plane, x: float, y: float, radii: Plane, angles: Plane) -> Plane:
    def ring(offset: float) -> Plane:
        return _ring_samples(rgb, x, y, radii + offset, angles)

    inner, outer = ring(-1.0), ring(1.0)
    across = np.linalg.norm(outer - inner, axis=2)
    beside = np.linalg.norm(inner - ring(-3.5), axis=2) + np.linalg.norm(
        ring(3.5) - outer, axis=2
    )
    return across - beside / 2


def _circle_through(xs: Plane, ys: Plane) -> tuple[float, float, float]:
    terms = np.stack((xs, ys, np.ones_like(xs)), axis=1)
    solution = np.linalg.lstsq(terms, xs**2 + ys**2, rcond=None)[0]
    x, y = float(solution[0]) / 2, float(solution[1]) / 2
    return x, y, float(np.sqrt(max(float(solution[2]) + x**2 + y**2, 1e-9)))


def _round_outline(rgb: Plane, box: PixelBox) -> tuple[float, float, float]:
    given_x = box.x + (box.width - 1) / 2
    given_y = box.y + (box.height - 1) / 2
    given_radius = min(box.width, box.height) / 2
    coarse = np.arange(120, dtype=np.float64) * (2 * np.pi / 120)
    radii = np.arange(
        given_radius * (1 - ROUND_SEARCH_GROWTH),
        given_radius * (1 + ROUND_SEARCH_GROWTH) + 0.5,
        0.5,
    )
    best = (-np.inf, given_x, given_y, given_radius)
    for dx in range(-ROUND_SEARCH_SHIFT, ROUND_SEARCH_SHIFT + 1):
        for dy in range(-ROUND_SEARCH_SHIFT, ROUND_SEARCH_SHIFT + 1):
            strength = _ridge(rgb, given_x + dx, given_y + dy, radii, coarse).mean(
                axis=1
            )
            index = int(np.argmax(strength))
            if strength[index] > best[0]:
                best = (
                    float(strength[index]),
                    given_x + dx,
                    given_y + dy,
                    float(radii[index]),
                )
    _strength, x, y, radius = best
    fine = np.arange(360, dtype=np.float64) * (2 * np.pi / 360)
    offsets = radius + np.arange(-ROUND_FIT_REACH, ROUND_FIT_REACH + 1e-9, 0.25)
    edges = offsets[np.argmax(_ridge(rgb, x, y, offsets, fine), axis=0)]
    xs = x + edges * np.cos(fine)
    ys = y + edges * np.sin(fine)
    kept = np.ones(len(fine), dtype=bool)
    for _round in range(3):
        x, y, radius = _circle_through(xs[kept], ys[kept])
        misses = np.abs(np.hypot(xs - x, ys - y) - radius)
        kept = misses < max(1.0, float(np.median(misses[kept])) * 2.5)
    return x, y, radius


def _edge_profile(
    rings: Plane, radii: Plane, lively: npt.NDArray[np.bool_], edge: int, toward: float
) -> Plane:
    side = np.nonzero(lively)[0]
    if toward > 0:
        nearest, further = side[-1], side[max(0, len(side) - 5)]
    else:
        nearest, further = side[0], side[min(len(side) - 1, 4)]
    distance = np.abs(radii - radii[edge])
    weights = np.where(lively, np.exp(-distance / (ROUND_BAND_FALLOFF * radii[-1])), 0)
    band = (rings * weights[:, None, None]).sum(axis=0) / max(
        float(weights.sum()), 1e-9
    )
    slope = (rings[nearest] - rings[further]) / float(
        radii[nearest] - radii[further] or 1.0
    )
    return band + ROUND_EXTRAPOLATION * toward * slope


def turns_continuing(
    rgb: Plane, x: float, y: float, radius: float
) -> npt.NDArray[np.float64] | None:
    steps = 360
    radii = np.arange(
        max(2.0, radius * (1 - ROUND_BAND_REACH)), radius * (1 + ROUND_BAND_REACH), 1.0
    )
    angles = np.arange(steps, dtype=np.float64) * (2 * np.pi / steps)
    rings = _ring_samples(rgb, x, y, radii, angles)
    rings = rings - rings.mean(axis=1, keepdims=True)
    spread = np.sqrt((rings**2).mean(axis=(1, 2)))
    quiet = spread <= ROUND_QUIET_SHARE * float(np.median(spread))
    near_quiet = quiet.copy()
    for step in range(1, ROUND_QUIET_MARGIN + 1):
        near_quiet[step:] |= quiet[:-step]
        near_quiet[:-step] |= quiet[step:]
    lively = ~near_quiet & (np.abs(radii - radius) >= ROUND_BOUNDARY_GAP)
    inner = lively & (radii < radius)
    outer = lively & (radii > radius)
    if not inner.any() or not outer.any():
        return None
    inner_edge = int(np.nonzero(inner)[0][-1])
    outer_edge = int(np.nonzero(outer)[0][0])
    middle = (radii[inner_edge] + radii[outer_edge]) / 2
    inside = _edge_profile(
        rings, radii, inner, inner_edge, float(middle - radii[inner_edge])
    )
    outside = _edge_profile(
        rings, radii, outer, outer_edge, float(middle - radii[outer_edge])
    )
    frequencies = np.fft.rfftfreq(steps) * steps
    smoothing = np.exp(-0.5 * (frequencies * np.radians(ROUND_SMOOTHING_DEGREES)) ** 2)[
        :, None
    ]
    inside_spectrum = np.fft.rfft(inside, axis=0) * smoothing
    outside_spectrum = np.fft.rfft(outside, axis=0) * smoothing
    inside = np.fft.irfft(inside_spectrum, steps, axis=0)
    outside = np.fft.irfft(outside_spectrum, steps, axis=0)
    energy = float(np.sqrt((inside**2).sum() * (outside**2).sum()))
    if energy == 0:
        return None
    colour = (
        np.fft.irfft(
            (np.conj(np.fft.rfft(inside, axis=0)) * np.fft.rfft(outside, axis=0)).sum(
                axis=1
            ),
            steps,
        )
        / energy
    )
    grain = _grain_continuing(rgb, (x, y, radius), radii, angles, lively)
    return (colour + ROUND_GRAIN_WEIGHT * grain) / (1 + ROUND_GRAIN_WEIGHT)


def _grain_continuing(
    rgb: Plane,
    circle: tuple[float, float, float],
    radii: Plane,
    angles: Plane,
    lively: npt.NDArray[np.bool_],
) -> Plane:
    x, y, radius = circle
    steps = len(angles)
    xx, yy, xy = (_blurred(part, ROUND_GRAIN_SIGMA) for part in _structure(rgb))
    total = xx + yy
    field = ((xx - yy) + 2j * xy) / (total + float(np.median(total)) + 1e-9)
    xs = x + radii[:, None] * np.cos(angles)[None, :]
    ys = y + radii[:, None] * np.sin(angles)[None, :]
    rings = (_sample(field.real, xs, ys) + 1j * _sample(field.imag, xs, ys)) * np.exp(
        -2j * angles
    )[None, :]
    smoothing = np.exp(
        -0.5
        * (np.fft.fftfreq(steps) * steps * np.radians(ROUND_SMOOTHING_DEGREES)) ** 2
    )

    def band(side: npt.NDArray[np.bool_]) -> npt.NDArray[np.complex128]:
        if not side.any():
            return np.zeros(steps, dtype=np.complex128)
        distance = np.abs(radii - radius)
        distance = distance - distance[side].min()
        weights = np.where(
            side, np.exp(-distance / (ROUND_BAND_FALLOFF * radii[-1])), 0
        )
        grain = (rings * weights[:, None]).sum(axis=0) / float(weights.sum())
        return np.fft.fft(grain - grain.mean()) * smoothing

    inside = band(lively & (radii < radius))
    outside = band(lively & (radii > radius))
    return np.real(np.fft.ifft(np.conj(inside) * outside)) / steps


def round_part(png: bytes, box: PixelBox, limit: int) -> RoundPart:
    rgb = colour_plane(png)
    x, y, radius = _round_outline(rgb, box)
    profile = turns_continuing(rgb, x, y, radius)
    if profile is None:
        return RoundPart(x, y, radius, ())
    steps = len(profile)
    remaining = profile.copy()
    turns: list[Turn] = []
    while len(turns) < limit:
        step = int(np.argmax(remaining))
        if not np.isfinite(remaining[step]):
            break
        offset = _peak_offset(
            profile[(step - 1) % steps], profile[step], profile[(step + 1) % steps]
        )
        degrees = (step + offset) * 360 / steps
        turns.append(
            Turn(degrees - 360 if degrees > 180 else degrees, float(profile[step]))
        )
        for nearby in range(-ROUND_TURN_SEPARATION, ROUND_TURN_SEPARATION + 1):
            remaining[(step + nearby) % steps] = -np.inf
    return RoundPart(x, y, radius, tuple(turns), _lead(profile))


def _lead(profile: Plane) -> float:
    steps = len(profile)
    leader = int(np.argmax(profile))
    others = np.ones(steps, dtype=bool)
    others[
        [
            (leader + nearby) % steps
            for nearby in range(-ROUND_TURN_SEPARATION, ROUND_TURN_SEPARATION + 1)
        ]
    ] = False
    best = float(profile[leader])
    above_typical = best - float(np.median(profile))
    if not others.any() or above_typical <= 0:
        return 1.0
    return (best - float(profile[others].max())) / above_typical
