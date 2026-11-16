from __future__ import annotations

import json
import math
import re
from typing import Final

from .deadlines import DeadlineClock, engine_timeout_ms
from .driver import DriverControlMark, SemanticDriver
from .observation import (
    DescribedElement,
    ObservationEngine,
    ObservationEngineError,
    is_interactive_role,
    may_show_media,
)
from .output_bounds import normalize_rendered_text, render_page_text, rendered_controls
from .page_content import page_text, quiet_ms, shows_main_text
from .page_scripts import MAIN_TEXT_NODE_LIMIT, MAIN_TEXT_SCRIPT
from .page_text import PageText
from .protocol import ProtocolError
from .reference import command_invocation
from .registry import (
    MAIN_TEXT_DEADLINE_RESERVE_MS,
    MAIN_TEXT_IDLE_MS,
    MAIN_TEXT_WAIT_MS,
    READ_REF_LIMIT,
)

FIELD_ROLES: Final[frozenset[str]] = frozenset(
    {
        "checkbox",
        "combobox",
        "listbox",
        "radio",
        "searchbox",
        "slider",
        "spinbutton",
        "switch",
        "textbox",
    }
)
MARKED_STATES: Final[dict[str, str]] = {
    "checked": "checked",
    "checked=mixed": "mixed",
    "disabled": "disabled",
}
MAIN_TEXT_RETRY_SECONDS: Final[float] = 0.1
MAIN_TEXT_PROBE_MS: Final[int] = 150
MAIN_TEXT_SLICE_MS: Final[int] = 250


async def shown_page_text(
    driver: SemanticDriver, tab_id: str, text: str
) -> PageText | None:
    if not text.strip():
        return PageText.EMPTY
    try:
        measured = await _measure_main_text(driver, tab_id, 0)
    except ProtocolError:
        return None
    return page_text(text, measured)


async def main_text_arrived(
    driver: SemanticDriver, tab_id: str, clock: DeadlineClock
) -> bool:
    budget_ms = min(
        MAIN_TEXT_WAIT_MS, engine_timeout_ms() - MAIN_TEXT_DEADLINE_RESERVE_MS
    )
    if budget_ms <= 0:
        return False
    deadline = clock.time() + budget_ms / 1000
    active_at = -math.inf
    wait_ms = min(MAIN_TEXT_PROBE_MS, budget_ms)
    while True:
        measured: object = None
        try:
            measured = await _measure_main_text(driver, tab_id, wait_ms)
        except ProtocolError:
            active_at = clock.time()
            await clock.sleep_until(
                min(deadline, clock.time() + MAIN_TEXT_RETRY_SECONDS)
            )
        if shows_main_text(measured):
            return True
        now = clock.time()
        quiet = quiet_ms(measured)
        if quiet is not None:
            active_at = max(active_at, now - quiet / 1000)
        if driver.requests_in_flight(tab_id, started_within_ms=MAIN_TEXT_WAIT_MS):
            active_at = now
        wait_s = min(
            deadline - now,
            active_at + MAIN_TEXT_IDLE_MS / 1000 - now,
            MAIN_TEXT_SLICE_MS / 1000,
        )
        if wait_s < 1 / 1000:
            return False
        wait_ms = math.floor(wait_s * 1000)


async def _measure_main_text(
    driver: SemanticDriver, tab_id: str, wait_ms: int
) -> object:
    return await driver.run_page_script(
        tab_id, MAIN_TEXT_SCRIPT, {"limit": MAIN_TEXT_NODE_LIMIT, "waitMs": wait_ms}
    )


