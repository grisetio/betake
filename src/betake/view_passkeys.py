from __future__ import annotations

import contextlib
import fcntl
import hashlib
import hmac
import json
import os
import secrets
import stat
import uuid
from collections.abc import Callable, Iterator, Mapping
from dataclasses import dataclass, field, replace
from datetime import UTC, datetime
from enum import StrEnum
from pathlib import Path
from typing import Final, cast

from .protected_fs import (
    ProtectedPathError,
    ensure_private_directory,
    replace_private_file,
    verify_private_directory,
)
from .webauthn import (
    ALGORITHMS,
    WebAuthnError,
    assertion_challenge,
    assertion_id,
    b64url_decode,
    b64url_encode,
    verify_assertion,
    verify_registration,
)

LOCAL_RP_ID: Final = "localhost"
LINK_SECONDS: Final = 600.0
CHALLENGE_SECONDS: Final = 120.0
SETUP_CODE_LENGTH: Final = 6
CODE_ALPHABET: Final = "ABCDEFGHJKMNPQRSTUVWXYZ23456789"
SECRET_BYTES: Final = 32
USER_HANDLE_BYTES: Final = 32
STORE_VERSION: Final = 1
MAX_REGISTRATIONS: Final = 16
MAX_CHALLENGES: Final = 64
USER_NAME: Final = "viewer"
STORE_NAME: Final = "passkeys.json"
_LOCK_NAME: Final = "passkeys.lock"
_PROVIDERS: Final[dict[str, str]] = {
    "d548826e-79b4-db40-a3d8-11116f7e8349": "Bitwarden",
    "fbfc3007-154e-4ecc-8c0b-6e020557d7bd": "iCloud Keychain",
    "ea9b8d66-4d01-1d21-3ce4-b6b48cb575d4": "Google Password Manager",
    "adce0002-35bc-c60a-648b-0b25f1f05503": "Chrome on Mac",
    "bada5566-a7aa-401f-bd96-45619a55120d": "1Password",
    "08987058-cadc-4b81-b6e1-30de50dcbe96": "Windows Hello",
}


TAILNET_HELPER_ENV: Final = "LIVE_WEB_TAILNET_HELPER"
TAILNET_STATE_ENV: Final = "LIVE_WEB_TAILNET_STATE"
TAILNET_STATE_FILE: Final = "tailscaled.state"


def tailnet_configured(environ: Mapping[str, str]) -> bool:
    state = environ.get(TAILNET_STATE_ENV)
    return bool(state) and (Path(state) / TAILNET_STATE_FILE).is_file()


class SetupOperation(StrEnum):
    OPEN = "view.setup.open"
    STATUS = "view.setup.status"
    CONFIRM = "view.setup.confirm"
    LIST = "view.passkeys.list"
    REMOVE = "view.passkeys.remove"


class PasskeyError(Exception):
    pass


def provider_name(aaguid: bytes) -> str:
    if len(aaguid) != 16:
        return "passkey"
    return _PROVIDERS.get(str(uuid.UUID(bytes=aaguid)), "passkey")


def new_secret() -> str:
    return secrets.token_urlsafe(SECRET_BYTES)


def verifier_of(secret: str) -> str:
    return hashlib.sha256(secret.encode("ascii")).hexdigest()


def _keyed(secret: str, purpose: bytes, credential_id: bytes) -> bytes:
    return hmac.new(
        secret.encode("ascii"), purpose + credential_id, hashlib.sha256
    ).digest()


def registration_code(secret: str, credential_id: bytes) -> str:
    digest = _keyed(secret, b"live-web code\0", credential_id)
    return "".join(
        CODE_ALPHABET[byte % len(CODE_ALPHABET)] for byte in digest[:SETUP_CODE_LENGTH]
    )


def confirmation_proof(secret: str, credential_id: bytes) -> str:
    return _keyed(secret, b"live-web confirm\0", credential_id).hex()


