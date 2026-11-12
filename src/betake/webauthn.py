from __future__ import annotations

import base64
import binascii
import hashlib
import hmac
import json
import struct
from collections.abc import Mapping
from dataclasses import dataclass
from enum import IntEnum, IntFlag
from typing import Final, cast

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import ec, padding, rsa

MAX_CREDENTIAL_ID_BYTES: Final = 1023
_CBOR_DEPTH: Final = 16
_AAGUID_BYTES: Final = 16


class WebAuthnError(Exception):
    pass


class Flag(IntFlag):
    USER_PRESENT = 0x01
    USER_VERIFIED = 0x04
    BACKUP_ELIGIBLE = 0x08
    BACKUP_STATE = 0x10
    ATTESTED = 0x40
    EXTENSIONS = 0x80


class Algorithm(IntEnum):
    ES256 = -7
    RS256 = -257


ALGORITHMS: Final = (Algorithm.ES256, Algorithm.RS256)


def b64url_decode(text: object) -> bytes:
    if not isinstance(text, str) or not text or "=" in text:
        raise WebAuthnError("expected unpadded base64url")
    try:
        return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))
    except (binascii.Error, ValueError) as error:
        raise WebAuthnError("expected unpadded base64url") from error


def b64url_encode(raw: bytes) -> str:
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode("ascii")


def _cbor(data: bytes, offset: int, depth: int) -> tuple[object, int]:
    if depth > _CBOR_DEPTH:
        raise WebAuthnError("CBOR nests too deeply")
    if offset >= len(data):
        raise WebAuthnError("CBOR ends early")
    initial = data[offset]
    offset += 1
    major, info = initial >> 5, initial & 0x1F
    if info < 24:
        argument = info
    elif info in (24, 25, 26, 27):
        size = 1 << (info - 24)
        if offset + size > len(data):
            raise WebAuthnError("CBOR ends early")
        argument = int.from_bytes(data[offset : offset + size], "big")
        offset += size
    else:
        raise WebAuthnError("indefinite or reserved CBOR lengths are not accepted")
    if major == 0:
        return argument, offset
    if major == 1:
        return -1 - argument, offset
    if major in (2, 3):
        end = offset + argument
        if end > len(data):
            raise WebAuthnError("CBOR ends early")
        chunk = data[offset:end]
        if major == 2:
            return chunk, end
        try:
            return chunk.decode("utf-8"), end
        except UnicodeDecodeError as error:
            raise WebAuthnError("CBOR text is not UTF-8") from error
    if major == 4:
        items: list[object] = []
        for _ in range(argument):
            item, offset = _cbor(data, offset, depth + 1)
            items.append(item)
        return items, offset
    if major == 5:
        mapping: dict[object, object] = {}
        for _ in range(argument):
            key, offset = _cbor(data, offset, depth + 1)
            if not isinstance(key, (int, str)) or key in mapping:
                raise WebAuthnError("CBOR map keys must be unique integers or text")
            mapping[key], offset = _cbor(data, offset, depth + 1)
        return mapping, offset
    if major == 7 and info in (20, 21, 22):
        return {20: False, 21: True, 22: None}[info], offset
    raise WebAuthnError("unsupported CBOR item")


def cbor_decode(data: bytes, offset: int = 0) -> tuple[object, int]:
    return _cbor(data, offset, 0)


@dataclass(frozen=True)
class AuthenticatorData:
    rp_id_hash: bytes
    flags: Flag
    sign_count: int
    aaguid: bytes = b""
    credential_id: bytes = b""
    public_key: bytes = b""

    @classmethod
    def parse(cls, raw: bytes) -> AuthenticatorData:
        if len(raw) < 37:
            raise WebAuthnError("authenticator data is too short")
        flags = Flag(raw[32])
        (sign_count,) = struct.unpack(">I", raw[33:37])
        if Flag.ATTESTED not in flags:
            if Flag.EXTENSIONS not in flags and len(raw) != 37:
                raise WebAuthnError("authenticator data has trailing bytes")
            return cls(raw[:32], flags, sign_count)
        start = 37 + _AAGUID_BYTES + 2
        if len(raw) < start:
            raise WebAuthnError("attested credential data is too short")
        aaguid = raw[37 : 37 + _AAGUID_BYTES]
        (length,) = struct.unpack(">H", raw[37 + _AAGUID_BYTES : start])
        if length > MAX_CREDENTIAL_ID_BYTES or start + length > len(raw):
            raise WebAuthnError("the credential ID has an invalid length")
        credential_id = raw[start : start + length]
        _, end = cbor_decode(raw, start + length)
        if Flag.EXTENSIONS not in flags and end != len(raw):
            raise WebAuthnError("authenticator data has trailing bytes")
        return cls(
            raw[:32],
            flags,
            sign_count,
            aaguid,
            credential_id,
            raw[start + length : end],
        )


