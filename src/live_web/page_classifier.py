from __future__ import annotations

import ipaddress
from typing import Final
from urllib.parse import urlsplit

from publicsuffixlist import PublicSuffixList

LOOPBACK_SITE: Final[str] = "<loopback>"
PRIVATE_SITE: Final[str] = "<private>"
MAX_SITE_LENGTH: Final[int] = 253
_HTTP_SCHEMES: Final[frozenset[str]] = frozenset({"http", "https"})
_PRIVATE_SUFFIXES: Final[tuple[str, ...]] = (
    "local",
    "internal",
    "lan",
    "localdomain",
    "home.arpa",
)
_SUFFIX_LIST: Final[PublicSuffixList] = PublicSuffixList()


def registrable_site(url: str) -> str | None:
    try:
        parts = urlsplit(url)
        host = parts.hostname
    except ValueError:
        return None
    if parts.scheme.lower() not in _HTTP_SCHEMES or not host:
        return None
    host = host.rstrip(".").lower()
    try:
        address = ipaddress.ip_address(host)
    except ValueError:
        return _registrable_name(host)
    if address.is_loopback:
        return LOOPBACK_SITE
    if address.is_private or address.is_link_local or address.is_unspecified:
        return PRIVATE_SITE
    return address.compressed


def _registrable_name(host: str) -> str | None:
    try:
        host = host.encode("idna").decode("ascii")
    except UnicodeError:
        return None
    if not host:
        return None
    if host == "localhost" or host.endswith(".localhost"):
        return LOOPBACK_SITE
    if "." not in host or any(
        host == suffix or host.endswith(f".{suffix}") for suffix in _PRIVATE_SUFFIXES
    ):
        return PRIVATE_SITE
    site = _SUFFIX_LIST.privatesuffix(host) or host
    return site if len(site) <= MAX_SITE_LENGTH else None
