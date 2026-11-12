from __future__ import annotations

import os
import stat
from collections.abc import Mapping
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta
from enum import StrEnum
from pathlib import Path
from typing import Final

from .view_passkeys import NO_DEVICE_REGISTERED

TAILNET_HELPER_ENV: Final = "LIVE_WEB_TAILNET_HELPER"
DATA_DIR_ENV: Final = "LIVE_WEB_DATA_DIR"
TAILNET_STATE_NAME: Final = "tailnet"
TAILNET_STATE_FILE: Final = "tailscaled.state"
KEY_EXPIRY_WARNING: Final = timedelta(days=14)

NODE_OFFLINE: Final = (
    "the live view is unavailable because the tailnet node is offline or still starting"
)
NODE_KEY_EXPIRED: Final = (
    "the live view is unavailable because the tailnet node key expired; "
    "the person must run live-web setup at a terminal"
)
NODE_TAGGED: Final = (
    "the live view is unavailable because the tailnet node was tagged, so it "
    "no longer belongs to the person; they must remove the tag and run "
    "live-web setup at a terminal"
)
NODE_NEEDS_LOGIN: Final = (
    "the live view is unavailable because the tailnet node needs sign-in; "
    "the person must run live-web setup at a terminal"
)
NODE_NEEDS_SETUP: Final = (
    "the live view is unavailable because the tailnet needs MagicDNS and HTTPS "
    "certificates turned on; the person must turn them on and run live-web "
    "setup at a terminal"
)
STATE_UNSAFE: Final = (
    "the live view is unavailable because the tailnet node's state directory "
    "or one of its parents is not owned by this user or is open to others"
)


class UnsafeStateError(Exception):
    pass


@dataclass(frozen=True)
class TailnetSettings:
    helper: Path
    state_dir: Path

    @classmethod
    def under(cls, data_dir: Path, helper: Path) -> TailnetSettings:
        return cls(helper, data_dir / TAILNET_STATE_NAME)

    @property
    def configured(self) -> bool:
        return (self.state_dir / TAILNET_STATE_FILE).is_file()

    def command(self, verb: str) -> list[str]:
        return [str(self.helper), verb, "-state", str(self.state_dir)]


def tailnet_settings(environ: Mapping[str, str]) -> TailnetSettings | None:
    helper = environ.get(TAILNET_HELPER_ENV)
    data_dir = environ.get(DATA_DIR_ENV)
    if not helper or not data_dir:
        return None
    return TailnetSettings.under(Path(data_dir), Path(helper))


def check_state_directory(path: Path, uid: int | None = None) -> Path:
    owner = os.getuid() if uid is None else uid
    try:
        resolved = path.resolve(strict=True)
        metadata = resolved.lstat()
    except OSError as error:
        raise UnsafeStateError(f"the tailnet state {path} is unreadable") from error
    if not stat.S_ISDIR(metadata.st_mode):
        raise UnsafeStateError(f"the tailnet state {resolved} is not a directory")
    if metadata.st_uid != owner:
        raise UnsafeStateError(
            f"the tailnet state {resolved} is not owned by this user"
        )
    if stat.S_IMODE(metadata.st_mode) & 0o077:
        raise UnsafeStateError(
            f"the tailnet state {resolved} is open to group or others"
        )
    for parent in resolved.parents:
        metadata = parent.lstat()
        mode = stat.S_IMODE(metadata.st_mode)
        if metadata.st_uid not in (owner, 0):
            raise UnsafeStateError(
                f"the tailnet state's parent {parent} is owned by another user"
            )
        if mode & 0o022 and not (metadata.st_uid == 0 and mode & stat.S_ISVTX):
            raise UnsafeStateError(
                f"the tailnet state's parent {parent} is writable by group or others"
            )
    return resolved


class NodeState(StrEnum):
    STARTING = "starting"
    RUNNING = "running"
    OFFLINE = "offline"
    NEEDS_LOGIN = "needs_login"
    NEEDS_SETUP = "needs_setup"
    UNSAFE_STATE = "unsafe_state"


_REPORTED: Final = frozenset(
    {
        NodeState.STARTING,
        NodeState.RUNNING,
        NodeState.OFFLINE,
        NodeState.NEEDS_LOGIN,
        NodeState.NEEDS_SETUP,
    }
)


@dataclass(frozen=True)
class NodeReport:
    state: NodeState
    tagged: bool = False
    key_expiry: datetime | None = None
    registered: bool = False

    @classmethod
    def parse(cls, message: Mapping[str, object]) -> NodeReport | None:
        try:
            state = NodeState(str(message.get("state")))
        except ValueError:
            return None
        tagged = message.get("tagged")
        registered = message.get("registered")
        expiry = message.get("key_expiry")
        if (
            state not in _REPORTED
            or not isinstance(tagged, bool)
            or not isinstance(registered, bool)
            or not (expiry is None or isinstance(expiry, str))
        ):
            return None
        key_expiry = None
        if expiry is not None:
            try:
                key_expiry = datetime.fromisoformat(expiry)
            except ValueError:
                return None
            if key_expiry.tzinfo is None:
                return None
        return cls(state, tagged, key_expiry, registered)

    @property
    def needs_person(self) -> bool:
        return self.tagged or self.state in (
            NodeState.NEEDS_LOGIN,
            NodeState.NEEDS_SETUP,
            NodeState.UNSAFE_STATE,
        )

    def expired(self, now: datetime) -> bool:
        return self.key_expiry is not None and self.key_expiry <= now

    def unavailable(self, now: datetime) -> str | None:
        if self.state is NodeState.UNSAFE_STATE:
            return STATE_UNSAFE
        if self.tagged:
            return NODE_TAGGED
        if self.expired(now):
            return NODE_KEY_EXPIRED
        if self.state is NodeState.NEEDS_LOGIN:
            return NODE_NEEDS_LOGIN
        if self.state is NodeState.NEEDS_SETUP:
            return NODE_NEEDS_SETUP
        if self.state is not NodeState.RUNNING:
            return NODE_OFFLINE
        if not self.registered:
            return NO_DEVICE_REGISTERED
        return None

    def warning(self, now: datetime) -> str | None:
        if self.key_expiry is None or self.expired(now):
            return None
        left = self.key_expiry - now
        if left > KEY_EXPIRY_WARNING:
            return None
        return (
            f"the tailnet node key expires on {self.key_expiry.astimezone(UTC):%Y-%m-%d}, "
            f"in {left.days} days; the person should run live-web setup again or "
            "turn key expiry off for the node in the tailnet's admin console "
            "before then"
        )
