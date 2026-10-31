from __future__ import annotations

import ctypes
import re
import subprocess
from dataclasses import asdict, dataclass
from typing import Any

TRANSITION = re.compile(
    r"^(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d [+-]\d{4})\s+Notification\s+Display is turned (on|off)"
)

COREGRAPHICS = "/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics"


@dataclass(frozen=True)
class DisplayEvidence:
    cg_asleep: bool
    last_transition_at: str | None
    last_transition: str | None
    user_is_active: int | None
    user_idle_level: int | None = None

    @property
    def asleep(self) -> bool:
        return self.cg_asleep and self.last_transition == "off"

    @property
    def awake(self) -> bool:
        return not self.cg_asleep and self.last_transition == "on"

    def as_record(self) -> dict[str, Any]:
        return {**asdict(self), "asleep": self.asleep, "awake": self.awake}


def last_transition(log: str) -> tuple[str, str] | None:
    found = None
    for line in log.splitlines():
        match = TRANSITION.match(line)
        if match:
            found = (match.group(1), match.group(2))
    return found


def assertion_level(assertions: str, name: str) -> int | None:
    match = re.search(rf"^\s+{re.escape(name)}\s+(\d+)\s*$", assertions, re.MULTILINE)
    return int(match.group(1)) if match else None


def cg_display_asleep() -> bool:
    graphics = ctypes.CDLL(COREGRAPHICS)
    graphics.CGMainDisplayID.restype = ctypes.c_uint32
    graphics.CGDisplayIsAsleep.argtypes = [ctypes.c_uint32]
    graphics.CGDisplayIsAsleep.restype = ctypes.c_bool
    return bool(graphics.CGDisplayIsAsleep(graphics.CGMainDisplayID()))


def user_idle_level() -> int | None:
    result = subprocess.run(
        ["/usr/sbin/sysctl", "-n", "machdep.user_idle_level"],
        capture_output=True,
        text=True,
        check=False,
    )
    return (
        int(result.stdout) if result.returncode == 0 and result.stdout.strip() else None
    )


def evidence() -> DisplayEvidence:
    log = subprocess.run(
        ["/usr/bin/pmset", "-g", "log"], capture_output=True, text=True, check=True
    ).stdout
    assertions = subprocess.run(
        ["/usr/bin/pmset", "-g", "assertions"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    transition = last_transition(log)
    return DisplayEvidence(
        cg_asleep=cg_display_asleep(),
        last_transition_at=transition[0] if transition else None,
        last_transition=transition[1] if transition else None,
        user_is_active=assertion_level(assertions, "UserIsActive"),
        user_idle_level=user_idle_level(),
    )


def unchanged(start: dict[str, Any], end: dict[str, Any]) -> bool:
    keys = ("cg_asleep", "last_transition_at", "last_transition")
    return all(start.get(key) == end.get(key) for key in keys)
