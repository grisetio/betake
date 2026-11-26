#!/usr/bin/env python3
from __future__ import annotations

import argparse
import hashlib
import http.client
import json
import re
import sys
import urllib.parse
import urllib.request
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

LAST_KNOWN_GOOD_URL = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json"
CHANNEL = "Stable"
PLATFORMS = ("linux-arm64", "mac-arm64")
PIN = Path(__file__).resolve().parent / "pin.json"
VERSION = re.compile(r"\d+(?:\.\d+){3}")
ARCHIVE_URL = re.compile(r"https://[^\s/]+/\S+\.zip")
SHA256 = re.compile(r"[0-9a-f]{64}")
CHUNK_BYTES = 1 << 20


class ListingError(ValueError):
    pass


@dataclass(frozen=True)
class Release:
    version: str
    urls: Mapping[str, str]


def stable_release(listing: Any) -> Release:
    try:
        channel = listing["channels"][CHANNEL]
        version = channel["version"]
        published = {
            entry["platform"]: entry["url"] for entry in channel["downloads"]["chrome"]
        }
    except (KeyError, TypeError) as error:
        raise ListingError(
            f"the last known good list has no {CHANNEL} chrome downloads"
        ) from error
    if not isinstance(version, str) or not VERSION.fullmatch(version):
        raise ListingError(
            f"the last known good list names {CHANNEL} version {version!r}"
        )
    missing = [platform for platform in PLATFORMS if platform not in published]
    if missing:
        raise ListingError(
            f"{CHANNEL} {version} publishes no chrome archive for {', '.join(missing)}"
        )
    urls = {platform: published[platform] for platform in PLATFORMS}
    for platform, url in urls.items():
        if not isinstance(url, str) or not ARCHIVE_URL.fullmatch(url):
            raise ListingError(
                f"{CHANNEL} {version} names {url!r} as the {platform} archive"
            )
    return Release(version, urls)


def pin_text(release: Release, digests: Mapping[str, str]) -> str:
    archives = {
        platform: {"url": release.urls[platform], "sha256": digests[platform]}
        for platform in PLATFORMS
    }
    return (
        json.dumps({"version": release.version, "archives": archives}, indent=2) + "\n"
    )


def pinned_digests(pin: Path, release: Release) -> dict[str, str] | None:
    try:
        pinned = json.loads(pin.read_text(encoding="utf-8"))
        archives = pinned["archives"]
        if pinned["version"] != release.version or set(archives) != set(PLATFORMS):
            return None
        entries = {platform: archives[platform] for platform in PLATFORMS}
        digests = {platform: entry["sha256"] for platform, entry in entries.items()}
        urls = {platform: entry["url"] for platform, entry in entries.items()}
    except (FileNotFoundError, json.JSONDecodeError, KeyError, TypeError):
        return None
    if urls != dict(release.urls):
        return None
    if not all(
        isinstance(digest, str) and SHA256.fullmatch(digest)
        for digest in digests.values()
    ):
        return None
    return digests


def update(
    pin: Path, listing: Any, digest: Callable[[str], str]
) -> tuple[Release, bool]:
    release = stable_release(listing)
    if pinned_digests(pin, release) is not None:
        return release, False
    digests = {platform: digest(release.urls[platform]) for platform in PLATFORMS}
    pin.write_text(pin_text(release, digests), encoding="utf-8")
    return release, True


class HttpsRedirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(
        self,
        req: urllib.request.Request,
        fp: Any,
        code: int,
        msg: str,
        headers: http.client.HTTPMessage,
        newurl: str,
    ) -> urllib.request.Request | None:
        if urllib.parse.urlsplit(newurl).scheme != "https":
            raise ListingError(
                f"{req.full_url} redirects to {newurl}, which is not HTTPS"
            )
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def open_https(url: str) -> Any:
    return urllib.request.build_opener(HttpsRedirects).open(url, timeout=60)


def fetch_listing() -> Any:
    with open_https(LAST_KNOWN_GOOD_URL) as response:
        return json.load(response)


def archive_digest(url: str) -> str:
    digest = hashlib.sha256()
    with open_https(url) as response:
        while chunk := response.read(CHUNK_BYTES):
            digest.update(chunk)
    return digest.hexdigest()


def main(argv: Sequence[str] | None = None) -> int:
    argparse.ArgumentParser(
        description=f"Pin the Chrome for Testing {CHANNEL} build that the last known good list names."
    ).parse_args(argv)
    try:
        release, changed = update(PIN, fetch_listing(), archive_digest)
    except ListingError as error:
        print(f"engine/chrome/update.py: {error}", file=sys.stderr)
        return 1
    state = "pinned" if changed else "already pinned"
    print(f"{state}: Chrome for Testing {release.version}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