def _int_key(key: Mapping[object, object], label: int) -> object:
    return key.get(label)


def public_key(
    cose: bytes,
) -> tuple[Algorithm, ec.EllipticCurvePublicKey | rsa.RSAPublicKey]:
    decoded, end = cbor_decode(cose)
    if end != len(cose) or not isinstance(decoded, dict):
        raise WebAuthnError("the credential public key is not a COSE key")
    key = cast("dict[object, object]", decoded)
    kty, alg = _int_key(key, 1), _int_key(key, 3)
    if kty == 2 and alg == Algorithm.ES256:
        x, y = _int_key(key, -2), _int_key(key, -3)
        if (
            _int_key(key, -1) != 1
            or not isinstance(x, bytes)
            or not isinstance(y, bytes)
            or len(x) != 32
            or len(y) != 32
        ):
            raise WebAuthnError("the ES256 key is not a P-256 point")
        try:
            point = ec.EllipticCurvePublicKey.from_encoded_point(
                ec.SECP256R1(), b"\x04" + x + y
            )
        except ValueError as error:
            raise WebAuthnError("the ES256 key is not on the curve") from error
        return Algorithm.ES256, point
    if kty == 3 and alg == Algorithm.RS256:
        n, e = _int_key(key, -1), _int_key(key, -2)
        if not isinstance(n, bytes) or not isinstance(e, bytes):
            raise WebAuthnError("the RS256 key is malformed")
        modulus = int.from_bytes(n, "big")
        if modulus.bit_length() < 2048:
            raise WebAuthnError("the RS256 key is shorter than 2048 bits")
        return Algorithm.RS256, rsa.RSAPublicNumbers(
            int.from_bytes(e, "big"), modulus
        ).public_key()
    raise WebAuthnError("only ES256 and RS256 passkeys are accepted")


def _client_data(raw: bytes, kind: str, challenge: bytes, origin: str) -> None:
    try:
        data = json.loads(raw)
    except ValueError as error:
        raise WebAuthnError("client data is not JSON") from error
    if not isinstance(data, dict):
        raise WebAuthnError("client data is not an object")
    if data.get("type") != kind:
        raise WebAuthnError(f"client data type is not {kind}")
    if not hmac.compare_digest(b64url_decode(data.get("challenge")), challenge):
        raise WebAuthnError("the challenge does not match")
    if data.get("origin") != origin:
        raise WebAuthnError("the origin does not match")
    if data.get("crossOrigin") is True:
        raise WebAuthnError("cross-origin ceremonies are not accepted")


def _flags(data: AuthenticatorData, rp_id: str) -> None:
    if not hmac.compare_digest(
        data.rp_id_hash, hashlib.sha256(rp_id.encode("ascii")).digest()
    ):
        raise WebAuthnError("the RP ID hash does not match")
    if Flag.USER_PRESENT not in data.flags:
        raise WebAuthnError("the authenticator reported no user presence")
    if Flag.USER_VERIFIED not in data.flags:
        raise WebAuthnError("the authenticator reported no user verification")
    if Flag.BACKUP_STATE in data.flags and Flag.BACKUP_ELIGIBLE not in data.flags:
        raise WebAuthnError("backup state is set without backup eligibility")


def _response(credential: Mapping[str, object]) -> Mapping[str, object]:
    if credential.get("type") != "public-key":
        raise WebAuthnError("the credential is not a public key credential")
    response = credential.get("response")
    if not isinstance(response, dict):
        raise WebAuthnError("the credential has no response")
    return cast("Mapping[str, object]", response)


