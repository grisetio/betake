from __future__ import annotations

import random
from dataclasses import dataclass
from html import escape

FORMAT_BAR_PATH = "/format-bar"
PICK_FIELD = "pick"
PICKS_FIELD = "picks"
LAYOUT_SEED = 103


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

FORMAT_BAR_TARGET = next(
    choice.id for choice in FORMATS if choice.name == "Strikethrough"
)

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


def format_bar_page() -> str:
    buttons = "".join(
        f'<button type="button" class="choice format" data-id="{choice.id}" '
        f'aria-label="{escape(choice.name)}">{choice.face}</button>'
        for choice in FORMATS
    )
    return _pick_page(
        "Note formatting", FORMAT_BAR_PATH, "Format the selected note.", buttons
    )