@dataclass(frozen=True)
class Entry:
    id: bytes
    public_key: bytes
    aaguid: bytes
    sign_count: int
    backup_eligible: bool
    backup_state: bool
    transports: tuple[str, ...]
    label: str
    added: str

    @property
    def provider(self) -> str:
        return provider_name(self.aaguid)

    def to_json(self) -> dict[str, object]:
        return {
            "id": b64url_encode(self.id),
            "public_key": b64url_encode(self.public_key),
            "attestation_format": "none",
            "aaguid": b64url_encode(self.aaguid),
            "sign_count": self.sign_count,
            "backup_eligible": self.backup_eligible,
            "backup_state": self.backup_state,
            "transports": list(self.transports),
            "label": self.label,
            "added": self.added,
        }

    @classmethod
    def from_json(cls, value: object) -> Entry:
        if not isinstance(value, dict):
            raise PasskeyError("a stored passkey is malformed")
        item = cast("dict[str, object]", value)
        try:
            transports = item.get("transports") or []
            return cls(
                id=b64url_decode(item["id"]),
                public_key=b64url_decode(item["public_key"]),
                aaguid=b64url_decode(item["aaguid"]) if item.get("aaguid") else b"",
                sign_count=int(cast("int", item["sign_count"])),
                backup_eligible=item["backup_eligible"] is True,
                backup_state=item["backup_state"] is True,
                transports=tuple(
                    str(entry) for entry in cast("list[object]", transports)
                ),
                label=str(item["label"]),
                added=str(item["added"]),
            )
        except (KeyError, TypeError, ValueError, WebAuthnError) as error:
            raise PasskeyError("a stored passkey is malformed") from error


@dataclass(frozen=True)
class Record:
    rp_id: str
    user_handle: bytes
    credentials: tuple[Entry, ...]

    def find(self, credential_id: bytes) -> Entry | None:
        for entry in self.credentials:
            if hmac.compare_digest(entry.id, credential_id):
                return entry
        return None


class PasskeyStore:
    def __init__(self, directory: Path, rp_id: str = LOCAL_RP_ID) -> None:
        self._directory = directory
        self._rp_id = rp_id

    @property
    def path(self) -> Path:
        return self._directory / STORE_NAME

    def _empty(self) -> Record:
        return Record(self._rp_id, b"", ())

    def load(self) -> Record:
        try:
            verify_private_directory(self._directory)
        except FileNotFoundError:
            return self._empty()
        except ProtectedPathError as error:
            raise PasskeyError(str(error)) from error
        try:
            descriptor = os.open(self.path, os.O_RDONLY | os.O_NOFOLLOW)
        except FileNotFoundError:
            return self._empty()
        except OSError as error:
            raise PasskeyError(f"the passkey store is unreadable: {error}") from error
        with os.fdopen(descriptor, "rb") as handle:
            metadata = os.fstat(handle.fileno())
            if not stat.S_ISREG(metadata.st_mode) or metadata.st_mode & 0o077:
                raise PasskeyError(
                    f"the passkey store {self.path} must be closed to group and others"
                )
            try:
                document = json.loads(handle.read())
            except ValueError as error:
                raise PasskeyError("the passkey store is unreadable") from error
        if not isinstance(document, dict) or document.get("version") != STORE_VERSION:
            raise PasskeyError("the passkey store has an unknown version")
        if document.get("rp_id") != self._rp_id:
            return self._empty()
        entries = document.get("credentials") or []
        if not isinstance(entries, list):
            raise PasskeyError("the passkey store is malformed")
        handle_value = document.get("user_handle")
        try:
            user_handle = b64url_decode(handle_value) if handle_value else b""
        except WebAuthnError as error:
            raise PasskeyError("the passkey store is malformed") from error
        return Record(
            self._rp_id,
            user_handle,
            tuple(Entry.from_json(entry) for entry in cast("list[object]", entries)),
        )

    @contextlib.contextmanager
    def _locked(self) -> Iterator[None]:
        ensure_private_directory(self._directory)
        descriptor = os.open(
            self._directory / _LOCK_NAME,
            os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW,
            0o600,
        )
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX)
            yield
        finally:
            os.close(descriptor)

    def _write(self, record: Record) -> None:
        document = {
            "version": STORE_VERSION,
            "rp_id": record.rp_id,
            "user_handle": b64url_encode(record.user_handle),
            "credentials": [entry.to_json() for entry in record.credentials],
        }
        replace_private_file(
            self.path, (json.dumps(document, indent=2) + "\n").encode("utf-8")
        )

    def _update(self, change: Callable[[Record], Record]) -> Record:
        with self._locked():
            record = self.load()
            if not record.user_handle:
                record = replace(
                    record, user_handle=secrets.token_bytes(USER_HANDLE_BYTES)
                )
            record = change(record)
            self._write(record)
            return record

    def user_handle(self) -> bytes:
        record = self.load()
        if record.user_handle:
            return record.user_handle
        return self._update(lambda current: current).user_handle

    def add(self, entry: Entry) -> None:
        def added(record: Record) -> Record:
            if record.find(entry.id) is not None:
                raise PasskeyError("this passkey is already registered")
            return replace(record, credentials=(*record.credentials, entry))

        self._update(added)

    def remove(self, credential_id: bytes) -> None:
        def removed(record: Record) -> Record:
            if record.find(credential_id) is None:
                raise PasskeyError("no registered passkey has this ID")
            return replace(
                record,
                credentials=tuple(
                    entry
                    for entry in record.credentials
                    if not hmac.compare_digest(entry.id, credential_id)
                ),
            )

        self._update(removed)

    def used(self, credential_id: bytes, sign_count: int, backup_state: bool) -> None:
        def counted(record: Record) -> Record:
            return replace(
                record,
                credentials=tuple(
                    replace(entry, sign_count=sign_count, backup_state=backup_state)
                    if hmac.compare_digest(entry.id, credential_id)
                    else entry
                    for entry in record.credentials
                ),
            )

        self._update(counted)