@dataclass(frozen=True)
class Registered:
    credential_id: bytes
    public_key: bytes
    aaguid: bytes
    sign_count: int
    backup_eligible: bool
    backup_state: bool
    transports: tuple[str, ...]


def verify_registration(
    credential: Mapping[str, object], *, challenge: bytes, origin: str, rp_id: str
) -> Registered:
    response = _response(credential)
    _client_data(
        b64url_decode(response.get("clientDataJSON")),
        "webauthn.create",
        challenge,
        origin,
    )
    encoded = b64url_decode(response.get("attestationObject"))
    attestation, end = cbor_decode(encoded)
    if end != len(encoded) or not isinstance(attestation, dict):
        raise WebAuthnError("the attestation object is not a map")
    statement = cast("dict[object, object]", attestation)
    if statement.get("fmt") != "none" or statement.get("attStmt") != {}:
        raise WebAuthnError("only attestation none is accepted")
    raw_data = statement.get("authData")
    if not isinstance(raw_data, bytes):
        raise WebAuthnError("the attestation object has no authenticator data")
    data = AuthenticatorData.parse(raw_data)
    _flags(data, rp_id)
    if Flag.ATTESTED not in data.flags or not data.credential_id:
        raise WebAuthnError("the authenticator returned no credential")
    if b64url_decode(credential.get("rawId")) != data.credential_id:
        raise WebAuthnError("the credential ID does not match its authenticator data")
    public_key(data.public_key)
    transports = response.get("transports", [])
    if not isinstance(transports, list) or not all(
        isinstance(item, str) for item in transports
    ):
        transports = []
    return Registered(
        data.credential_id,
        data.public_key,
        data.aaguid,
        data.sign_count,
        Flag.BACKUP_ELIGIBLE in data.flags,
        Flag.BACKUP_STATE in data.flags,
        tuple(cast("list[str]", transports)),
    )


@dataclass(frozen=True)
class Asserted:
    credential_id: bytes
    sign_count: int
    backup_state: bool


def assertion_id(credential: Mapping[str, object]) -> bytes:
    return b64url_decode(credential.get("rawId"))


def assertion_challenge(credential: Mapping[str, object]) -> bytes:
    response = _response(credential)
    try:
        data = json.loads(b64url_decode(response.get("clientDataJSON")))
    except ValueError as error:
        raise WebAuthnError("client data is not JSON") from error
    if not isinstance(data, dict):
        raise WebAuthnError("client data is not an object")
    return b64url_decode(data.get("challenge"))


def verify_assertion(
    credential: Mapping[str, object],
    *,
    challenge: bytes,
    origin: str,
    rp_id: str,
    user_handle: bytes,
    stored_key: bytes,
    stored_count: int,
    backup_eligible: bool,
) -> Asserted:
    response = _response(credential)
    client_raw = b64url_decode(response.get("clientDataJSON"))
    _client_data(client_raw, "webauthn.get", challenge, origin)
    handle = response.get("userHandle")
    if handle is None or not hmac.compare_digest(b64url_decode(handle), user_handle):
        raise WebAuthnError("the passkey belongs to another user")
    raw_data = b64url_decode(response.get("authenticatorData"))
    data = AuthenticatorData.parse(raw_data)
    _flags(data, rp_id)
    if (Flag.BACKUP_ELIGIBLE in data.flags) != backup_eligible:
        raise WebAuthnError("the passkey's backup eligibility changed")
    algorithm, key = public_key(stored_key)
    signed = raw_data + hashlib.sha256(client_raw).digest()
    signature = b64url_decode(response.get("signature"))
    try:
        if algorithm is Algorithm.ES256:
            cast("ec.EllipticCurvePublicKey", key).verify(
                signature, signed, ec.ECDSA(hashes.SHA256())
            )
        else:
            cast("rsa.RSAPublicKey", key).verify(
                signature, signed, padding.PKCS1v15(), hashes.SHA256()
            )
    except InvalidSignature as error:
        raise WebAuthnError("the signature does not verify") from error
    if (data.sign_count or stored_count) and data.sign_count <= stored_count:
        raise WebAuthnError("the passkey's sign count did not increase")
    return Asserted(
        assertion_id(credential), data.sign_count, Flag.BACKUP_STATE in data.flags
    )
