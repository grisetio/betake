from __future__ import annotations

from collections.abc import Sequence
from dataclasses import dataclass
from io import BytesIO

from .driver import PAGE_ORIGIN, DriverBox, DriverPoint, DriverView

PINNED_PILLOW_VERSION = "13.0.0"
MARK_OUTLINE = (230, 0, 126)
MARK_TAG = (255, 214, 0)
MARK_TEXT = (0, 0, 0)
MARK_FONT_SIZE = 13
MARK_PADDING = 2


@dataclass(frozen=True)
class ImageRef:
    ref: str
    role: str
    name: str | None
    box: DriverBox


@dataclass(frozen=True)
class MarkedImage:
    png: bytes
    width: int
    height: int
    origin: DriverPoint = PAGE_ORIGIN
    page_pixels_per_pixel: float = 1.0
    scroll: DriverPoint = PAGE_ORIGIN
    boxes: tuple[DriverBox | None, ...] = ()
    refs: tuple[ImageRef, ...] = ()


def mark_view(
    view: DriverView,
    labels: Sequence[str | None],
    *,
    max_edge: int,
    max_zoom: float = 1.0,
    zoom_edge: int | None = None,
    draw_marks: bool = True,
) -> MarkedImage:
    from PIL import Image, ImageDraw, ImageFont

    if len(labels) != len(view.marks):
        raise ValueError("every mark needs a label slot")
    image = Image.open(BytesIO(view.png)).convert("RGB")
    long_edge = max(image.width, image.height)
    enlarged = min(max_zoom, (max_edge if zoom_edge is None else zoom_edge) / long_edge)
    scale = min(max_edge / long_edge, max(1.0, enlarged))
    if scale != 1.0:
        image = image.resize(
            (max(1, round(image.width * scale)), max(1, round(image.height * scale))),
            Image.Resampling.LANCZOS,
        )
    x_scale = image.width / view.width
    y_scale = image.height / view.height
    draw = ImageDraw.Draw(image)
    font = ImageFont.load_default(size=MARK_FONT_SIZE)
    placed: list[tuple[float, float, float, float]] = []
    boxes: list[DriverBox | None] = []
    for box, label in zip(view.marks, labels, strict=True):
        if box is None:
            boxes.append(None)
            continue
        left = box.x * x_scale
        top = box.y * y_scale
        right = (box.x + box.width) * x_scale
        bottom = (box.y + box.height) * y_scale
        boxes.append(DriverBox(left, top, right - left, bottom - top))
        if label is None or not draw_marks:
            continue
        draw.rectangle((left, top, right, bottom), outline=MARK_OUTLINE, width=2)
        text_left, text_top, text_right, text_bottom = draw.textbbox(
            (0, 0), label, font=font
        )
        tag_width = text_right - text_left + 2 * MARK_PADDING
        tag_height = text_bottom - text_top + 2 * MARK_PADDING
        tag = _tag_position(
            DriverBox(left, top, right - left, bottom - top),
            tag_width,
            tag_height,
            image.width,
            image.height,
            placed,
        )
        placed.append(tag)
        draw.rectangle(tag, fill=MARK_TAG, outline=MARK_OUTLINE)
        draw.text(
            (tag[0] + MARK_PADDING - text_left, tag[1] + MARK_PADDING - text_top),
            label,
            fill=MARK_TEXT,
            font=font,
        )
    output = BytesIO()
    image.save(output, format="PNG", optimize=True)
    return MarkedImage(
        output.getvalue(),
        image.width,
        image.height,
        view.origin,
        view.width / image.width,
        view.scroll,
        tuple(boxes),
    )


def _tag_position(
    box: DriverBox,
    width: float,
    height: float,
    image_width: int,
    image_height: int,
    placed: Sequence[tuple[float, float, float, float]],
) -> tuple[float, float, float, float]:
    candidates = (
        (box.x, box.y - height),
        (box.x, box.y),
        (box.x + box.width - width, box.y),
        (box.x, box.y + box.height - height),
        (box.x + box.width, box.y),
    )
    fitted = [
        (
            min(max(x, 0.0), max(image_width - width, 0.0)),
            min(max(y, 0.0), max(image_height - height, 0.0)),
        )
        for x, y in candidates
    ]
    for x, y in fitted:
        tag = (x, y, x + width, y + height)
        if not any(_overlaps(tag, other) for other in placed):
            return tag
    x, y = fitted[0]
    return (x, y, x + width, y + height)


def _overlaps(
    first: tuple[float, float, float, float], second: tuple[float, float, float, float]
) -> bool:
    return (
        first[0] < second[2]
        and second[0] < first[2]
        and first[1] < second[3]
        and second[1] < first[3]
    )
