from __future__ import annotations

import mimetypes
import os
import re
import unicodedata
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import Final

DOWNLOAD_MAX_BYTES: Final[int] = 25 * 1024 * 1024
ARTIFACT_NAME: Final[re.Pattern[str]] = re.compile(
    r"[A-Za-z0-9](?:[A-Za-z0-9._-]{0,98}[A-Za-z0-9])?"
)
DOWNLOAD_NAME_MAX_CHARS: Final[int] = 100
DOWNLOAD_FALLBACK_NAME: Final[str] = "download"
DOWNLOAD_FALLBACK_TYPE: Final[str] = "application/octet-stream"
MAX_PENDING_DOWNLOADS_PER_TAB: Final[int] = 8
_EXTENSION_MAX_CHARS: Final[int] = 16
_UNSAFE: Final[re.Pattern[str]] = re.compile(r"[^A-Za-z0-9._-]+")
_EDGES: Final[str] = "._-"
_TYPES: Final[mimetypes.MimeTypes] = mimetypes.MimeTypes()
_MEDIA_TYPE: Final[re.Pattern[str]] = re.compile(
    r"[a-z0-9][a-z0-9!#$&^_.+-]{0,63}/[a-z0-9][a-z0-9!#$&^_.+-]{0,126}"
)


class DownloadFailure(StrEnum):
    TOO_LARGE = "too_large"
    FAILED = "failed"
    UNFINISHED = "unfinished"
    UNSTORED = "unstored"


@dataclass(frozen=True)
class DownloadedFile:
    name: str
    mime_type: str
    content: bytes = field(default=b"", repr=False)
    failure: DownloadFailure | None = None


def download_name(suggested: str) -> str:
    base = re.split(r"[/\\]", suggested)[-1]
    folded = unicodedata.normalize("NFKD", base).encode("ascii", "ignore").decode()
    cleaned = _UNSAFE.sub("_", folded)
    stem, dot, extension = cleaned.rpartition(".")
    extension = extension.strip(_EDGES)
    if not dot or not extension or len(extension) > _EXTENSION_MAX_CHARS:
        stem, extension = cleaned, ""
    stem = stem.strip(_EDGES) or DOWNLOAD_FALLBACK_NAME
    kept = DOWNLOAD_NAME_MAX_CHARS - (len(extension) + 1 if extension else 0)
    name = stem[:kept].rstrip(_EDGES) + (f".{extension}" if extension else "")
    if ARTIFACT_NAME.fullmatch(name) is None:
        return DOWNLOAD_FALLBACK_NAME
    return name


def download_type(declared: str | None, name: str) -> str:
    media_type = (declared or "").split(";", 1)[0].strip().lower()
    if _MEDIA_TYPE.fullmatch(media_type) is None:
        media_type = DOWNLOAD_FALLBACK_TYPE
    if media_type != DOWNLOAD_FALLBACK_TYPE:
        return media_type
    guessed, _ = _TYPES.guess_type(name, strict=False)
    return guessed or DOWNLOAD_FALLBACK_TYPE


def read_bounded(path: Path, max_bytes: int) -> bytes | None:
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    with os.fdopen(descriptor, "rb") as file:
        content = file.read(max_bytes + 1)
    return None if len(content) > max_bytes else content
