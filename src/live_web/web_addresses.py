from __future__ import annotations

import ipaddress
import re
import unicodedata
from typing import Final
from urllib.parse import urlsplit

WEB_SCHEMES: Final = frozenset({"http", "https"})
DEFAULT_PORTS: Final = {"http": 80, "https": 443}
MAX_LABEL_LENGTH: Final = 63
MAX_HOST_LENGTH: Final = 253

_SCHEME: Final = re.compile(
    r"(?P<scheme>[A-Za-z][A-Za-z0-9+.-]*):(?P<rest>.*)", re.DOTALL
)
_NAME: Final = re.compile(r"[A-Za-z0-9_.-]+")
_PORT: Final = re.compile(r"[1-9][0-9]{0,4}")
_NUMERIC_LABEL: Final = re.compile(r"[0-9]+|0x[0-9a-f]*")
_DOTTED_QUAD_PART: Final = re.compile(r"0|[1-9][0-9]{0,2}")
_IPV6: Final = re.compile(r"[0-9a-f:]+")
_AUTHORITY_END: Final = re.compile(r"[/?#]")

NOT_WEB: Final = (
    "write an address that starts with http:// or https://; other schemes such "
    "as javascript: or data: are not opened"
)
BACKSLASH: Final = "write the address with forward slashes only, without a backslash"
UNPRINTABLE: Final = (
    "write the address without spaces, line breaks or control characters; "
    "percent-encode a space in the path or query as %20"
)
USERINFO: Final = "write the address without a user name or password before the host"
NON_ASCII_HOST: Final = (
    "write the host in ASCII, with xn-- labels for a non-ASCII name as the "
    "browser's address bar shows it"
)
HOST_CHARACTERS: Final = (
    "write the host with only letters, digits, hyphens, underscores and dots, "
    "without percent-escapes"
)
EMPTY_LABEL: Final = (
    "write the host without empty parts such as a leading dot or two dots in a row"
)
LONG_HOST: Final = "write a host whose parts DNS allows: 63 characters each, 253 in all"
NUMERIC_HOST: Final = (
    "write an IPv4 address as four decimal numbers without leading zeros, "
    "such as 127.0.0.1"
)
IPV6_FORM: Final = (
    "write an IPv6 address in its shortest lowercase form without a zone or "
    "dotted part, such as [::1]"
)
PORT_FORM: Final = "write the port as a plain number from 1 to 65535"
INCOMPLETE: Final = "write the address in full, such as https://example.com/path"


class UnsafeUrl(ValueError):
    pass


def canonical_url(value: str) -> str:
    if "\\" in value:
        raise UnsafeUrl(BACKSLASH)
    if any(_unprintable(character) for character in value):
        raise UnsafeUrl(UNPRINTABLE)
    match = _SCHEME.fullmatch(value)
    if match is None:
        raise UnsafeUrl(INCOMPLETE)
    scheme = match["scheme"].lower()
    if scheme not in WEB_SCHEMES:
        raise UnsafeUrl(NOT_WEB)
    rest = match["rest"]
    if not rest.startswith("//"):
        raise UnsafeUrl(INCOMPLETE)
    remainder = rest[2:]
    end = _AUTHORITY_END.search(remainder)
    authority = remainder if end is None else remainder[: end.start()]
    tail = "" if end is None else remainder[end.start() :]
    if "@" in authority:
        raise UnsafeUrl(USERINFO)
    host, port = _split_authority(scheme, authority)
    canonical = f"{scheme}://{host}{port}{tail if tail.startswith('/') else '/' + tail}"
    _require_same_python_parse(canonical, host, port)
    return canonical


def _unprintable(character: str) -> bool:
    return character.isspace() or unicodedata.category(character) in {"Cc", "Cf"}


def _split_authority(scheme: str, authority: str) -> tuple[str, str]:
    if authority.startswith("["):
        closing = authority.find("]")
        if closing < 0:
            raise UnsafeUrl(IPV6_FORM)
        host = _ipv6_host(authority[1:closing])
        after = authority[closing + 1 :]
        if after and not after.startswith(":"):
            raise UnsafeUrl(IPV6_FORM)
        raw_port = after[1:] if after else None
    else:
        name, separator, port_text = authority.partition(":")
        host = _name_host(name)
        raw_port = port_text if separator else None
    return host, _port_suffix(scheme, raw_port)


def _ipv6_host(text: str) -> str:
    lowered = text.lower()
    if not _IPV6.fullmatch(lowered):
        raise UnsafeUrl(IPV6_FORM)
    try:
        address = ipaddress.IPv6Address(lowered)
    except ValueError:
        raise UnsafeUrl(IPV6_FORM) from None
    if _whatwg_ipv6(address) != lowered:
        raise UnsafeUrl(IPV6_FORM)
    return f"[{lowered}]"


def _whatwg_ipv6(address: ipaddress.IPv6Address) -> str:
    pieces = [int.from_bytes(address.packed[i : i + 2]) for i in range(0, 16, 2)]
    start, length = -1, 1
    index = 0
    while index < len(pieces):
        end = index
        while end < len(pieces) and pieces[end] == 0:
            end += 1
        if end - index > length:
            start, length = index, end - index
        index = max(end, index + 1)
    hexed = [f"{piece:x}" for piece in pieces]
    if start < 0:
        return ":".join(hexed)
    return ":".join(hexed[:start]) + "::" + ":".join(hexed[start + length :])


def _name_host(name: str) -> str:
    if not name:
        raise UnsafeUrl(INCOMPLETE)
    if not name.isascii():
        raise UnsafeUrl(NON_ASCII_HOST)
    if not _NAME.fullmatch(name):
        raise UnsafeUrl(HOST_CHARACTERS)
    host = name.lower()
    labels = host.split(".")
    if labels[-1] == "":
        labels.pop()
    if not labels or any(label == "" for label in labels):
        raise UnsafeUrl(EMPTY_LABEL)
    if len(host) > MAX_HOST_LENGTH or any(
        len(label) > MAX_LABEL_LENGTH for label in labels
    ):
        raise UnsafeUrl(LONG_HOST)
    if _NUMERIC_LABEL.fullmatch(labels[-1]) and not _is_dotted_quad(host):
        raise UnsafeUrl(NUMERIC_HOST)
    return host


def _is_dotted_quad(host: str) -> bool:
    parts = host.split(".")
    return len(parts) == 4 and all(
        _DOTTED_QUAD_PART.fullmatch(part) and int(part) <= 255 for part in parts
    )


def _port_suffix(scheme: str, raw_port: str | None) -> str:
    if raw_port is None:
        return ""
    if not _PORT.fullmatch(raw_port) or int(raw_port) > 65535:
        raise UnsafeUrl(PORT_FORM)
    port = int(raw_port)
    return "" if port == DEFAULT_PORTS[scheme] else f":{port}"


def _require_same_python_parse(canonical: str, host: str, port: str) -> None:
    try:
        parsed = urlsplit(canonical)
        parsed_port = parsed.port
    except ValueError:
        raise UnsafeUrl(INCOMPLETE) from None
    expected_host = host.strip("[]")
    expected_port = int(port[1:]) if port else None
    if (
        parsed.hostname != expected_host
        or parsed_port != expected_port
        or parsed.username is not None
    ):
        raise UnsafeUrl(INCOMPLETE)
