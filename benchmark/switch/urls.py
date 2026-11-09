from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Final
from urllib.parse import urlsplit, urlunsplit

from live_web.page_classifier import LOOPBACK_SITE, registrable_site

SECURE_SCHEME: Final = "https"
LOOPBACK_SCHEMES: Final = frozenset({"http", "https"})
LOOPBACK_HOSTS: Final = frozenset({"127.0.0.1", "localhost"})
REFUSED_IN_AUTHORITY: Final = frozenset("@%\\")
DNS_LABEL: Final = re.compile(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?")
NUMERIC_LABEL: Final = re.compile(r"[0-9]+|0x[0-9a-f]*")


class UnsafeUrl(ValueError):
    pass


@dataclass(frozen=True)
class SiteUrl:
    url: str
    site: str


def _plain(url: str) -> bool:
    return url.isascii() and all(
        character.isprintable() and not character.isspace() and character != "\\"
        for character in url
    )


def _dns_name(host: str) -> bool:
    labels = host.split(".")
    return (
        len(labels) >= 2
        and all(DNS_LABEL.fullmatch(label) for label in labels)
        and NUMERIC_LABEL.fullmatch(labels[-1]) is None
    )


def canonical_url(url: str, loopback: bool = False) -> SiteUrl:
    if not _plain(url):
        raise UnsafeUrl(
            "a URL may hold no backslash, whitespace, control or non-ASCII character"
        )
    try:
        parts = urlsplit(url)
        port = parts.port
    except ValueError as error:
        raise UnsafeUrl("the URL does not parse") from error
    if REFUSED_IN_AUTHORITY & set(parts.netloc) or parts.username is not None:
        raise UnsafeUrl("the URL's authority may hold no user part, @ or %")
    host = parts.hostname or ""
    if loopback:
        if parts.scheme not in LOOPBACK_SCHEMES or host not in LOOPBACK_HOSTS:
            raise UnsafeUrl("this task only loads loopback pages")
        authority = host if port is None else f"{host}:{port}"
    else:
        if parts.scheme != SECURE_SCHEME:
            raise UnsafeUrl("public pages load over https only")
        if port is not None:
            raise UnsafeUrl("a public URL may not name a port")
        if not _dns_name(host):
            raise UnsafeUrl("a public URL's host must be a lower-case DNS name")
        authority = host
    rebuilt = urlunsplit(
        (parts.scheme, authority, parts.path, parts.query, parts.fragment)
    )
    if rebuilt != url or urlunsplit(parts) != url:
        raise UnsafeUrl("the URL is not in canonical form")
    site = LOOPBACK_SITE if loopback else registrable_site(rebuilt)
    if site is None:
        raise UnsafeUrl("the URL names no site")
    return SiteUrl(rebuilt, site)


def site_url(url: str, sites: frozenset[str]) -> SiteUrl | None:
    try:
        found = canonical_url(url, loopback=LOOPBACK_SITE in sites)
    except UnsafeUrl:
        return None
    return found if found.site in sites else None
