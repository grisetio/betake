from __future__ import annotations

import json
import re
from typing import Final

from .driver import DriverControlMark, SemanticDriver
from .observation import (
    DescribedElement,
    ObservationEngine,
    ObservationEngineError,
    is_interactive_role,
)
from .output_bounds import normalize_rendered_text, render_page_text, rendered_controls
from .reference import command_invocation
from .registry import READ_REF_LIMIT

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
CHECK_STATES: Final[dict[str, str]] = {"checked": "checked", "checked=mixed": "mixed"}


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
    elements = (
        ()
        if survey is None
        else tuple(
            element
            for element in survey.elements
            if element.target is not None
            and is_interactive_role(element.descriptor.role)
        )
    )
    if survey is None or not elements:
        plain = await driver.read_rendered_text(tab_id, target=target)
        return normalize_rendered_text(render_page_text(plain))
    rendered = await driver.read_rendered_text(
        tab_id, target=target, controls=[element.target for element in elements]
    )
    by_target = {id(element.target): element for element in elements}
    marked = rendered_controls(rendered)
    shown = [by_target[id(control)] for control in marked[:READ_REF_LIMIT]]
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
        return None if found is None else _marker(*found, control, before, after)

    text = normalize_rendered_text(render_page_text(rendered, marker))
    hidden = len(marked) - len(shown)
    if not hidden:
        return text
    notice = (
        f"[{hidden} more controls unmarked: "
        f"{command_invocation('page.snapshot', ('interactive',))}]"
    )
    return f"{text}\n{notice}" if text else notice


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
        CHECK_STATES[state] for state in element.states if state in CHECK_STATES
    )
    return f"[{' '.join(words)}]"


def _flat(text: str) -> str:
    return " ".join(text.split())


def _shows(before: str, after: str, name: str) -> bool:
    lines = [*before.split("\n")[-2:], after.split("\n")[0]]
    nearby = _flat(" ".join(lines)).casefold()
    pattern = rf"(?<!\w){re.escape(name.casefold())}(?!\w)"
    return re.search(pattern, nearby) is not None


def _quoted(text: str) -> str:
    return json.dumps(text, ensure_ascii=False)