async def read_text(
    driver: SemanticDriver,
    observations: ObservationEngine,
    workspace_id: str,
    tab_id: str,
    *,
    target: object | None = None,
) -> str:
    try:
        survey = await observations.survey(workspace_id, tab_id, target=target)
    except ObservationEngineError:
        survey = None
    candidates = (
        ()
        if survey is None
        else tuple(element for element in survey.elements if element.target is not None)
    )
    controls = tuple(
        element
        for element in candidates
        if is_interactive_role(element.descriptor.role)
    )
    media = tuple(
        element
        for element in candidates
        if may_show_media(element.descriptor.role, element.descriptor.name)
    )
    if survey is None or not (controls or media):
        plain = await driver.read_rendered_text(tab_id, target=target)
        return normalize_rendered_text(render_page_text(plain))
    rendered = await driver.read_rendered_text(
        tab_id,
        target=target,
        controls=[element.target for element in controls],
        media=[element.target for element in media],
    )
    by_target = {id(element.target): element for element in (*controls, *media)}
    media_targets = {id(element.target) for element in media}
    marked = rendered_controls(rendered)
    marked_controls = [item for item in marked if id(item) not in media_targets]
    marked_media = [item for item in marked if id(item) in media_targets]
    kept_controls = marked_controls[:READ_REF_LIMIT]
    kept_media = marked_media[: READ_REF_LIMIT - len(kept_controls)]
    kept = {id(item) for item in (*kept_controls, *kept_media)}
    shown = [by_target[id(item)] for item in marked if id(item) in kept]
    refs = observations.attach(
        workspace_id,
        tab_id,
        survey.token,
        shown,
        await observations.held_refs(
            workspace_id, tab_id, [element.target for element in shown]
        ),
    )
    attached = {
        id(element.target): (ref, element)
        for ref, element in zip(refs, shown, strict=True)
        if ref is not None
    }

    def marker(control: DriverControlMark, before: str, after: str) -> str | None:
        found = attached.get(id(control.target))
        if found is None:
            return None
        if id(control.target) in media_targets:
            return _media_marker(*found, control, before, after)
        return _marker(*found, control, before, after)

    text = normalize_rendered_text(render_page_text(rendered, marker))
    notices = [
        f"[{hidden} more {kind} unmarked: {invocation}]"
        for hidden, kind, invocation in (
            (
                len(marked_controls) - len(kept_controls),
                "controls",
                command_invocation("page.snapshot", ("interactive",)),
            ),
            (
                len(marked_media) - len(kept_media),
                "media",
                command_invocation("page.snapshot"),
            ),
        )
        if hidden
    ]
    return "\n".join([text, *notices] if text else notices)


def _media_marker(
    ref: str,
    element: DescribedElement,
    control: DriverControlMark,
    before: str,
    after: str,
) -> str:
    name = _flat(element.descriptor.name or "")
    if _mentions(control.shown_text or "", name) or _shows(before, after, name):
        return f"[{ref}]"
    return f"{name} [{ref}]"


def _marker(
    ref: str,
    element: DescribedElement,
    control: DriverControlMark,
    before: str,
    after: str,
) -> str:
    role = element.descriptor.role
    words = [ref, role] if role in FIELD_ROLES else [ref]
    name = _flat(element.descriptor.name or "")
    placeholder = _flat(control.placeholder or "")
    if placeholder and (not name or name.casefold() == placeholder.casefold()):
        if not _shows(before, after, placeholder):
            words.append(f"placeholder {_quoted(placeholder)}")
    elif name and not _shows(before, after, name):
        words.append(_quoted(name))
    if control.value is not None:
        words.append(f"value {_quoted(control.value)}" if control.value else "empty")
    words.extend(
        MARKED_STATES[state] for state in element.states if state in MARKED_STATES
    )
    return f"[{' '.join(words)}]"


def _flat(text: str) -> str:
    return " ".join(text.split())


def _shows(before: str, after: str, name: str) -> bool:
    lines = [*before.split("\n")[-2:], after.split("\n")[0]]
    return _mentions(" ".join(lines), name)


def _mentions(text: str, name: str) -> bool:
    pattern = rf"(?<!\w){re.escape(name.casefold())}(?!\w)"
    return re.search(pattern, _flat(text).casefold()) is not None


def _quoted(text: str) -> str:
    return json.dumps(text, ensure_ascii=False)
