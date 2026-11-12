from __future__ import annotations

import hashlib
import json
import os
import struct
from collections.abc import Mapping
from dataclasses import dataclass, field
from typing import cast

from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import ec

from live_web.webauthn import Flag, b64url_decode, b64url_encode

BITWARDEN: bytes = bytes.fromhex("d548826e79b4db40a3d811116f7e8349")


def cbor(value: object) -> bytes:
    def head(major: int, length: int) -> bytes:
        if length < 24:
            return bytes([major << 5 | length])
        if length < 0x100:
            return bytes([major << 5 | 24, length])
        if length < 0x10000:
            return bytes([major << 5 | 25]) + struct.pack(">H", length)
        return bytes([major << 5 | 26]) + struct.pack(">I", length)

    if isinstance(value, bool):
        return bytes([0xF5 if value else 0xF4])
    if isinstance(value, int):
        return head(0, value) if value >= 0 else head(1, -1 - value)
    if isinstance(value, bytes):
        return head(2, len(value)) + value
    if isinstance(value, str):
        encoded = value.encode("utf-8")
        return head(3, len(encoded)) + encoded
    if isinstance(value, list):
        items = cast("list[object]", value)
        return head(4, len(items)) + b"".join(cbor(item) for item in items)
    if isinstance(value, dict):
        entries = cast("dict[object, object]", value)
        return head(5, len(entries)) + b"".join(
            cbor(key) + cbor(item) for key, item in entries.items()
        )
    raise TypeError(f"cannot encode {value!r}")


@dataclass
class Ceremony:
    origin: str
    rp_id: str = "localhost"
    flags: Flag = Flag.USER_PRESENT | Flag.USER_VERIFIED
    count: int | None = None


@dataclass
class SoftwareAuthenticator:
    aaguid: bytes = BITWARDEN
    key: ec.EllipticCurvePrivateKey = field(
        default_factory=lambda: ec.generate_private_key(ec.SECP256R1())
    )
    credential_id: bytes = field(default_factory=lambda: os.urandom(16))
    user_handle: bytes = b""
    count: int = 0

    def _cose(self) -> bytes:
        numbers = self.key.public_key().public_numbers()
        return cbor(
            {
                1: 2,
                3: -7,
                -1: 1,
                -2: numbers.x.to_bytes(32, "big"),
                -3: numbers.y.to_bytes(32, "big"),
            }
        )

    def _client_data(self, kind: str, challenge: str, origin: str) -> bytes:
        return json.dumps(
            {
                "type": kind,
                "challenge": challenge,
                "origin": origin,
                "crossOrigin": False,
            }
        ).encode("utf-8")

    def _counted(self, ceremony: Ceremony) -> int:
        if ceremony.count is not None:
            return ceremony.count
        return self.count

    def create(
        self, options: Mapping[str, object], ceremony: Ceremony
    ) -> dict[str, object]:
        public = cast("Mapping[str, object]", options["publicKey"])
        user = cast("Mapping[str, object]", public["user"])
        self.user_handle = b64url_decode(user["id"])
        client = self._client_data(
            "webauthn.create", cast("str", public["challenge"]), ceremony.origin
        )
        data = (
            hashlib.sha256(ceremony.rp_id.encode("ascii")).digest()
            + bytes([int(ceremony.flags | Flag.ATTESTED)])
            + struct.pack(">I", self._counted(ceremony))
            + self.aaguid
            + struct.pack(">H", len(self.credential_id))
            + self.credential_id
            + self._cose()
        )
        attestation = cbor({"fmt": "none", "attStmt": {}, "authData": data})
        return {
            "id": b64url_encode(self.credential_id),
            "rawId": b64url_encode(self.credential_id),
            "type": "public-key",
            "response": {
                "clientDataJSON": b64url_encode(client),
                "attestationObject": b64url_encode(attestation),
                "transports": ["internal", "hybrid"],
            },
        }

    def get(
        self, options: Mapping[str, object], ceremony: Ceremony
    ) -> dict[str, object]:
        public = cast("Mapping[str, object]", options["publicKey"])
        if ceremony.count is None:
            self.count += 1
        client = self._client_data(
            "webauthn.get", cast("str", public["challenge"]), ceremony.origin
        )
        data = (
            hashlib.sha256(ceremony.rp_id.encode("ascii")).digest()
            + bytes([int(ceremony.flags)])
            + struct.pack(">I", self._counted(ceremony))
        )
        signature = self.key.sign(
            data + hashlib.sha256(client).digest(), ec.ECDSA(hashes.SHA256())
        )
        return {
            "id": b64url_encode(self.credential_id),
            "rawId": b64url_encode(self.credential_id),
            "type": "public-key",
            "response": {
                "clientDataJSON": b64url_encode(client),
                "authenticatorData": b64url_encode(data),
                "signature": b64url_encode(signature),
                "userHandle": b64url_encode(self.user_handle),
            },
        }
