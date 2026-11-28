from __future__ import annotations

from typing import Final
from urllib.parse import urldefrag

from .driver import DriverPageLoad
from .page_classifier import AbckState, PageSignals

MAX_PENDING_LOADS_PER_TAB: Final[int] = 16
_CONTROL_SELECTOR: Final[str] = (
    "button, input:not([type=hidden]), select, textarea, [role=button]"
)
_BODY_PROBE: Final[str] = (
    "limit => { const text = document.body ? document.body.innerText : '';"
    " return [text.slice(0, limit), text.length, document.links.length,"
    f" document.querySelectorAll('{_CONTROL_SELECTOR}').length,"
    " document.contentType]; }"
)


def _document_key(url: str) -> str:
    return urldefrag(url).url


def status_only_signals(load: DriverPageLoad) -> PageSignals:
    return PageSignals(load.url, "", load.status, (), (), AbckState.ABSENT, "", 0)
