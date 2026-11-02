from __future__ import annotations

import re
from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from datetime import UTC, date, datetime, time, timedelta
from enum import StrEnum
from functools import total_ordering
from typing import Final

PRODUCT_DETAILS_URL: Final = "https://product-details.mozilla.org/1.0/firefox.json"
RELEASE_LINE_ENV: Final = "LIVE_WEB_FIREFOX_RELEASE_LINE"
RELEASE_HORIZON: Final = timedelta(days=60)
_VERSION: Final = re.compile(r"(?P<numbers>\d+(?:\.\d+)*)(?P<esr>esr)?")
_RAPID_CATEGORIES: Final = frozenset({"major", "stability"})
_ESR_KEY_SUFFIX: Final = "esr"
_RELEASE_KEY_PREFIX: Final = "firefox-"


class ReleaseLine(StrEnum):
    RAPID = "rapid"
    ESR = "esr"


DEFAULT_RELEASE_LINE: Final = ReleaseLine.RAPID


class ReleaseDataError(ValueError):
    pass


def release_line_from_environment(environ: Mapping[str, str]) -> ReleaseLine:
    value = environ.get(RELEASE_LINE_ENV)
    if not value:
        return DEFAULT_RELEASE_LINE
    try:
        return ReleaseLine(value)
    except ValueError:
        choices = ", ".join(line.value for line in ReleaseLine)
        raise ValueError(f"{RELEASE_LINE_ENV} must be one of {choices}") from None


@total_ordering
@dataclass(frozen=True)
class FirefoxVersion:
    numbers: tuple[int, ...]

    def __post_init__(self) -> None:
        if not self.numbers or any(number < 0 for number in self.numbers):
            raise ValueError("a Firefox version has non-negative numbers")
        if len(self.numbers) > 1 and self.numbers[-1] == 0:
            raise ValueError("a Firefox version keeps no trailing zeros")

    @classmethod
    def parse(cls, text: str) -> FirefoxVersion:
        match = _VERSION.fullmatch(text.strip())
        if match is None:
            raise ValueError(f"{text!r} is not a Firefox release version")
        numbers = [int(part) for part in match["numbers"].split(".")]
        while len(numbers) > 1 and numbers[-1] == 0:
            numbers.pop()
        return cls(tuple(numbers))

    @property
    def major(self) -> int:
        return self.numbers[0]

    def __lt__(self, other: object) -> bool:
        if not isinstance(other, FirefoxVersion):
            return NotImplemented
        return self.numbers < other.numbers

    def __str__(self) -> str:
        shown = self.numbers if len(self.numbers) > 1 else (*self.numbers, 0)
        return ".".join(str(number) for number in shown)


@dataclass(frozen=True)
class UpstreamRelease:
    version: FirefoxVersion
    published_on: date

    @property
    def published_at(self) -> datetime:
        return datetime.combine(self.published_on, time(), UTC)


@dataclass(frozen=True)
class RunningBranch:
    newest: FirefoxVersion | None
    ahead: frozenset[FirefoxVersion]


def running_branch(
    line: ReleaseLine, running: FirefoxVersion, releases: Iterable[UpstreamRelease]
) -> RunningBranch:
    listed = tuple(releases)
    own = [
        release
        for release in listed
        if line is ReleaseLine.RAPID or release.version.major == running.major
    ]
    ahead = {release for release in own if release.version > running}
    if line is ReleaseLine.ESR:
        last_own = max((release.published_on for release in own), default=None)
        ahead.update(
            release
            for release in listed
            if release.version.major > running.major
            and (last_own is None or release.published_on > last_own)
        )
    return RunningBranch(
        newest=max((release.version for release in (*own, *ahead)), default=None),
        ahead=frozenset(release.version for release in ahead),
    )


def _on_line(key: str, category: object, line: ReleaseLine) -> bool:
    is_esr = key.endswith(_ESR_KEY_SUFFIX)
    if line is ReleaseLine.ESR:
        return is_esr
    return not is_esr and category in _RAPID_CATEGORIES


def line_releases(
    document: object, line: ReleaseLine, *, since: date
) -> tuple[UpstreamRelease, ...]:
    if not isinstance(document, dict) or not isinstance(
        releases := document.get("releases"), dict
    ):
        raise ReleaseDataError("product details carry no releases")
    found: dict[FirefoxVersion, UpstreamRelease] = {}
    for key, entry in releases.items():
        if not isinstance(key, str) or not key.startswith(_RELEASE_KEY_PREFIX):
            continue
        if not isinstance(entry, dict) or not _on_line(
            key, entry.get("category"), line
        ):
            continue
        version_text = entry.get("version")
        published = entry.get("date")
        if not isinstance(version_text, str) or not isinstance(published, str):
            raise ReleaseDataError(f"release {key} has no version or date")
        try:
            release = UpstreamRelease(
                FirefoxVersion.parse(version_text), date.fromisoformat(published)
            )
        except ValueError as error:
            raise ReleaseDataError(f"release {key} is unreadable") from error
        found[release.version] = release
    if not found:
        raise ReleaseDataError(f"product details list no {line} releases")
    newest = max(found)
    return tuple(
        sorted(
            (
                release
                for release in found.values()
                if release.published_on >= since or release.version == newest
            ),
            key=lambda release: release.version,
        )
    )
