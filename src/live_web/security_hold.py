from __future__ import annotations

import json
import os
from collections.abc import Mapping
from dataclasses import dataclass
from datetime import date, datetime, timedelta
from enum import StrEnum
from pathlib import Path
from typing import Final, cast

from .firefox_driver import FirefoxBuild, FirefoxDriverConfig
from .firefox_releases import (
    FirefoxVersion,
    ReleaseLine,
    UpstreamRelease,
    same_branch,
)
from .protected_fs import replace_private_file
from .protocol.errors import SECURITY_UPDATE_PENDING, ProtocolError

WATCH_STATE_NAME: Final = "security-watch.json"
WATCH_STATE_FORMAT: Final = 1
TOLERANCE: Final = timedelta(days=7)
RELEASES_STALE_AFTER: Final = timedelta(hours=24)
RETRY_HINT_MINUTES: Final = 60
MAX_WATCH_STATE_BYTES: Final = 1 << 20


class AdvisoryVerdict(StrEnum):
    EXPLOITED = "exploited"
    NOT_EXPLOITED = "not_exploited"
    UNKNOWN = "unknown"


class PauseReason(StrEnum):
    EXPLOITED_IN_THE_WILD = "exploited_in_the_wild"
    TOLERANCE_SPENT = "tolerance_spent"


class UnknownSource(StrEnum):
    WATCH_STATE = "watch_state"
    RELEASES = "releases"
    ADVISORIES = "advisories"


_PAUSE_DETAILS: Final = {
    PauseReason.EXPLOITED_IN_THE_WILD: (
        "Mozilla reports a flaw it fixes as exploited in the wild"
    ),
    PauseReason.TOLERANCE_SPENT: (
        f"the running build has been behind for {TOLERANCE.days} days"
    ),
}


class WatchStateError(ValueError):
    pass


@dataclass(frozen=True)
class WatchedRelease:
    release: UpstreamRelease
    verdict: AdvisoryVerdict
    advisory: str | None = None
    exploited: tuple[str, ...] = ()

    def __post_init__(self) -> None:
        if (self.verdict is AdvisoryVerdict.EXPLOITED) != bool(self.exploited):
            raise ValueError("only an exploited release names exploited flaws")
        if self.verdict is not AdvisoryVerdict.UNKNOWN and self.advisory is None:
            raise ValueError("a known verdict names its advisory")

    @property
    def version(self) -> FirefoxVersion:
        return self.release.version


@dataclass(frozen=True)
class WatchState:
    line: ReleaseLine
    releases: tuple[WatchedRelease, ...]
    releases_checked_at: datetime | None = None
    releases_failed_at: datetime | None = None
    advisories_failed_at: datetime | None = None

    def to_json(self) -> dict[str, object]:
        return {
            "format": WATCH_STATE_FORMAT,
            "line": self.line.value,
            "releases_checked_at": _instant_text(self.releases_checked_at),
            "releases_failed_at": _instant_text(self.releases_failed_at),
            "advisories_failed_at": _instant_text(self.advisories_failed_at),
            "releases": [
                {
                    "version": str(watched.version),
                    "published_on": watched.release.published_on.isoformat(),
                    "verdict": watched.verdict.value,
                    "advisory": watched.advisory,
                    "exploited": list(watched.exploited),
                }
                for watched in self.releases
            ],
        }

    @classmethod
    def from_json(cls, document: object) -> WatchState:
        try:
            if not isinstance(document, dict):
                raise WatchStateError("the watch state is not an object")
            fields = cast("dict[str, object]", document)
            if fields.get("format") != WATCH_STATE_FORMAT:
                raise WatchStateError("the watch state has another format")
            releases = fields.get("releases")
            if not isinstance(releases, list):
                raise WatchStateError("the watch state lists no releases")
            return cls(
                line=ReleaseLine(_required_text(fields, "line")),
                releases=tuple(
                    _watched_release(entry) for entry in cast("list[object]", releases)
                ),
                releases_checked_at=_instant(fields, "releases_checked_at"),
                releases_failed_at=_instant(fields, "releases_failed_at"),
                advisories_failed_at=_instant(fields, "advisories_failed_at"),
            )
        except (TypeError, ValueError) as error:
            if isinstance(error, WatchStateError):
                raise
            raise WatchStateError("the watch state is unreadable") from error


