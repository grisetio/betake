from __future__ import annotations

import json
import struct
from dataclasses import dataclass

CONFIGURATOR_PATH = "/configurator"
CONFIGURATOR_DATA_PATH = "/configurator/options.json"
EDITOR_PATH = "/editor"
GESTURE_PROMO_EDITOR_PATH = "/layout"
CHART_PATH = "/chart"
CHART_DATA_PATH = "/chart/data.json"
SIGNUPS_PATH = "/signups"
SIGNUPS_COUNTS_PATH = "/signups/counts.bin"
JSON_CONTENT_TYPE = "application/json"
BINARY_CONTENT_TYPE = "application/octet-stream"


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
TARGET_TRIM = "long-range"
TARGET_PAINT = "ember"


def configuration_total(trim_id: str, paint_id: str) -> int:
    trim = next(trim for trim in TRIMS if trim.id == trim_id)
    paint = next(paint for paint in PAINTS if paint.id == paint_id)
    return trim.price + paint.price


def dollars(amount: int) -> str:
    return f"${amount:,}"


TARGET_TOTAL = configuration_total(TARGET_TRIM, TARGET_PAINT)
EXTRA_PAINTS = tuple(paint for paint in PAINTS if paint.price)


@dataclass(frozen=True)
class Tile:
    id: str
    title: str


TILES = (
    Tile("about", "About me"),
    Tile("projects", "Projects"),
    Tile("writing", "Writing"),
    Tile("contact", "Contact"),
    Tile("github", "GitHub"),
    Tile("resume", "Resume"),
)
TILE_BACKGROUNDS = (
    ("paper", "Paper", "#f4efe6"),
    ("ocean", "Ocean", "#2a6f97"),
    ("sunset", "Sunset", "#e07a5f"),
    ("forest", "Forest", "#2d6a4f"),
)
TILE_SIZES = (("square", "Square"), ("wide", "Wide"))
EDITOR_PROMO_DELAY_MS = 1500

CHART_MONTHS = (
    ("January", 412),
    ("February", 538),
    ("March", 497),
    ("April", 873),
    ("May", 651),
    ("June", 590),
)
CHART_PEAK_MONTH, CHART_PEAK_VISITORS = max(CHART_MONTHS, key=lambda item: item[1])

SIGNUP_DAYS = (
    ("Monday", 318),
    ("Tuesday", 296),
    ("Wednesday", 341),
    ("Thursday", 274),
    ("Friday", 352),
    ("Saturday", 307),
    ("Sunday", 281),
)
SIGNUPS_LOWEST_DAY, SIGNUPS_LOWEST_COUNT = min(SIGNUP_DAYS, key=lambda item: item[1])


def configurator_data() -> str:
    return json.dumps(
        {
            "car": CAR_NAME,
            "trims": [vars(trim) for trim in TRIMS],
            "paints": [vars(paint) for paint in PAINTS],
            "default": {"trim": DEFAULT_TRIM, "paint": DEFAULT_PAINT},
        }
    )


def chart_data() -> str:
    return json.dumps(
        [{"month": month, "visitors": visitors} for month, visitors in CHART_MONTHS]
    )


def signup_counts() -> bytes:
    return struct.pack(f">{len(SIGNUP_DAYS)}H", *(count for _, count in SIGNUP_DAYS))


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


EDITOR_STYLE = """
body{font-family:sans-serif;margin:0}
.shell{display:flex;gap:1.5rem;padding:1.5rem}
.grid{display:grid;grid-template-columns:repeat(3,160px);grid-auto-rows:120px;gap:10px;
touch-action:none;user-select:none}
.tile{border-radius:10px;cursor:grab;display:flex;align-items:center;
justify-content:center;outline-offset:3px}
.tile.wide{grid-column:span 2}
.tile.selected{outline:3px solid #111}
.tile button{all:unset;font-size:1.1rem;color:#111;pointer-events:none}
.inspector{width:240px}
.promo{position:fixed;inset:0;background:rgba(0,0,0,.45);display:flex;
align-items:center;justify-content:center}
.promo[hidden]{display:none}
.promo>div{background:#fff;padding:1.5rem;border-radius:12px;width:320px}
"""

