from __future__ import annotations

import hashlib
import hmac
import json
from dataclasses import dataclass, field
from pathlib import Path

from .protected_fs import (
    ProtectedPathError,
    ensure_private_directory,
    verify_private_directory,
    verify_private_file,
    write_once,
)


def _administrator_digest(principal: str, credential: str) -> bytes:
    value = f"live-web-v1\0administrator\0{principal}\0{credential}".encode()
    return hashlib.sha256(value).digest()


@dataclass(frozen=True)
class AdministratorCredential:
    principal: str
    verifier: bytes = field(repr=False)

    @classmethod
    def create(cls, *, principal: str, credential: str) -> AdministratorCredential:
        if not principal or not credential:
            raise ValueError("administrator principal and credential must be non-empty")
        return cls(principal, _administrator_digest(principal, credential))

    def matches(self, credential: str) -> bool:
        candidate = _administrator_digest(self.principal, credential)
        return hmac.compare_digest(self.verifier, candidate)


def load_administrator_authority(path: Path) -> tuple[AdministratorCredential, ...]:

    try:
        verify_private_directory(path.parent)
    except (OSError, ProtectedPathError) as error:
        raise RuntimeError(
            "administrator authority directory must have mode 0700"
        ) from error
    try:
        verify_private_file(path)
    except (OSError, ProtectedPathError) as error:
        raise RuntimeError(
            "administrator authority file must have mode 0600"
        ) from error
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(document, dict) or document.get("version") != 1:
            raise ValueError
        record = document.get("administrator")
        if not isinstance(record, dict):
            raise TypeError
        principal = record.get("principal")
        verifier = record.get("verifier")
        if (
            not isinstance(principal, str)
            or not principal
            or not isinstance(verifier, str)
        ):
            raise TypeError
        verifier_bytes = bytes.fromhex(verifier)
        if len(verifier_bytes) != hashlib.sha256().digest_size:
            raise ValueError
    except (
        OSError,
        UnicodeError,
        json.JSONDecodeError,
        TypeError,
        ValueError,
    ) as error:
        raise RuntimeError("administrator authority file is invalid") from error
    return (AdministratorCredential(principal, verifier_bytes),)


def ensure_administrator_authority(
    path: Path,
    credential: str,
    *,
    principal: str = "local-administrator",
) -> AdministratorCredential:

    authority = AdministratorCredential.create(
        principal=principal,
        credential=credential,
    )
    if path.exists():
        stored = load_administrator_authority(path)
        if len(stored) != 1 or not stored[0].matches(credential):
            raise RuntimeError(
                "administrator credential does not match installation authority"
            )
        return stored[0]

    try:
        ensure_private_directory(path.parent)
    except (OSError, ProtectedPathError) as error:
        raise RuntimeError(
            "administrator authority directory must have mode 0700"
        ) from error
    document = {
        "version": 1,
        "administrator": {
            "principal": authority.principal,
            "verifier": authority.verifier.hex(),
        },
    }
    payload = (
        json.dumps(document, separators=(",", ":"), sort_keys=True) + "\n"
    ).encode()
    try:
        installed = write_once(path, payload)
    except (OSError, ProtectedPathError) as error:
        raise RuntimeError(
            "administrator authority file could not be stored safely"
        ) from error
    if not installed:
        stored = load_administrator_authority(path)
        if len(stored) != 1 or not stored[0].matches(credential):
            raise RuntimeError(
                "administrator credential does not match installation authority"
            )
        return stored[0]
    return authority