def _instant_text(value: datetime | None) -> str | None:
    return None if value is None else value.isoformat()


def _required_text(fields: Mapping[str, object], name: str) -> str:
    value = fields.get(name)
    if not isinstance(value, str):
        raise WatchStateError(f"the watch state has no {name}")
    return value


def _instant(fields: Mapping[str, object], name: str) -> datetime | None:
    value = fields.get(name)
    if value is None:
        return None
    if not isinstance(value, str):
        raise WatchStateError(f"the watch state's {name} is not a time")
    instant = datetime.fromisoformat(value)
    if instant.tzinfo is None:
        raise WatchStateError(f"the watch state's {name} has no time zone")
    return instant


def _watched_release(entry: object) -> WatchedRelease:
    if not isinstance(entry, dict):
        raise WatchStateError("a watched release is not an object")
    fields = cast("dict[str, object]", entry)
    advisory = fields.get("advisory")
    exploited = fields.get("exploited")
    if advisory is not None and not isinstance(advisory, str):
        raise WatchStateError("a watched release names its advisory unreadably")
    if not isinstance(exploited, list) or not all(
        isinstance(flaw, str) for flaw in cast("list[object]", exploited)
    ):
        raise WatchStateError("a watched release lists its flaws unreadably")
    return WatchedRelease(
        release=UpstreamRelease(
            FirefoxVersion.parse(_required_text(fields, "version")),
            date.fromisoformat(_required_text(fields, "published_on")),
        ),
        verdict=AdvisoryVerdict(_required_text(fields, "verdict")),
        advisory=advisory,
        exploited=tuple(cast("list[str]", exploited)),
    )


def watch_state_path(data_dir: Path) -> Path:
    return data_dir / WATCH_STATE_NAME


def write_watch_state(path: Path, state: WatchState) -> None:
    payload = json.dumps(state.to_json(), indent=2, sort_keys=True) + "\n"
    replace_private_file(path, payload.encode("utf-8"))


