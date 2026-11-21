from __future__ import annotations

import html
import re
from dataclasses import dataclass
from datetime import date
from enum import StrEnum
from functools import total_ordering
from typing import Final

import yaml

ADVISORY_NAME: Final = re.compile(r"mfsa(?P<year>\d{4})-(?P<number>\d+)")
_VERSION: Final = re.compile(r"(?P<numbers>\d+(?:\.\d+)*)(?P<esr>esr)?")
_RAPID_CATEGORIES: Final = frozenset({"major", "stability"})
_ESR_KEY_SUFFIX: Final = "esr"
_RELEASE_KEY_PREFIX: Final = "firefox-"
_FIXED_IN: Final = re.compile(r"(?P<product>.+?)\s+(?P<version>\d+(?:\.\d+)*)")
_TAG: Final = re.compile(r"<[^>]*>")
_SENTENCE_END: Final = re.compile(r"(?<=[.!?])\s+|<br\s*/?>", re.IGNORECASE)
_IN_THE_WILD: Final = re.compile(r"\bin\s+the\s+wild\b", re.IGNORECASE)
_DENIED: Final = re.compile(
    r"\bnot\s+(?:aware\s+of\s+any|abused|been\s+exploited|exploited)\b"
    r"|\bknow\s+of\s+none\b"
    r"|\bno\s+(?:evidence|reports?|known)\b",
    re.IGNORECASE,
)


class ReleaseLine(StrEnum):
    RAPID = "rapid"
    ESR = "esr"


LINE_PRODUCTS: Final = {ReleaseLine.RAPID: "Firefox", ReleaseLine.ESR: "Firefox ESR"}


class ReleaseDataError(ValueError):
    pass


class AdvisoryError(ValueError):
    pass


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


def _on_line(key: str, category: object, line: ReleaseLine) -> bool:
    is_esr = key.endswith(_ESR_KEY_SUFFIX)
    if line is ReleaseLine.ESR:
        return is_esr
    return not is_esr and category in _RAPID_CATEGORIES


def line_releases(document: object, line: ReleaseLine) -> tuple[UpstreamRelease, ...]:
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
    return tuple(sorted(found.values(), key=lambda release: release.version))


def reports_exploitation(description: str) -> bool:
    for sentence in _SENTENCE_END.split(description):
        text = " ".join(html.unescape(_TAG.sub(" ", sentence)).split())
        if _IN_THE_WILD.search(text) and not _DENIED.search(text):
            return True
    return False


@dataclass(frozen=True)
class Advisory:
    name: str
    fixed_in: tuple[str, ...]
    exploited: tuple[str, ...]

    def fixes(self, line: ReleaseLine, version: FirefoxVersion) -> bool:
        product = LINE_PRODUCTS[line]
        for entry in self.fixed_in:
            match = _FIXED_IN.fullmatch(" ".join(entry.split()))
            if (
                match is not None
                and match["product"] == product
                and FirefoxVersion.parse(match["version"]) == version
            ):
                return True
        return False


def _text(value: object, field: str) -> str:
    if isinstance(value, str):
        return value
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return str(value)
    raise AdvisoryError(f"the advisory's {field} is not text")


def parse_advisory(name: str, source: str) -> Advisory:
    if ADVISORY_NAME.fullmatch(name) is None:
        raise AdvisoryError(f"{name!r} is not an advisory name")
    try:
        document = yaml.safe_load(source)
    except yaml.YAMLError as error:
        raise AdvisoryError(f"{name} is not readable YAML") from error
    if not isinstance(document, dict):
        raise AdvisoryError(f"{name} is not an advisory")
    fixed_in = document.get("fixed_in")
    if not isinstance(fixed_in, list) or not fixed_in:
        raise AdvisoryError(f"{name} names no fixed release")
    flaws = document.get("advisories")
    if not isinstance(flaws, dict):
        raise AdvisoryError(f"{name} lists no flaws")
    exploited: list[str] = []
    summary = document.get("description")
    if summary is not None and reports_exploitation(_text(summary, "description")):
        exploited.append(name)
    for identifier, flaw in flaws.items():
        if not isinstance(flaw, dict):
            raise AdvisoryError(f"{name} describes a flaw unreadably")
        description = flaw.get("description")
        if description is not None and reports_exploitation(
            _text(description, "flaw description")
        ):
            exploited.append(_text(identifier, "flaw identifier"))
    return Advisory(
        name=name,
        fixed_in=tuple(_text(entry, "fixed release") for entry in fixed_in),
        exploited=tuple(exploited),
    )
