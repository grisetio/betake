from __future__ import annotations

import html
import re
from dataclasses import dataclass
from datetime import UTC, date, datetime
from typing import Final

import yaml

from .firefox_releases import FirefoxVersion, ReleaseLine

ADVISORY_REPOSITORY: Final = "mozilla/foundation-security-advisories"
ADVISORY_BRANCH: Final = "main"
ADVISORY_LISTING_URL: Final = (
    f"https://api.github.com/repos/{ADVISORY_REPOSITORY}/contents/announce/{{year}}"
)
ADVISORY_FILE_URL: Final = (
    f"https://raw.githubusercontent.com/{ADVISORY_REPOSITORY}/{ADVISORY_BRANCH}"
    "/announce/{year}/{name}.yml"
)
ADVISORY_NAME: Final = re.compile(r"mfsa(?P<year>\d{4})-(?P<number>\d+)")
LINE_PRODUCTS: Final = {ReleaseLine.RAPID: "Firefox", ReleaseLine.ESR: "Firefox ESR"}
_ANNOUNCED_FORMATS: Final = ("%B %d, %Y", "%b %d, %Y")
_ORDINAL: Final = re.compile(r"(?<=\d)(?:st|nd|rd|th)\b")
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


class AdvisoryError(ValueError):
    pass


def advisory_sort_key(name: str) -> tuple[int, int]:
    match = ADVISORY_NAME.fullmatch(name)
    if match is None:
        raise AdvisoryError(f"{name!r} is not an advisory name")
    return int(match["year"]), int(match["number"])


def advisory_file_url(name: str) -> str:
    year, _number = advisory_sort_key(name)
    return ADVISORY_FILE_URL.format(year=year, name=name)


def reports_exploitation(description: str) -> bool:
    for sentence in _SENTENCE_END.split(description):
        text = " ".join(html.unescape(_TAG.sub(" ", sentence)).split())
        if _IN_THE_WILD.search(text) and not _DENIED.search(text):
            return True
    return False


@dataclass(frozen=True)
class Advisory:
    name: str
    announced: date | None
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


def _announced_on(value: object) -> date | None:
    if isinstance(value, date):
        return value
    if not isinstance(value, str):
        return None
    text = _ORDINAL.sub("", " ".join(value.split()))
    for pattern in _ANNOUNCED_FORMATS:
        try:
            return datetime.strptime(text, pattern).replace(tzinfo=UTC).date()
        except ValueError:
            continue
    return None


def parse_advisory(name: str, source: str) -> Advisory:
    advisory_sort_key(name)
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
        announced=_announced_on(document.get("announced")),
        fixed_in=tuple(_text(entry, "fixed release") for entry in fixed_in),
        exploited=tuple(exploited),
    )