def parse_watch_state(payload: bytes) -> WatchState:
    if len(payload) > MAX_WATCH_STATE_BYTES:
        raise WatchStateError("the watch state is too large")
    try:
        document = json.loads(payload.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise WatchStateError("the watch state is not JSON") from error
    return WatchState.from_json(document)


@dataclass(frozen=True)
class SecurityStanding:
    line: ReleaseLine
    running: FirefoxVersion
    evaluated_at: datetime
    newest: FirefoxVersion | None = None
    behind_since: datetime | None = None
    checked_at: datetime | None = None
    pause: PauseReason | None = None
    exploited: tuple[str, ...] = ()
    unknown: frozenset[UnknownSource] = frozenset()

    @property
    def paused(self) -> bool:
        return self.pause is not None

    @property
    def behind(self) -> timedelta | None:
        if self.behind_since is not None:
            return max(timedelta(0), self.evaluated_at - self.behind_since)
        return None if self.newest is None else timedelta(0)

    @property
    def tolerance_left(self) -> timedelta | None:
        behind = self.behind
        return None if behind is None else max(timedelta(0), TOLERANCE - behind)

    def status(self) -> dict[str, object]:
        behind = self.behind
        left = self.tolerance_left
        return {
            "applies": True,
            "line": self.line.value,
            "running_version": str(self.running),
            "newest_version": None if self.newest is None else str(self.newest),
            "behind_since": _instant_text(self.behind_since),
            "hours_behind": None if behind is None else _hours(behind),
            "tolerance_hours_left": None if left is None else _hours(left),
            "paused": self.paused,
            "pause_reason": None if self.pause is None else self.pause.value,
            "exploited": list(self.exploited),
            "unknown": sorted(source.value for source in self.unknown),
            "checked_at": _instant_text(self.checked_at),
        }

    def error(self) -> ProtocolError:
        if self.pause is None:
            raise ValueError("a standing that is not paused raises no error")
        return ProtocolError(
            SECURITY_UPDATE_PENDING,
            f"the browser is waiting for a security update to Firefox {self.newest} "
            f"because {_PAUSE_DETAILS[self.pause]}; "
            f"retry in about {RETRY_HINT_MINUTES} minutes",
        )


def _hours(span: timedelta) -> float:
    return round(span.total_seconds() / 3600, 1)


def evaluate(
    line: ReleaseLine,
    running: FirefoxVersion,
    state: WatchState | None,
    now: datetime,
    *,
    state_current: bool = True,
) -> SecurityStanding:
    unknown = set() if state_current else {UnknownSource.WATCH_STATE}
    if state is None or state.line is not line:
        return SecurityStanding(
            line,
            running,
            now,
            unknown=frozenset(unknown | {UnknownSource.WATCH_STATE}),
        )
    branch = [
        watched
        for watched in state.releases
        if same_branch(line, running, watched.version)
    ]
    newer = [watched for watched in branch if watched.version > running]
    behind_since = min(
        (watched.release.published_at for watched in newer), default=None
    )
    exploited = tuple(flaw for watched in newer for flaw in watched.exploited)
    pause = (
        PauseReason.EXPLOITED_IN_THE_WILD
        if exploited
        else PauseReason.TOLERANCE_SPENT
        if behind_since is not None and now - behind_since >= TOLERANCE
        else None
    )
    checked_at = state.releases_checked_at
    if (
        checked_at is None
        or (
            state.releases_failed_at is not None
            and state.releases_failed_at > checked_at
        )
        or now - checked_at > RELEASES_STALE_AFTER
    ):
        unknown.add(UnknownSource.RELEASES)
    if newer and (
        state.advisories_failed_at is not None
        or any(watched.verdict is AdvisoryVerdict.UNKNOWN for watched in newer)
    ):
        unknown.add(UnknownSource.ADVISORIES)
    return SecurityStanding(
        line,
        running,
        now,
        newest=max((watched.version for watched in branch), default=None),
        behind_since=behind_since,
        checked_at=checked_at,
        pause=pause,
        exploited=exploited,
        unknown=frozenset(unknown),
    )


class SecurityHold:
    def __init__(
        self, state_path: Path, running_version: str, line: ReleaseLine
    ) -> None:
        self.state_path = state_path
        self.running = FirefoxVersion.parse(running_version)
        self.line = line
        self._read_key: tuple[int, int, int] | None = None
        self._known: WatchState | None = None

    def _current_state(self) -> bool:
        try:
            metadata = os.stat(self.state_path)
        except OSError:
            self._read_key = None
            return False
        key = (metadata.st_ino, metadata.st_mtime_ns, metadata.st_size)
        if key == self._read_key:
            return True
        try:
            with self.state_path.open("rb") as source:
                state = parse_watch_state(source.read(MAX_WATCH_STATE_BYTES + 1))
        except (OSError, WatchStateError):
            self._read_key = None
            return False
        self._known = state
        self._read_key = key
        return True

    def standing(self, now: datetime) -> SecurityStanding:
        current = self._current_state()
        return evaluate(
            self.line, self.running, self._known, now, state_current=current
        )


def patched_build_hold(
    config: FirefoxDriverConfig, data_dir: Path, line: ReleaseLine
) -> SecurityHold | None:
    if config.build is not FirefoxBuild.PATCHED:
        return None
    return SecurityHold(watch_state_path(data_dir), config.release.version, line)
