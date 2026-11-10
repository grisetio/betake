from __future__ import annotations

from dataclasses import dataclass
from io import BytesIO

from .driver import PAGE_ORIGIN, DriverBox, DriverPoint, DriverView

PINNED_PILLOW_VERSION = "13.0.0"
PINNED_NUMPY_VERSION = "2.5.3"
MEASURE_MIN_SIDE = 8


@dataclass(frozen=True)
class PixelBox:
    x: int
    y: int
    width: int
    height: int


@dataclass(frozen=True)
class Match:
    box: PixelBox
    score: float


@dataclass(frozen=True)
class LooseMatch:
    box: PixelBox
    score: float
    standout: float
    degrees: float
    scale: float


@dataclass(frozen=True)
class Turn:
    degrees: float
    score: float


@dataclass(frozen=True)
class RoundPart:
    x: float
    y: float
    radius: float
    turns: tuple[Turn, ...]
    lead: float = 0.0


@dataclass(frozen=True)
class Change:
    dx: float
    dy: float
    shift_score: float
    degrees: float
    turn_score: float


@dataclass(frozen=True)
class ImageRef:
    ref: str
    role: str
    name: str | None
    box: DriverBox


@dataclass(frozen=True)
class LookImage:
    png: bytes
    width: int
    height: int
    origin: DriverPoint = PAGE_ORIGIN
    page_pixels_per_pixel: float = 1.0
    scroll: DriverPoint = PAGE_ORIGIN
    boxes: tuple[DriverBox | None, ...] = ()
    refs: tuple[ImageRef, ...] = ()


def look_zoom(
    width: float,
    height: float,
    *,
    max_edge: int,
    max_zoom: float = 1.0,
    zoom_edge: int | None = None,
) -> float:
    page_edge = max(width, height)
    enlarged = min(max_zoom, (max_edge if zoom_edge is None else zoom_edge) / page_edge)
    return min(max_edge / page_edge, max(1.0, enlarged))


def scale_view(
    view: DriverView,
    *,
    max_edge: int,
    max_zoom: float = 1.0,
    zoom_edge: int | None = None,
) -> LookImage:
    from PIL import Image

    image = Image.open(BytesIO(view.png)).convert("RGB")
    long_edge = max(image.width, image.height)
    page_edge = max(view.width, view.height)
    scale = look_zoom(
        view.width,
        view.height,
        max_edge=max_edge,
        max_zoom=max_zoom,
        zoom_edge=zoom_edge,
    ) * (page_edge / long_edge)
    if scale != 1.0:
        image = image.resize(
            (max(1, round(image.width * scale)), max(1, round(image.height * scale))),
            Image.Resampling.LANCZOS,
        )
    x_scale = image.width / view.width
    y_scale = image.height / view.height
    boxes = tuple(
        None
        if box is None
        else DriverBox(
            box.x * x_scale,
            box.y * y_scale,
            box.width * x_scale,
            box.height * y_scale,
        )
        for box in view.marks
    )
    output = BytesIO()
    image.save(output, format="PNG", optimize=True)
    return LookImage(
        output.getvalue(),
        image.width,
        image.height,
        view.origin,
        view.width / image.width,
        view.scroll,
        boxes,
    )
