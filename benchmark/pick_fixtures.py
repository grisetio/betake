from __future__ import annotations

import os
import random
from dataclasses import dataclass
from html import escape

PALETTE_PATH = "/palette"
TOOLBAR_PATH = "/toolbar"
FORMAT_BAR_PATH = "/format-bar"
PICK_FIELD = "pick"
PICKS_FIELD = "picks"
LAYOUT_SEED_ENV = "LIVE_WEB_BENCHMARK_LAYOUT_SEED"
DEFAULT_LAYOUT_SEED = 103
LAYOUT_SEED = int(os.environ.get(LAYOUT_SEED_ENV, DEFAULT_LAYOUT_SEED))


@dataclass(frozen=True)
class Choice:
    id: str
    name: str
    face: str


def _shuffled(entries: tuple[tuple[str, str], ...], prefix: str) -> tuple[Choice, ...]:
    order = list(entries)
    random.Random(f"{LAYOUT_SEED}-{prefix}").shuffle(order)
    return tuple(
        Choice(f"{prefix}{index:02d}", name, face)
        for index, (name, face) in enumerate(order, start=1)
    )


SWATCHES = _shuffled(
    (
        ("red", "#e53935"),
        ("crimson", "#b0173a"),
        ("scarlet", "#ff3d1f"),
        ("orange", "#fb8c00"),
        ("amber", "#ffb300"),
        ("yellow", "#fdd835"),
        ("lime", "#b5cc18"),
        ("green", "#43a047"),
        ("teal", "#00897b"),
        ("turquoise", "#2ad4c4"),
        ("cyan", "#00bcd4"),
        ("sky", "#4fc3f7"),
        ("blue", "#1e88e5"),
        ("navy", "#1a237e"),
        ("indigo", "#3949ab"),
        ("violet", "#8e44ec"),
        ("purple", "#6a1b9a"),
        ("magenta", "#e000e0"),
        ("pink", "#f48fb1"),
        ("hot pink", "#ff3fa4"),
        ("brown", "#6d4c41"),
        ("grey", "#9e9e9e"),
        ("black", "#212121"),
        ("white", "#fafafa"),
    ),
    "s",
)

ICONS = _shuffled(
    (
        (
            "lock",
            '<rect x="5" y="11" width="14" height="9"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/>',
        ),
        (
            "unlock",
            '<rect x="5" y="11" width="14" height="9"/><path d="M8 11V7a4 4 0 0 1 7.5-2"/>',
        ),
        ("trash", '<path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13"/>'),
        (
            "star",
            '<path d="M12 3l3 6 6 .5-4.5 4.5L18 21l-6-3.5L6 21l1.5-7L3 9.5 9 9z"/>',
        ),
        ("bell", '<path d="M6 16v-5a6 6 0 0 1 12 0v5l2 2H4zM10 20a2 2 0 0 0 4 0"/>'),
        (
            "heart",
            '<path d="M12 20s-7-4.5-7-10a4 4 0 0 1 7-2.5A4 4 0 0 1 19 10c0 5.5-7 10-7 10z"/>',
        ),
        ("home", '<path d="M3 11l9-8 9 8M5 10v10h14V10"/>'),
        ("search", '<circle cx="10" cy="10" r="6"/><path d="M15 15l6 6"/>'),
        ("plus", '<path d="M12 5v14M5 12h14"/>'),
        ("minus", '<path d="M5 12h14"/>'),
        ("check", '<path d="M5 12l5 5 9-10"/>'),
        ("cross", '<path d="M6 6l12 12M18 6L6 18"/>'),
    ),
    "t",
)

FORMATS = _shuffled(
    (
        ("Bold", "B"),
        ("Italic", "I"),
        ("Underline", "U"),
        ("Strikethrough", "S"),
        ("Superscript", "x²"),
        ("Subscript", "x₂"),
        ("Inline code", "&lt;&gt;"),
        ("Link", "🔗"),
        ("Quote", "❝"),
        ("Bulleted list", "•"),
        ("Numbered list", "1."),
        ("Align left", "⇤"),
        ("Align centre", "↔"),
        ("Align right", "⇥"),
        ("Undo", "↶"),
        ("Redo", "↷"),
    ),
    "f",
)

