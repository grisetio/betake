from __future__ import annotations

import http.client
import json
import os
import sys
import urllib.error
import urllib.request
from collections.abc import Callable, Iterable, Mapping, Sequence
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import IO, Final, cast

from .firefox_releases import (
    PRODUCT_DETAILS_URL,
    RELEASE_HORIZON,
    FirefoxVersion,
    ReleaseLine,
    UpstreamRelease,
    line_releases,
    release_line_from_environment,
)
from .protected_fs import ProtectedPathError
from .security_advisories import (
    ADVISORY_LISTING_URL,
    ADVISORY_NAME,
    Advisory,
    AdvisoryError,
    advisory_file_url,
    advisory_sort_key,
    parse_advisory,
)
from .security_hold import (
    TOLERANCE,
    AdvisoryVerdict,
    WatchedRelease,
    WatchState,
    WatchStateError,
    parse_watch_state,
    watch_state_path,
    write_watch_state,
)

USER_AGENT: Final = "betake"
FETCH_TIMEOUT_SECONDS: Final = 30.0
MAX_RESPONSE_BYTES: Final = 4 << 20
RECHECK_WINDOW: Final = TOLERANCE + timedelta(days=1)
ADVISORY_LAG: Final = timedelta(days=1)

Fetch = Callable[[str], bytes]


class FetchError(Exception):
    def __init__(self, url: str, status: int | None = None) -> None:
        super().__init__(f"could not fetch {url}")
        self.url = url
        self.status = status


class _HttpsRedirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(
        self,
        req: urllib.request.Request,
        fp: IO[bytes],
        code: int,
        msg: str,
        headers: http.client.HTTPMessage,
        newurl: str,
    ) -> urllib.request.Request | None:
        redirected = super().redirect_request(req, fp, code, msg, headers, newurl)
        if redirected is not None and redirected.type != "https":
            raise urllib.error.HTTPError(newurl, code, msg, headers, fp)
        return redirected


def fetch_public(url: str) -> bytes:
    if not url.startswith("https://"):
        raise FetchError(url)
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    opener = urllib.request.build_opener(_HttpsRedirects)
    try:
        with opener.open(request, timeout=FETCH_TIMEOUT_SECONDS) as response:
            payload = response.read(MAX_RESPONSE_BYTES + 1)
    except urllib.error.HTTPError as error:
        raise FetchError(url, error.code) from error
    except (OSError, ValueError) as error:
        raise FetchError(url) from error
    if len(payload) > MAX_RESPONSE_BYTES:
        raise FetchError(url)
    return payload


def _advisory_names(years: Iterable[int], fetch: Fetch) -> list[str]:
    names: list[str] = []
    for year in sorted(set(years)):
        url = ADVISORY_LISTING_URL.format(year=year)
        try:
            listing = json.loads(fetch(url))
        except FetchError as error:
            if error.status == 404:
                continue
            raise
        except ValueError as error:
            raise FetchError(url) from error
        if not isinstance(listing, list):
            raise FetchError(url)
        for entry in cast("list[object]", listing):
            name = entry.get("name") if isinstance(entry, dict) else None
            if isinstance(name, str) and name.endswith(".yml"):
                stem = name.removesuffix(".yml")
                if ADVISORY_NAME.fullmatch(stem):
                    names.append(stem)
    return sorted(names, key=advisory_sort_key, reverse=True)


def _advisory(name: str, fetch: Fetch) -> Advisory:
    url = advisory_file_url(name)
    try:
        return parse_advisory(name, fetch(url).decode("utf-8"))
    except (UnicodeDecodeError, AdvisoryError) as error:
        raise FetchError(url) from error


def find_advisories(
    releases: Sequence[UpstreamRelease],
    line: ReleaseLine,
    fetch: Fetch,
    known: Mapping[FirefoxVersion, str],
) -> dict[FirefoxVersion, Advisory]:
    found: dict[FirefoxVersion, Advisory] = {}
    pending: list[UpstreamRelease] = []
    for release in releases:
        name = known.get(release.version)
        if name is None:
            pending.append(release)
            continue
        advisory = _advisory(name, fetch)
        if advisory.fixes(line, release.version):
            found[release.version] = advisory
        else:
            pending.append(release)
    if not pending:
        return found
    earliest = min(release.published_on for release in pending) - ADVISORY_LAG
    years = {
        year
        for release in pending
        for year in (
            release.published_on.year,
            (release.published_on + ADVISORY_LAG).year,
        )
    }
    for name in _advisory_names(years, fetch):
        advisory = _advisory(name, fetch)
        for release in tuple(pending):
            if advisory.fixes(line, release.version):
                found[release.version] = advisory
                pending.remove(release)
        if not pending or (
            advisory.announced is not None and advisory.announced < earliest
        ):
            break
    return found


