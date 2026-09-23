"""Credential verification and persisted workspace authority."""

from __future__ import annotations

import hashlib
import hmac
import json
import os
import secrets
import tempfile
import uuid
from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import TypeGuard

from .protected_fs import (
    ProtectedPathError,
    ensure_private_directory,
    verify_private_directory,
    verify_private_file,
    write_once,
)


def _is_workspace_identifier(value: object) -> TypeGuard[str]:
    """Return whether the authority can persist and authenticate a workspace ID."""

    return isinstance(value, str) and bool(value)


def _workspace_digest(principal: str, workspace_id: str, credential: str) -> bytes:
    value = f"live-web-v1\0{principal}\0{workspace_id}\0{credential}".encode()
    return hashlib.sha256(value).digest()


def _administrator_digest(principal: str, credential: str) -> bytes:
    value = f"live-web-v1\0administrator\0{principal}\0{credential}".encode()
    return hashlib.sha256(value).digest()


@dataclass(frozen=True)
class WorkspaceCredential:
    """Stored verifier and immutable workspace scope."""

    principal: str
    workspace_id: str
    verifier: bytes = field(repr=False)

    @classmethod
    def create(
        cls, *, principal: str, workspace_id: str, credential: str
    ) -> WorkspaceCredential:
        if (
            not principal
            or not _is_workspace_identifier(workspace_id)
            or not credential
        ):
            raise ValueError("credential scope and value must be non-empty")
        return cls(
            principal=principal,
            workspace_id=workspace_id,
            verifier=_workspace_digest(principal, workspace_id, credential),
        )

    def matches(self, credential: str) -> bool:
        candidate = _workspace_digest(self.principal, self.workspace_id, credential)
        return hmac.compare_digest(self.verifier, candidate)


@dataclass(frozen=True)
class AdministratorCredential:
    """Stored verifier for one installation administrator."""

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


@dataclass(frozen=True)
class IssuedWorkspaceCredential:
    principal: str
    workspace_id: str
    credential: str = field(repr=False)

    def to_result(self) -> dict[str, object]:
        return {
            "workspace_id": self.workspace_id,
            "principal": self.principal,
            "credential": self.credential,
        }


def load_administrator_authority(path: Path) -> tuple[AdministratorCredential, ...]:
    """Load one protected administrator verifier from installation storage."""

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
    """Persist one administrator verifier once and verify it on resume."""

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