EDITOR_SCRIPT = """
const backgrounds = __BACKGROUNDS__;
const tiles = __TILES__;
const state = Object.fromEntries(tiles.map((tile) =>
  [tile.id, {background: 'paper', size: 'square'}]));
const grid = document.getElementById('grid');
const shell = document.getElementById('shell');
const inspector = document.getElementById('inspector');
const backgroundField = document.getElementById('tile-background');
let selected = null;
const paint = (element) => {
  const tileState = state[element.dataset.id];
  element.style.background = backgrounds[tileState.background];
  element.classList.toggle('wide', tileState.size === 'wide');
  element.classList.toggle('selected', element.dataset.id === selected);
};
const render = () => grid.querySelectorAll('.tile').forEach(paint);
const select = (id) => {
  selected = id;
  inspector.hidden = false;
  document.getElementById('selected-title').textContent =
    tiles.find((tile) => tile.id === id).title;
  backgroundField.value = state[id].background;
  document.querySelector(`input[name=tile-size][value=${state[id].size}]`)
    .checked = true;
  render();
};
for (const tile of tiles) {
  const element = document.createElement('div');
  element.className = 'tile';
  element.dataset.id = tile.id;
  const label = document.createElement('button');
  label.disabled = true;
  label.textContent = tile.title;
  element.append(label);
  grid.append(element);
}
let press = null;
grid.addEventListener('pointerdown', (event) => {
  const tile = event.target.closest('.tile');
  if (!tile) return;
  press = {tile, x: event.clientX, y: event.clientY, moved: false};
  tile.setPointerCapture(event.pointerId);
});
grid.addEventListener('pointermove', (event) => {
  if (press && Math.hypot(event.clientX - press.x, event.clientY - press.y) > 6) {
    press.moved = true;
    if (promoOnGesture && !promoShown) {
      press = null;
      openPromo();
    }
  }
});
grid.addEventListener('pointerup', (event) => {
  if (!press) return;
  const source = press.tile;
  if (!press.moved) {
    select(source.dataset.id);
  } else {
    const target = document.elementFromPoint(event.clientX, event.clientY)
      ?.closest('.tile');
    if (target && target !== source) {
      const order = [...grid.children];
      if (order.indexOf(source) < order.indexOf(target)) target.after(source);
      else target.before(source);
    }
  }
  press = null;
  render();
});
backgroundField.addEventListener('change', () => {
  state[selected].background = backgroundField.value;
  render();
});
document.querySelectorAll('input[name=tile-size]').forEach((radio) =>
  radio.addEventListener('change', () => {
    state[selected].size = radio.value;
    render();
  }));
document.getElementById('layout').addEventListener('submit', (event) => {
  const form = event.target;
  const add = (name, value) => {
    const input = document.createElement('input');
    input.type = 'hidden';
    input.name = name;
    input.value = value;
    form.append(input);
  };
  add('order', [...grid.children].map((tile) => tile.dataset.id).join(','));
  for (const tile of tiles) {
    add(`${tile.id}_background`, state[tile.id].background);
    add(`${tile.id}_size`, state[tile.id].size);
  }
});
const promoOnGesture = __PROMO_ON_GESTURE__;
let promoShown = false;
const openPromo = () => {
  promoShown = true;
  const promo = document.getElementById('promo');
  promo.hidden = false;
  shell.inert = true;
  document.getElementById('promo-close').addEventListener('click', () => {
    promo.hidden = true;
    shell.inert = false;
  });
};
if (!promoOnGesture) setTimeout(openPromo, __PROMO_DELAY__);
render();
"""


