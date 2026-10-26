from __future__ import annotations

import hashlib
from dataclasses import dataclass
from typing import Final

from .protocol.session_value import validate_session

SESSION_ENVIRONMENT_VARIABLE: Final[str] = "LIVE_WEB_SESSION"
DEFAULT_SESSION_ID: Final[str] = "session-default"


@dataclass(frozen=True)
class SessionIdentity:
    workspace_id: str

    @property
    def principal(self) -> str:
        return self.workspace_id


def session_identity(value: str | None) -> SessionIdentity:
    if value is None:
        return SessionIdentity(DEFAULT_SESSION_ID)
    digest = hashlib.sha256(validate_session(value).encode("utf-8")).hexdigest()
    return SessionIdentity(f"session-{digest[:32]}")
