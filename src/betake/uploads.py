from __future__ import annotations

import base64
import binascii
import os
import stat
from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import Final

UPLOAD_MAX_BYTES: Final[int] = 25 * 1024 * 1024
UPLOAD_MAX_NAME_BYTES: Final[int] = 255
_ENCODED_MAX_CHARS: Final[int] = 4 * -(-UPLOAD_MAX_BYTES // 3)
_WIRE_KEYS: Final[frozenset[str]] = frozenset({"name", "path", "content"})


@dataclass(frozen=True)
class UploadFile:
    name: str
    content: bytes = field(repr=False)


def read_upload(path: str) -> dict[str, str]:
    resolved = os.path.realpath(path)
    name = Path(path).name or Path(resolved).name
    try:
        descriptor = os.open(resolved, os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC)
    except OSError as error:
        raise ValueError(f"FILE cannot be read: {error.strerror}") from None
    try:
        if not stat.S_ISREG(os.fstat(descriptor).st_mode):
            raise ValueError("FILE must be a regular file")
        with os.fdopen(descriptor, "rb", closefd=False) as file:
            content = file.read(UPLOAD_MAX_BYTES + 1)
    finally:
        os.close(descriptor)
    if len(content) > UPLOAD_MAX_BYTES:
        raise ValueError(f"FILE must not exceed {UPLOAD_MAX_BYTES} bytes")
    upload = {
        "name": name,
        "path": resolved,
        "content": base64.b64encode(content).decode("ascii"),
    }
    if not is_upload(upload):
        raise ValueError("FILE has a name a page cannot receive")
    return upload


def is_upload(value: object) -> bool:
    if not isinstance(value, Mapping) or set(value) != _WIRE_KEYS:
        return False
    name, path, content = value["name"], value["path"], value["content"]
    return (
        isinstance(name, str)
        and name not in {"", ".", ".."}
        and "/" not in name
        and "\0" not in name
        and len(name.encode("utf-8", "surrogatepass")) <= UPLOAD_MAX_NAME_BYTES
        and isinstance(path, str)
        and os.path.isabs(path)
        and "\0" not in path
        and isinstance(content, str)
        and len(content) <= _ENCODED_MAX_CHARS
    )


def decode_upload(value: Mapping[str, object]) -> UploadFile:
    try:
        content = base64.b64decode(str(value["content"]), validate=True)
    except (binascii.Error, ValueError) as error:
        raise ValueError("upload content is not base64") from error
    if len(content) > UPLOAD_MAX_BYTES:
        raise ValueError(f"upload must not exceed {UPLOAD_MAX_BYTES} bytes")
    return UploadFile(str(value["name"]), content)


def is_within(path: str, roots: Iterable[Path]) -> bool:
    candidate = Path(os.path.realpath(path))
    return any(candidate.is_relative_to(root.resolve()) for root in roots)