def _verdict(release: UpstreamRelease, advisory: Advisory) -> WatchedRelease:
    if advisory.exploited:
        return WatchedRelease(
            release, AdvisoryVerdict.EXPLOITED, advisory.name, advisory.exploited
        )
    return WatchedRelease(release, AdvisoryVerdict.NOT_EXPLOITED, advisory.name)


def _needs_advisory(
    release: UpstreamRelease, watched: WatchedRelease | None, now: datetime
) -> bool:
    if watched is not None and watched.verdict is AdvisoryVerdict.EXPLOITED:
        return False
    return now - release.published_at < RECHECK_WINDOW


def watch(
    previous: WatchState | None,
    line: ReleaseLine,
    fetch: Fetch,
    now: datetime,
) -> WatchState:
    carried = (
        {}
        if previous is None or previous.line is not line
        else {watched.version: watched for watched in previous.releases}
    )
    releases_checked_at = None if previous is None else previous.releases_checked_at
    releases_failed_at: datetime | None = None
    try:
        upstream = line_releases(
            json.loads(fetch(PRODUCT_DETAILS_URL)),
            line,
            since=(now - RELEASE_HORIZON).date(),
        )
        releases_checked_at = now
    except (FetchError, ValueError):
        releases_failed_at = now
        upstream = tuple(watched.release for watched in carried.values())
    due = [
        release
        for release in upstream
        if _needs_advisory(release, carried.get(release.version), now)
    ]
    advisories_failed_at: datetime | None = None
    found: dict[FirefoxVersion, Advisory] = {}
    if due:
        known = {
            release.version: name
            for release in due
            if (watched := carried.get(release.version)) is not None
            and (name := watched.advisory) is not None
        }
        try:
            found = find_advisories(due, line, fetch, known)
        except FetchError:
            advisories_failed_at = now
    watched_releases: list[WatchedRelease] = []
    for release in upstream:
        before = carried.get(release.version)
        advisory = found.get(release.version)
        if advisory is not None:
            watched_releases.append(_verdict(release, advisory))
        elif before is not None and (
            advisories_failed_at is not None
            or before.verdict is AdvisoryVerdict.EXPLOITED
            or release not in due
        ):
            watched_releases.append(before)
        else:
            watched_releases.append(WatchedRelease(release, AdvisoryVerdict.UNKNOWN))
    return WatchState(
        line=line,
        releases=tuple(watched_releases),
        releases_checked_at=releases_checked_at,
        releases_failed_at=releases_failed_at,
        advisories_failed_at=advisories_failed_at,
    )


def read_previous_state(path: Path) -> WatchState | None:
    try:
        return parse_watch_state(path.read_bytes())
    except (OSError, WatchStateError):
        return None


def run_watch(
    data_dir: Path,
    line: ReleaseLine,
    fetch: Fetch,
    now: Callable[[], datetime] = lambda: datetime.now(UTC),
) -> WatchState:
    path = watch_state_path(data_dir)
    state = watch(read_previous_state(path), line, fetch, now())
    write_watch_state(path, state)
    return state


def _release_summary(state: WatchState) -> str:
    newest = max((watched.version for watched in state.releases), default=None)
    exploited = [watched for watched in state.releases if watched.exploited]
    parts = [f"{len(state.releases)} {state.line} releases"]
    if newest is not None:
        parts.append(f"newest {newest}")
    if exploited:
        parts.append(
            "exploited in the wild: "
            + ", ".join(str(watched.version) for watched in exploited)
        )
    return "; ".join(parts)


def main(
    argv: Sequence[str] | None = None,
    environ: Mapping[str, str] = os.environ,
) -> int:
    if argv:
        sys.stderr.write("usage: betake-security-watch\n")
        return 2
    data_value = environ.get("BETAKE_DATA_DIR")
    if not data_value:
        sys.stderr.write("betake-security-watch: BETAKE_DATA_DIR is not configured\n")
        return 2
    try:
        line = release_line_from_environment(environ)
    except ValueError as error:
        sys.stderr.write(f"betake-security-watch: {error}\n")
        return 2
    try:
        state = run_watch(Path(data_value), line, fetch_public)
    except (OSError, ProtectedPathError) as error:
        sys.stderr.write(
            f"betake-security-watch: cannot write the watch state: {error}\n"
        )
        return 1
    sys.stdout.write(_release_summary(state) + "\n")
    failures = [
        source
        for source, failed in (
            ("product details", state.releases_failed_at),
            ("security advisories", state.advisories_failed_at),
        )
        if failed is not None
    ]
    if failures:
        sys.stderr.write(
            f"betake-security-watch: {' and '.join(failures)} unavailable\n"
        )
        return 1
    return 0


def entry() -> None:
    raise SystemExit(main(sys.argv[1:]))