def editor_page(
    path: str = EDITOR_PATH, *, promo_on_gesture: bool = False
) -> str:
    backgrounds = "".join(
        f'<option value="{value}">{label}</option>'
        for value, label, _ in TILE_BACKGROUNDS
    )
    sizes = "".join(
        f'<label><input type="radio" name="tile-size" value="{value}"> {label}</label>'
        for value, label in TILE_SIZES
    )
    body = (
        '<div id="shell" class="shell"><main><h1>Your portfolio</h1>'
        '<div id="grid" class="grid"></div>'
        f'<form id="layout" action="{path}" method="post">'
        '<p><button type="submit">Save layout</button></p></form></main>'
        '<aside id="inspector" class="inspector" hidden><h2>Tile</h2>'
        '<p id="selected-title"></p>'
        '<p><label for="tile-background">Background</label>'
        f'<select id="tile-background">{backgrounds}</select></p>'
        f"<fieldset><legend>Size</legend>{sizes}</fieldset></aside></div>"
        '<div id="promo" class="promo" hidden><div role="dialog" aria-modal="true" '
        'aria-labelledby="promo-title"><h2 id="promo-title">Join our community</h2>'
        "<p>Get help from the team and vote on the next widgets.</p>"
        '<button id="promo-close" type="button">Close</button></div></div>'
    )
    script = (
        EDITOR_SCRIPT.replace(
            "__BACKGROUNDS__",
            json.dumps({value: hex for value, _, hex in TILE_BACKGROUNDS}),
        )
        .replace("__TILES__", json.dumps([vars(tile) for tile in TILES]))
        .replace("__PROMO_DELAY__", str(EDITOR_PROMO_DELAY_MS))
        .replace("__PROMO_ON_GESTURE__", json.dumps(promo_on_gesture))
    )
    return _document("Portfolio editor", EDITOR_STYLE, body, script)


CHART_SCRIPT = """
const canvas = document.getElementById('chart');
const context = canvas.getContext('2d');
fetch('__DATA_PATH__').then((response) => response.json()).then((rows) => {
  const peak = Math.max(...rows.map((row) => row.visitors));
  const barWidth = 60;
  context.font = '14px sans-serif';
  context.textAlign = 'center';
  rows.forEach((row, index) => {
    const height = Math.round((row.visitors / peak) * 220);
    const x = 40 + index * (barWidth + 20);
    context.fillStyle = '#4a7bd0';
    context.fillRect(x, 260 - height, barWidth, height);
    context.fillStyle = '#111';
    context.fillText(String(row.visitors), x + barWidth / 2, 252 - height);
    context.fillText(row.month.slice(0, 3), x + barWidth / 2, 280);
  });
});
"""


def chart_page() -> str:
    body = (
        "<h1>Site traffic</h1><p>Monthly visitors for the first half of the year.</p>"
        '<canvas id="chart" width="520" height="300" '
        'aria-label="Monthly visitors chart"></canvas>'
    )
    script = CHART_SCRIPT.replace("__DATA_PATH__", CHART_DATA_PATH)
    return _document("Site traffic", "body{font-family:sans-serif}", body, script)


SIGNUPS_SCRIPT = """
const canvas = document.getElementById('signups');
const context = canvas.getContext('2d');
const days = __DAYS__;
fetch('__COUNTS_PATH__').then((response) => response.arrayBuffer()).then((buffer) => {
  const view = new DataView(buffer);
  const counts = days.map((_, index) => view.getUint16(index * 2));
  const peak = Math.max(...counts);
  const barWidth = 48;
  context.font = '14px sans-serif';
  context.textAlign = 'center';
  counts.forEach((count, index) => {
    const height = Math.round((count / peak) * 220);
    const x = 30 + index * (barWidth + 16);
    context.fillStyle = '#2f9e77';
    context.fillRect(x, 260 - height, barWidth, height);
    context.fillStyle = '#111';
    context.fillText(String(count), x + barWidth / 2, 252 - height);
    context.fillText(days[index], x + barWidth / 2, 280);
  });
});
"""


def signups_page() -> str:
    body = (
        "<h1>Newsletter sign-ups</h1><p>Sign-ups for each day of last week.</p>"
        '<canvas id="signups" width="490" height="300" '
        'aria-label="Daily sign-ups chart"></canvas>'
    )
    script = SIGNUPS_SCRIPT.replace(
        "__DAYS__", json.dumps([day[:3] for day, _ in SIGNUP_DAYS])
    ).replace("__COUNTS_PATH__", SIGNUPS_COUNTS_PATH)
    return _document(
        "Newsletter sign-ups", "body{font-family:sans-serif}", body, script
    )


def _document(title: str, style: str, body: str, script: str) -> str:
    return (
        '<!doctype html><html lang="en"><head><meta charset="utf-8">'
        f"<title>{title}</title><style>{style}</style></head>"
        f"<body>{body}<script>{script}</script></body></html>"
    )
