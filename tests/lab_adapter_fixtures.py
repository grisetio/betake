from __future__ import annotations

import json
from fnmatch import fnmatchcase
from pathlib import Path
from typing import Final

from betake.aria_roles import ARIA_ROLES, LABEL_CONTROL_ROLES, VALUE_CARRYING_ROLES
from betake.driver import DriverChildFrame, DriverRenderedText, DriverTextChunk
from betake.firefox_page import (
    CONNECTED_SOURCE,
    FRAME_ORIGIN_SOURCE,
    FRAME_READY_SECONDS,
    LIVE_SOURCE,
    OBSERVE_SOURCE,
    RENDERED_BODY_SOURCE,
    RENDERED_ELEMENT_SOURCE,
    REPLACEMENT_POLL_SECONDS,
    WAIT_POLL_SECONDS,
)
from betake.observation import DIALOG_ROLES, INTERACTIVE_ROLES, NAMED_REF_ROLES
from betake.output_bounds import normalize_rendered_text, render_page_text
from betake.page_activity import SETTLE_REQUEST_HOLD_SECONDS
from betake.page_scripts import (
    ATTRIBUTE_SCRIPT,
    BEHIND_DIALOG_SCRIPT,
    GEOMETRY_SCRIPT,
    INERT_SCAN_LIMIT,
    INERTNESS_SCRIPT,
    INPUT_TYPE_SCRIPT,
    LINK_URL_SCRIPT,
    NEAR_ANIMATIONS_SCRIPT,
    ROW_TEXT_SCAN_CHARS,
    ROW_TEXT_SCRIPT,
    SAME_ELEMENTS_SCRIPT,
    SETTLE_SCRIPT,
    VALUE_SCRIPT,
    VISIBILITY_SCRIPT,
)

FIXTURE_ROOT: Final = Path(__file__).resolve().parents[1] / "fixtures" / "lab-adapter"
REGENERATE: Final = "devenv shell -- uv run python -m tests.lab_adapter_fixtures"

SCRIPTS: Final = {
    "attribute": ATTRIBUTE_SCRIPT,
    "behind_dialog": BEHIND_DIALOG_SCRIPT,
    "connected": CONNECTED_SOURCE,
    "frame_origin": FRAME_ORIGIN_SOURCE,
    "geometry": GEOMETRY_SCRIPT,
    "inertness": INERTNESS_SCRIPT,
    "input_type": INPUT_TYPE_SCRIPT,
    "link_url": LINK_URL_SCRIPT,
    "live": LIVE_SOURCE,
    "near_animations": NEAR_ANIMATIONS_SCRIPT,
    "observe": OBSERVE_SOURCE,
    "rendered_body": RENDERED_BODY_SOURCE,
    "rendered_element": RENDERED_ELEMENT_SOURCE,
    "row_text": ROW_TEXT_SCRIPT,
    "same_elements": SAME_ELEMENTS_SCRIPT,
    "settle": SETTLE_SCRIPT,
    "value": VALUE_SCRIPT,
    "visibility": VISIBILITY_SCRIPT,
}

URL_GLOBS: Final = (
    ("https://lab.test/a", "https://lab.test/a"),
    ("https://lab.test/a", "https://lab.test/A"),
    ("*", ""),
    ("*", "https://lab.test/a\nb"),
    ("https://*.test/*", "https://lab.test/a/b"),
    ("https://*.test/*", "http://lab.test/a"),
    ("*/a?c", "https://lab.test/abc"),
    ("*/a?c", "https://lab.test/ac"),
    ("*/a?c", "https://lab.test/a\u00e9c"),
    ("*/[a-c]x", "https://lab.test/bx"),
    ("*/[a-c]x", "https://lab.test/dx"),
    ("*/[!a-c]x", "https://lab.test/dx"),
    ("*/[!a-c]x", "https://lab.test/bx"),
    ("*/[]]x", "https://lab.test/]x"),
    ("*/[!]]x", "https://lab.test/]x"),
    ("*/[!]]x", "https://lab.test/ax"),
    ("*/[a-]x", "https://lab.test/-x"),
    ("*/[c-a]x", "https://lab.test/bx"),
    ("*/[x", "https://lab.test/[x"),
    ("*/[x", "https://lab.test/x"),
    ("*/[^a]x", "https://lab.test/^x"),
    ("*/[^a]x", "https://lab.test/bx"),
    ("*/[\\a]x", "https://lab.test/\\x"),
    ("*/a[b-d-f]x", "https://lab.test/a-x"),
    ("*/a[b-d-f]x", "https://lab.test/aex"),
    ("*a*b*c", "aXbXbXc"),
    ("*a*b*c", "aXbXbX"),
    ("a**", "a"),
    ("?", ""),
    ("", ""),
    ("", "a"),
)

type RenderedPartSpec = str | None | RenderedSpec
type RenderedSpec = tuple[RenderedPartSpec, ...]

RENDERED_TEXTS: Final[tuple[RenderedSpec, ...]] = (
    (),
    ("one\r\ntwo\rthree\0",),
    ("before", None, "after"),
    ("before\n", ("inner",), "after"),
    ("a", ("b", ("c\n",), None), None, ("",), "z"),
    ("", ("\r",), "tail"),
)


def _rendered(parts: RenderedSpec) -> DriverRenderedText:
    return DriverRenderedText(
        tuple(
            DriverTextChunk(part)
            if isinstance(part, str)
            else DriverChildFrame(None if part is None else _rendered(part))
            for part in parts
        )
    )


def _plain(parts: RenderedSpec) -> list[object]:
    result: list[object] = []
    for part in parts:
        if part is None or isinstance(part, str):
            result.append(part)
        else:
            result.append({"frame": _plain(part)})
    return result


VALUES: Final = {
    "aria_roles": sorted(ARIA_ROLES),
    "dialog_roles": sorted(DIALOG_ROLES),
    "frame_ready_ms": round(FRAME_READY_SECONDS * 1000),
    "inert_scan_limit": INERT_SCAN_LIMIT,
    "interactive_roles": sorted(INTERACTIVE_ROLES),
    "label_control_roles": sorted(LABEL_CONTROL_ROLES),
    "named_ref_roles": sorted(NAMED_REF_ROLES),
    "rendered_texts": [
        {
            "parts": _plain(parts),
            "text": normalize_rendered_text(render_page_text(_rendered(parts))),
        }
        for parts in RENDERED_TEXTS
    ],
    "replacement_poll_ms": round(REPLACEMENT_POLL_SECONDS * 1000),
    "row_text_scan_chars": ROW_TEXT_SCAN_CHARS,
    "settle_request_hold_ms": round(SETTLE_REQUEST_HOLD_SECONDS * 1000),
    "url_globs": [
        {"glob": glob, "url": url, "matches": fnmatchcase(url, glob)}
        for glob, url in URL_GLOBS
    ],
    "value_carrying_roles": sorted(VALUE_CARRYING_ROLES),
    "wait_poll_ms": round(WAIT_POLL_SECONDS * 1000),
}


def fixtures() -> dict[str, str]:
    files = {f"scripts/{name}.js": source for name, source in SCRIPTS.items()}
    files["values.json"] = json.dumps(VALUES, indent=2, sort_keys=True) + "\n"
    return files


def write(root: Path = FIXTURE_ROOT) -> None:
    for relative, content in fixtures().items():
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")


if __name__ == "__main__":
    write()