PALETTE_TARGET = next(choice.id for choice in SWATCHES if choice.name == "magenta")
TOOLBAR_TARGET = next(choice.id for choice in ICONS if choice.name == "lock")
FORMAT_BAR_TARGET = next(
    choice.id for choice in FORMATS if choice.name == "Strikethrough"
)
PICK_TARGETS = {
    PALETTE_PATH: PALETTE_TARGET,
    TOOLBAR_PATH: TOOLBAR_TARGET,
    FORMAT_BAR_PATH: FORMAT_BAR_TARGET,
}

PICK_STYLE = """
body{font-family:sans-serif;margin:2rem}
.choices{display:flex;flex-wrap:wrap;gap:4px;max-width:340px;margin:1rem 0}
.choice{cursor:pointer;display:flex;align-items:center;justify-content:center}
.choice.chosen{outline:2px solid #111;outline-offset:1px}
.swatch{width:22px;height:22px;border-radius:4px}
.icon{width:26px;height:26px;background:#f3f3f3;border-radius:4px}
.icon svg{width:18px;height:18px;fill:none;stroke:#222;stroke-width:2}
.format{all:unset;width:22px;height:22px;font-size:13px;text-align:center;
background:#f3f3f3;border-radius:3px;cursor:pointer}
"""

PICK_SCRIPT = """
const form = document.getElementById('choose');
for (const choice of form.querySelectorAll('.choice')) {
  choice.addEventListener('click', () => {
    form.querySelectorAll('.choice').forEach((other) =>
      other.classList.toggle('chosen', other === choice));
    form.elements.pick.value = choice.dataset.id;
    const picks = form.elements.picks;
    picks.value = picks.value ? `${picks.value},${choice.dataset.id}` : choice.dataset.id;
  });
}
"""


def _pick_page(title: str, path: str, prompt: str, choices: str) -> str:
    return (
        '<!doctype html><html lang="en"><head><meta charset="utf-8">'
        f"<title>{title}</title><style>{PICK_STYLE}</style></head><body>"
        f'<h1>{title}</h1><p>{prompt}</p><form id="choose" action="{path}" '
        f'method="post"><div class="choices">{choices}</div>'
        f'<input type="hidden" name="{PICK_FIELD}">'
        f'<input type="hidden" name="{PICKS_FIELD}">'
        '<button type="submit">Save</button></form>'
        f"<script>{PICK_SCRIPT}</script></body></html>"
    )


def palette_page() -> str:
    swatches = "".join(
        f'<div class="choice swatch" data-id="{choice.id}" '
        f'style="background:{choice.face}"></div>'
        for choice in SWATCHES
    )
    return _pick_page("Theme colour", PALETTE_PATH, "Pick an accent colour.", swatches)


def toolbar_page() -> str:
    icons = "".join(
        f'<div class="choice icon" data-id="{choice.id}">'
        f'<svg viewBox="0 0 24 24" aria-hidden="true">{choice.face}</svg></div>'
        for choice in ICONS
    )
    return _pick_page(
        "Board tools", TOOLBAR_PATH, "Choose a tool for the board.", icons
    )


def format_bar_page() -> str:
    buttons = "".join(
        f'<button type="button" class="choice format" data-id="{choice.id}" '
        f'aria-label="{escape(choice.name)}">{choice.face}</button>'
        for choice in FORMATS
    )
    return _pick_page(
        "Note formatting", FORMAT_BAR_PATH, "Format the selected note.", buttons
    )


def wrong_picks(path: str, picks: str) -> int:
    target = PICK_TARGETS[path]
    return sum(1 for pick in picks.split(",") if pick and pick != target)