class RegistrationState(StrEnum):
    WAITING = "waiting"
    SUBMITTED = "submitted"
    STORED = "stored"
    REFUSED = "refused"


@dataclass
class _Registration:
    expires: float
    secret: str | None = None
    challenge: bytes | None = None
    user_handle: bytes = b""
    used: bool = False
    state: RegistrationState = RegistrationState.WAITING
    pending: Entry | None = None


@dataclass(frozen=True)
class _Challenge:
    handoff: str
    expires: float


@dataclass
class _Holder:
    cookie: bytes
    credential_id: bytes


@dataclass
class _Handoff:
    holder: _Holder | None = None


class AssertionRefused(Exception):
    pass


@dataclass
class LocalGate:
    store: PasskeyStore
    clock: Callable[[], float]
    on_revoked: Callable[[str], None] = field(default=lambda name: None)
    _registrations: dict[str, _Registration] = field(default_factory=dict)
    _challenges: dict[bytes, _Challenge] = field(default_factory=dict)
    _handoffs: dict[str, _Handoff] = field(default_factory=dict)

    def _sweep(self) -> None:
        now = self.clock()
        for key, registration in tuple(self._registrations.items()):
            if now >= registration.expires:
                del self._registrations[key]
        for key, pending in tuple(self._challenges.items()):
            if now >= pending.expires:
                del self._challenges[key]

    def has_credentials(self) -> bool:
        return bool(self.store.load().credentials)

    @property
    def registering(self) -> bool:
        self._sweep()
        return bool(self._registrations)

    def open_registration(self, verifier: str) -> float:
        self._sweep()
        if len(verifier) != 64 or any(c not in "0123456789abcdef" for c in verifier):
            raise PasskeyError("the registration verifier is malformed")
        if verifier in self._registrations:
            raise PasskeyError("this registration is already open")
        if len(self._registrations) >= MAX_REGISTRATIONS:
            raise PasskeyError("too many registration links are open")
        expires = self.clock() + LINK_SECONDS
        self._registrations[verifier] = _Registration(expires)
        return expires

    def registration_status(self, verifier: str) -> Mapping[str, object]:
        self._sweep()
        registration = self._registrations.get(verifier)
        if registration is None:
            return {"state": "expired"}
        status: dict[str, object] = {"state": registration.state.value}
        if registration.pending is not None:
            status["credential_id"] = b64url_encode(registration.pending.id)
            status["provider"] = registration.pending.provider
            status["label"] = registration.pending.label
        return status

    def confirm_registration(
        self, verifier: str, proof: str | None, label: str
    ) -> RegistrationState:
        self._sweep()
        registration = self._registrations.get(verifier)
        if (
            registration is None
            or registration.state is not RegistrationState.SUBMITTED
            or registration.pending is None
            or registration.secret is None
        ):
            raise PasskeyError("nothing is waiting for confirmation")
        pending, registration.pending = registration.pending, None
        expected = confirmation_proof(registration.secret, pending.id)
        if proof is None or not hmac.compare_digest(proof, expected):
            registration.state = RegistrationState.REFUSED
            return registration.state
        self.store.add(replace(pending, label=label or pending.label))
        registration.state = RegistrationState.STORED
        return registration.state

    def _by_token(self, token: str) -> tuple[str, _Registration] | None:
        self._sweep()
        try:
            verifier = verifier_of(token)
        except UnicodeEncodeError:
            return None
        registration = self._registrations.get(verifier)
        if registration is None:
            return None
        return verifier, registration

    def registration_usable(self, token: str) -> bool:
        found = self._by_token(token)
        return found is not None and not found[1].used

    def creation_options(self, token: str) -> Mapping[str, object]:
        found = self._by_token(token)
        if found is None or found[1].used:
            raise PasskeyError("this link has expired or was already used")
        registration = found[1]
        registration.secret = token
        registration.challenge = secrets.token_bytes(32)
        registration.user_handle = self.store.user_handle()
        record = self.store.load()
        return {
            "publicKey": {
                "rp": {"id": LOCAL_RP_ID, "name": LOCAL_RP_ID},
                "user": {
                    "id": b64url_encode(registration.user_handle),
                    "name": USER_NAME,
                    "displayName": USER_NAME,
                },
                "challenge": b64url_encode(registration.challenge),
                "pubKeyCredParams": [
                    {"type": "public-key", "alg": int(algorithm)}
                    for algorithm in ALGORITHMS
                ],
                "timeout": int(CHALLENGE_SECONDS * 1000),
                "excludeCredentials": [
                    {"type": "public-key", "id": b64url_encode(entry.id)}
                    for entry in record.credentials
                ],
                "authenticatorSelection": {
                    "residentKey": "required",
                    "requireResidentKey": True,
                    "userVerification": "required",
                },
                "attestation": "none",
            }
        }

    def submit_credential(
        self, token: str, credential: Mapping[str, object], origin: str, device: str
    ) -> str:
        found = self._by_token(token)
        registration = None if found is None else found[1]
        challenge = None if registration is None else registration.challenge
        if registration is None or registration.used or challenge is None:
            raise PasskeyError("this link has expired or was already used")
        registration.used = True
        registration.challenge = None
        try:
            registered = verify_registration(
                credential, challenge=challenge, origin=origin, rp_id=LOCAL_RP_ID
            )
        except WebAuthnError:
            registration.state = RegistrationState.REFUSED
            raise
        if self.store.load().find(registered.credential_id) is not None:
            registration.state = RegistrationState.REFUSED
            raise PasskeyError("this passkey is already registered")
        registration.pending = Entry(
            id=registered.credential_id,
            public_key=registered.public_key,
            aaguid=registered.aaguid,
            sign_count=registered.sign_count,
            backup_eligible=registered.backup_eligible,
            backup_state=registered.backup_state,
            transports=registered.transports,
            label=f"{provider_name(registered.aaguid)} on {device}",
            added=datetime.now(UTC).isoformat(timespec="seconds"),
        )
        registration.state = RegistrationState.SUBMITTED
        return registration_code(token, registered.credential_id)

    def registration_state(self, token: str) -> RegistrationState | None:
        found = self._by_token(token)
        return None if found is None else found[1].state

    def open(self, name: str) -> None:
        self._handoffs.setdefault(name, _Handoff())

    def close(self, name: str) -> None:
        self._handoffs.pop(name, None)
        for key, pending in tuple(self._challenges.items()):
            if pending.handoff == name:
                del self._challenges[key]

    def assertion_options(self, name: str) -> Mapping[str, object]:
        self._sweep()
        if name not in self._handoffs:
            raise PasskeyError("this handoff is not open")
        if len(self._challenges) >= MAX_CHALLENGES:
            raise PasskeyError("too many passkey requests are open")
        challenge = secrets.token_bytes(32)
        self._challenges[challenge] = _Challenge(name, self.clock() + CHALLENGE_SECONDS)
        return {
            "publicKey": {
                "challenge": b64url_encode(challenge),
                "rpId": LOCAL_RP_ID,
                "timeout": int(CHALLENGE_SECONDS * 1000),
                "userVerification": "required",
            }
        }

    def assert_view(
        self, name: str, credential: Mapping[str, object], origin: str
    ) -> str:
        self._sweep()
        try:
            challenge = assertion_challenge(credential)
            credential_id = assertion_id(credential)
        except WebAuthnError as error:
            raise AssertionRefused(str(error)) from error
        pending = self._challenges.pop(challenge, None)
        state = self._handoffs.get(name)
        if pending is None or pending.handoff != name or state is None:
            raise AssertionRefused(
                "this passkey request expired or was already answered"
            )
        record = self.store.load()
        entry = record.find(credential_id)
        if entry is None or not record.user_handle:
            raise AssertionRefused("this passkey is not registered")
        try:
            asserted = verify_assertion(
                credential,
                challenge=challenge,
                origin=origin,
                rp_id=LOCAL_RP_ID,
                user_handle=record.user_handle,
                stored_key=entry.public_key,
                stored_count=entry.sign_count,
                backup_eligible=entry.backup_eligible,
            )
        except WebAuthnError as error:
            raise AssertionRefused(str(error)) from error
        self.store.used(entry.id, asserted.sign_count, asserted.backup_state)
        replaced = state.holder is not None
        issued = secrets.token_urlsafe(SECRET_BYTES)
        state.holder = _Holder(
            hashlib.sha256(issued.encode("ascii")).digest(), entry.id
        )
        if replaced:
            self.on_revoked(name)
        return issued

    @staticmethod
    def _presents(holder: _Holder, cookie: str | None) -> bool:
        if cookie is None:
            return False
        try:
            presented = hashlib.sha256(cookie.encode("ascii")).digest()
        except UnicodeEncodeError:
            return False
        return hmac.compare_digest(presented, holder.cookie)

    def holds(self, name: str, cookie: str | None) -> bool:
        state = self._handoffs.get(name)
        if (
            state is None
            or state.holder is None
            or not self._presents(state.holder, cookie)
        ):
            return False
        if self.store.load().find(state.holder.credential_id) is None:
            state.holder = None
            self.on_revoked(name)
            return False
        return True

    def release(self, name: str, cookie: str | None) -> bool:
        if not self.holds(name, cookie):
            return False
        self._handoffs[name].holder = None
        self.on_revoked(name)
        return True

    def listed(self) -> list[dict[str, object]]:
        return [
            {
                "id": b64url_encode(entry.id),
                "label": entry.label,
                "provider": entry.provider,
                "added": entry.added,
            }
            for entry in self.store.load().credentials
        ]

    def remove(self, credential_id: bytes) -> None:
        self.store.remove(credential_id)
        for name, state in self._handoffs.items():
            if state.holder is not None and hmac.compare_digest(
                state.holder.credential_id, credential_id
            ):
                state.holder = None
                self.on_revoked(name)
