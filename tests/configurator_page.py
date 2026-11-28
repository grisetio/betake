from __future__ import annotations

import json
from dataclasses import dataclass

CONFIGURATOR_PATH = "/configurator"
CONFIGURATOR_DATA_PATH = "/configurator/options.json"
JSON_CONTENT_TYPE = "application/json"


@dataclass(frozen=True)
class Trim:
    id: str
    name: str
    price: int


@dataclass(frozen=True)
class Paint:
    id: str
    name: str
    hex: str
    price: int


CAR_NAME = "Atlas GT"
TRIMS = (
    Trim("standard", "Standard Range", 41900),
    Trim("long-range", "Long Range", 48900),
    Trim("performance", "Performance", 56900),
)
PAINTS = (
    Paint("graphite", "Graphite Grey", "#3b3f45", 0),
    Paint("glacier", "Glacier White", "#e8eef2", 0),
    Paint("ember", "Ember Red", "#c0262d", 1500),
    Paint("moss", "Moss Green", "#3f7a34", 1500),
    Paint("cobalt", "Cobalt Blue", "#1f4fb8", 1500),
)
DEFAULT_TRIM = "standard"
DEFAULT_PAINT = "moss"


def configuration_total(trim_id: str, paint_id: str) -> int:
    trim = next(trim for trim in TRIMS if trim.id == trim_id)
    paint = next(paint for paint in PAINTS if paint.id == paint_id)
    return trim.price + paint.price


EXTRA_PAINTS = tuple(paint for paint in PAINTS if paint.price)


def configurator_data() -> str:
    return json.dumps(
        {
            "car": CAR_NAME,
            "trims": [vars(trim) for trim in TRIMS],
            "paints": [vars(paint) for paint in PAINTS],
            "default": {"trim": DEFAULT_TRIM, "paint": DEFAULT_PAINT},
        }
    )


CONFIGURATOR_STYLE = """
body{font-family:sans-serif;max-width:860px;margin:2rem auto}
.layout{display:flex;gap:2rem}
.trim{border:2px solid #ccc;border-radius:8px;padding:.8rem;margin:.5rem 0;cursor:pointer}
.trim.chosen{border-color:#111}
.trim input{display:none}
.swatches{display:flex;gap:.6rem}
.swatch{width:36px;height:36px;border-radius:50%;cursor:pointer;border:3px solid #fff;
box-shadow:0 0 0 1px #999}
.swatch.chosen{box-shadow:0 0 0 3px #111}
"""

CONFIGURATOR_SCRIPT = """
const form = document.getElementById('build');
const paintInput = document.getElementById('paint');
const total = document.getElementById('total');
const preview = document.getElementById('preview');
let options;
const draw = () => {
  const paint = options.paints.find((item) => item.id === paintInput.value);
  const context = preview.getContext('2d');
  context.clearRect(0, 0, preview.width, preview.height);
  context.fillStyle = paint.hex;
  context.beginPath();
  context.moveTo(30, 120);
  context.lineTo(70, 70);
  context.lineTo(190, 60);
  context.lineTo(250, 95);
  context.lineTo(290, 105);
  context.lineTo(290, 140);
  context.lineTo(30, 140);
  context.closePath();
  context.fill();
  context.fillStyle = '#222';
  for (const x of [85, 235]) {
    context.beginPath();
    context.arc(x, 140, 22, 0, Math.PI * 2);
    context.fill();
  }
};
const update = () => {
  const trimId = form.querySelector('input[name=trim]:checked').value;
  const trim = options.trims.find((item) => item.id === trimId);
  const paint = options.paints.find((item) => item.id === paintInput.value);
  total.textContent = '$' + (trim.price + paint.price).toLocaleString('en-US');
  document.querySelectorAll('.trim').forEach((card) =>
    card.classList.toggle('chosen', card.dataset.trim === trimId));
  document.querySelectorAll('.swatch').forEach((swatch) =>
    swatch.classList.toggle('chosen', swatch.dataset.paint === paintInput.value));
  draw();
};
fetch('__DATA_PATH__').then((response) => response.json()).then((data) => {
  options = data;
  document.querySelectorAll('.trim').forEach((card) => {
    const trim = options.trims.find((item) => item.id === card.dataset.trim);
    card.querySelector('.price').textContent =
      '$' + trim.price.toLocaleString('en-US');
    card.addEventListener('click', () => {
      card.querySelector('input').checked = true;
      update();
    });
  });
  const swatches = document.getElementById('swatches');
  for (const paint of options.paints) {
    const swatch = document.createElement('div');
    swatch.className = 'swatch';
    swatch.dataset.paint = paint.id;
    swatch.style.background = paint.hex;
    swatch.addEventListener('click', () => {
      paintInput.value = paint.id;
      update();
    });
    swatches.append(swatch);
  }
  paintInput.value = options.default.paint;
  form.querySelector(`input[value="${options.default.trim}"]`).checked = true;
  update();
});
"""


def configurator_page() -> str:
    trims = "".join(
        f'<div class="trim" data-trim="{trim.id}">'
        f'<input type="radio" name="trim" value="{trim.id}">'
        f'<strong>{trim.name}</strong><div class="price"></div></div>'
        for trim in TRIMS
    )
    body = (
        f"<h1>Build your {CAR_NAME}</h1>"
        f'<form id="build" action="{CONFIGURATOR_PATH}" method="post">'
        '<div class="layout"><div>'
        '<canvas id="preview" width="320" height="180"></canvas>'
        '<p>Total <span id="total"></span></p></div><div>'
        f"<h2>Trim</h2>{trims}"
        '<h2>Paint</h2><div class="swatches" id="swatches"></div>'
        '<input type="hidden" id="paint" name="paint">'
        '<p><button type="submit">Reserve</button></p>'
        "</div></div></form>"
    )
    script = CONFIGURATOR_SCRIPT.replace("__DATA_PATH__", CONFIGURATOR_DATA_PATH)
    return _document(f"{CAR_NAME} configurator", CONFIGURATOR_STYLE, body, script)


def _document(title: str, style: str, body: str, script: str) -> str:
    return (
        '<!doctype html><html lang="en"><head><meta charset="utf-8">'
        f"<title>{title}</title><style>{style}</style></head>"
        f"<body>{body}<script>{script}</script></body></html>"
    )