class WorkspaceAuthorityStore:
    """Own workspace credential generation, verification, and atomic persistence."""

    def __init__(
        self, path: Path | None, initial: Iterable[WorkspaceCredential] = ()
    ) -> None:
        self._path = None if path is None else Path(path)
        initial_credentials = tuple(initial)
        if len({item.workspace_id for item in initial_credentials}) != len(
            initial_credentials
        ):
            raise ValueError("initial workspace IDs must be unique")
        if self._path is not None and self._path.exists():
            if initial_credentials:
                raise ValueError(
                    "initial credentials cannot be combined with persisted authority"
                )
            self._credentials = self._load(self._path)
        else:
            credentials = {
                credential.workspace_id: credential
                for credential in initial_credentials
            }
            if self._path is not None:
                self._save(credentials)
            self._credentials = credentials

    def authenticate(self, credential: str) -> WorkspaceCredential | None:
        match: WorkspaceCredential | None = None
        for candidate in self._credentials.values():
            if candidate.matches(credential):
                match = candidate
        return match

    def create(self) -> IssuedWorkspaceCredential:
        workspace_id = self._new_identifier("workspace")
        principal = self._new_identifier("principal")
        credential = secrets.token_urlsafe(32)
        updated = dict(self._credentials)
        updated[workspace_id] = WorkspaceCredential.create(
            principal=principal,
            workspace_id=workspace_id,
            credential=credential,
        )
        self._save(updated)
        self._credentials = updated
        return IssuedWorkspaceCredential(principal, workspace_id, credential)

    def list(self) -> tuple[WorkspaceCredential, ...]:
        return tuple(self._credentials[key] for key in sorted(self._credentials.keys()))

    def rotate(self, workspace_id: str) -> IssuedWorkspaceCredential | None:
        current = self._credentials.get(workspace_id)
        if current is None:
            return None
        credential = secrets.token_urlsafe(32)
        updated = dict(self._credentials)
        updated[workspace_id] = WorkspaceCredential.create(
            principal=current.principal,
            workspace_id=current.workspace_id,
            credential=credential,
        )
        self._save(updated)
        self._credentials = updated
        return IssuedWorkspaceCredential(
            current.principal, current.workspace_id, credential
        )

    def close(self, workspace_id: str) -> WorkspaceCredential | None:
        credential = self._credentials.get(workspace_id)
        if credential is None:
            return None
        updated = dict(self._credentials)
        del updated[workspace_id]
        self._save(updated)
        self._credentials = updated
        return credential

    def _new_identifier(self, prefix: str) -> str:
        while True:
            identifier = f"{prefix}-{uuid.uuid4()}"
            if identifier not in self._credentials:
                return identifier

    @staticmethod
    def _load(path: Path) -> dict[str, WorkspaceCredential]:
        try:
            verify_private_directory(path.parent)
        except (OSError, ProtectedPathError) as error:
            raise RuntimeError(
                "workspace authority directory must have mode 0700"
            ) from error
        try:
            verify_private_file(path)
        except (OSError, ProtectedPathError) as error:
            raise RuntimeError(
                "workspace authority file must have mode 0600"
            ) from error
        try:
            document = json.loads(path.read_text(encoding="utf-8"))
            if not isinstance(document, dict) or document.get("version") != 1:
                raise ValueError
            records = document.get("workspaces")
            if not isinstance(records, list):
                raise TypeError
            credentials: dict[str, WorkspaceCredential] = {}
            for record in records:
                if not isinstance(record, dict):
                    raise TypeError
                principal = record.get("principal")
                workspace_id = record.get("workspace_id")
                verifier = record.get("verifier")
                if (
                    not isinstance(principal, str)
                    or not principal
                    or not _is_workspace_identifier(workspace_id)
                    or not isinstance(verifier, str)
                ):
                    raise ValueError
                verifier_bytes = bytes.fromhex(verifier)
                if len(verifier_bytes) != hashlib.sha256().digest_size:
                    raise ValueError
                if workspace_id in credentials:
                    raise ValueError
                credentials[workspace_id] = WorkspaceCredential(
                    principal, workspace_id, verifier_bytes
                )
            return credentials
        except (
            OSError,
            UnicodeError,
            json.JSONDecodeError,
            TypeError,
            ValueError,
        ) as error:
            raise RuntimeError("workspace authority file is invalid") from error

    def _save(self, credentials: Mapping[str, WorkspaceCredential]) -> None:
        if self._path is None:
            return
        try:
            ensure_private_directory(self._path.parent)
        except (OSError, ProtectedPathError) as error:
            raise RuntimeError(
                "workspace authority directory must have mode 0700"
            ) from error
        document = {
            "version": 1,
            "workspaces": [
                {
                    "principal": credential.principal,
                    "workspace_id": credential.workspace_id,
                    "verifier": credential.verifier.hex(),
                }
                for credential in (
                    credentials[key] for key in sorted(credentials.keys())
                )
            ],
        }
        payload = json.dumps(document, separators=(",", ":"), sort_keys=True) + "\n"
        temporary_path: Path | None = None
        try:
            with tempfile.NamedTemporaryFile(
                mode="w",
                encoding="utf-8",
                dir=self._path.parent,
                prefix=f".{self._path.name}.",
                delete=False,
            ) as temporary:
                temporary_path = Path(temporary.name)
                os.chmod(temporary.fileno(), 0o600)
                temporary.write(payload)
                temporary.flush()
                os.fsync(temporary.fileno())
            os.replace(temporary_path, self._path)
            directory_descriptor = os.open(self._path.parent, os.O_RDONLY)
            try:
                os.fsync(directory_descriptor)
            finally:
                os.close(directory_descriptor)
        finally:
            if temporary_path is not None and temporary_path.exists():
                temporary_path.unlink()
