from __future__ import annotations

from dataclasses import dataclass

from benchmark.studio_fixtures import png_image

PRESS_PATH = "/press"
SWATCH_PATH = "/swatch"
PNG_CONTENT_TYPE = "image/png"
SWATCH_HEX = "#3a7d5c"


@dataclass(frozen=True)
class PressPhoto:
    path: str
    width: int
    height: int
    content: bytes


PRESS_PHOTOS = tuple(
    PressPhoto(
        f"{PRESS_PATH}/harbor-{width}.png",
        width,
        width * 5 // 8,
        png_image(width, width * 5 // 8, rgb),
    )
    for width, rgb in (
        (400, (200, 120, 60)),
        (800, (60, 120, 200)),
        (1600, (40, 150, 90)),
    )
)
LARGEST_PRESS_PHOTO = PRESS_PHOTOS[-1]


def press_page() -> str:
    small, medium, large = PRESS_PHOTOS
    return _document(
        "Press kit",
        "<h1>Press kit</h1><p>Photos may be used with credit to Harbor Atlas.</p>"
        "<picture>"
        f'<source type="{PNG_CONTENT_TYPE}" sizes="320px" '
        f'srcset="{medium.path} {medium.width}w, {large.path} {large.width}w">'
        f'<img src="{small.path}" srcset="{small.path} {small.width}w" '
        'sizes="320px" width="320" height="200" alt="Harbor at dawn">'
        "</picture>",
        "",
    )


SWATCH_SCRIPT = """
const canvas = document.getElementById('swatch');
const context = canvas.getContext('2d');
context.fillStyle = '__HEX__';
context.fillRect(0, 0, canvas.width, canvas.height);
"""


def swatch_page() -> str:
    return _document(
        "Paint sample",
        "<h1>Paint sample</h1><p>The sample below is drawn in the exact colour "
        "of this season's paint.</p>"
        '<figure><canvas id="swatch" width="240" height="160"></canvas>'
        "<figcaption>Harbor green</figcaption></figure>",
        SWATCH_SCRIPT.replace("__HEX__", SWATCH_HEX),
    )


def _document(title: str, body: str, script: str) -> str:
    return (
        '<!doctype html><html lang="en"><head><meta charset="utf-8">'
        f"<title>{title}</title><style>body{{font-family:sans-serif}}</style>"
        f"</head><body>{body}<script>{script}</script></body></html>"
    )
