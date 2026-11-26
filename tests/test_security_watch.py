from __future__ import annotations

import http.client
import io
import json
import socket
import tempfile
import unittest
import urllib.request
from collections.abc import Mapping
from datetime import UTC, date, datetime, timedelta
from pathlib import Path
from typing import Self, cast
from unittest import mock

from betake import security_watch
from betake.firefox_releases import (
    PRODUCT_DETAILS_URL,
    RELEASE_LINE_ENV,
    FirefoxVersion,
    ReleaseLine,
)
from betake.security_advisories import ADVISORY_LISTING_URL, advisory_file_url
from betake.security_hold import (
    AdvisoryVerdict,
    WarningReason,
    WatchState,
    evaluate,
    parse_watch_state,
    watch_state_path,
)
from betake.security_watch import (
    USER_AGENT,
    FetchError,
    fetch_public,
    main,
    run_watch,
    watch,
)

ROOT = Path(__file__).resolve().parents[1] / "fixtures"
PRODUCT_DETAILS = (ROOT / "mozilla-product-details" / "firefox.json").read_bytes()
ADVISORIES = ROOT / "mozilla-security-advisories"
NOW = datetime(2026, 10, 28, 12, tzinfo=UTC)


def advisory(name: str) -> bytes:
    return (ADVISORIES / f"{name}.yml").read_bytes()


def listing(*names: str) -> bytes:
    return json.dumps(
        [{"name": f"{name}.yml", "type": "file"} for name in names]
        + [{"name": "README.md", "type": "file"}]
    ).encode()


def exploited_159() -> bytes:
    return advisory("mfsa2026-118").replace(
        b"advisories:\n",
        b"advisories:\n  CVE-2024-9680:\n    description: |\n"
        b"      We have had reports of this vulnerability being exploited in the wild.\n",
        1,
    )


class FakeMozilla:
    def __init__(self, responses: Mapping[str, bytes | int]) -> None:
        self.responses = dict(responses)
        self.requests: list[str] = []

    def __call__(self, url: str) -> bytes:
        self.requests.append(url)
        response = self.responses.get(url, 404)
        if isinstance(response, int):
            raise FetchError(url, response)
        return response


def mozilla(**overrides: bytes | int) -> FakeMozilla:
    responses: dict[str, bytes | int] = {
        PRODUCT_DETAILS_URL: PRODUCT_DETAILS,
        ADVISORY_LISTING_URL.format(year=2026): listing(
            "mfsa2026-67", "mfsa2026-118", "mfsa2026-120"
        ),
        advisory_file_url("mfsa2026-67"): advisory("mfsa2026-67"),
        advisory_file_url("mfsa2026-118"): advisory("mfsa2026-118"),
        advisory_file_url("mfsa2026-120"): advisory("mfsa2026-120"),
    }
    for name, value in overrides.items():
        responses[name] = value
    return FakeMozilla(responses)


def verdicts(state: WatchState) -> dict[str, AdvisoryVerdict]:
    return {str(watched.version): watched.verdict for watched in state.releases}


class WatchTests(unittest.TestCase):
    def test_the_watch_records_line_releases_and_their_advisories(self) -> None:
        fake = mozilla()

        state = watch(None, ReleaseLine.RAPID, fake, NOW)

        self.assertEqual(ReleaseLine.RAPID, state.line)
        self.assertEqual(NOW, state.releases_checked_at)
        self.assertIsNone(state.releases_failed_at)
        self.assertIsNone(state.advisories_failed_at)
        self.assertEqual(
            {
                "157.0.1": AdvisoryVerdict.UNKNOWN,
                "158.0": AdvisoryVerdict.UNKNOWN,
                "158.0.1": AdvisoryVerdict.UNKNOWN,
                "159.0": AdvisoryVerdict.NOT_EXPLOITED,
            },
            verdicts(state),
        )
        self.assertEqual("mfsa2026-118", state.releases[-1].advisory)

    def test_the_esr_line_finds_its_own_advisory(self) -> None:
        state = watch(None, ReleaseLine.ESR, mozilla(), NOW)

        by_version = {str(watched.version): watched for watched in state.releases}
        self.assertEqual("mfsa2026-120", by_version["153.6"].advisory)
        self.assertEqual(AdvisoryVerdict.NOT_EXPLOITED, by_version["153.6"].verdict)

    def test_an_advisory_for_a_later_esr_major_pauses_an_ended_branch(
        self,
    ) -> None:
        details = json.loads(PRODUCT_DETAILS)
        details["releases"]["firefox-153.7.0esr"] = {
            **details["releases"]["firefox-153.6.0esr"],
            "date": "2026-11-24",
            "version": "153.7.0",
        }
        later_major = (
            advisory("mfsa2026-120")
            .replace(b"Firefox ESR 153.6", b"Firefox ESR 153.7")
            .replace(
                b"advisories:\n",
                b"advisories:\n  CVE-2026-0001:\n    description: |\n"
                b"      We have had reports of this vulnerability being exploited "
                b"in the wild.\n",
                1,
            )
        )
        fake = mozilla(
            **{
                PRODUCT_DETAILS_URL: json.dumps(details).encode(),
                ADVISORY_LISTING_URL.format(year=2026): listing(
                    "mfsa2026-120", "mfsa2026-130"
                ),
                advisory_file_url("mfsa2026-130"): later_major,
            }
        )
        now = datetime(2026, 11, 24, 18, tzinfo=UTC)

        state = watch(None, ReleaseLine.ESR, fake, now)
        standing = evaluate(ReleaseLine.ESR, FirefoxVersion.parse("115.44"), state, now)

        self.assertIs(WarningReason.EXPLOITED_IN_THE_WILD, standing.warning_reason)
        self.assertEqual(("CVE-2026-0001",), standing.exploited)
        self.assertEqual(FirefoxVersion.parse("153.7"), standing.newest)

    def test_an_exploited_release_is_recorded_with_its_flaws(self) -> None:
        fake = mozilla(**{advisory_file_url("mfsa2026-118"): exploited_159()})

        state = watch(None, ReleaseLine.RAPID, fake, NOW)

        newest = state.releases[-1]
        self.assertEqual(AdvisoryVerdict.EXPLOITED, newest.verdict)
        self.assertEqual(("CVE-2024-9680",), newest.exploited)

    def test_a_product_details_failure_keeps_the_last_known_releases(self) -> None:
        known = watch(None, ReleaseLine.RAPID, mozilla(), NOW)
        later = NOW + timedelta(hours=6)

        state = watch(
            known, ReleaseLine.RAPID, mozilla(**{PRODUCT_DETAILS_URL: 503}), later
        )

        self.assertEqual(NOW, state.releases_checked_at)
        self.assertEqual(later, state.releases_failed_at)
        self.assertEqual(known.releases, state.releases)

    def test_an_advisory_failure_keeps_verdicts_and_is_recorded(self) -> None:
        known = watch(None, ReleaseLine.RAPID, mozilla(), NOW)
        failing = mozilla(
            **{
                ADVISORY_LISTING_URL.format(year=2026): 403,
                advisory_file_url("mfsa2026-118"): 500,
            }
        )

        state = watch(known, ReleaseLine.RAPID, failing, NOW + timedelta(hours=1))

        self.assertEqual(NOW + timedelta(hours=1), state.advisories_failed_at)
        self.assertEqual(verdicts(known), verdicts(state))

    def test_a_first_watch_without_advisories_leaves_verdicts_unknown(self) -> None:
        failing = mozilla(**{ADVISORY_LISTING_URL.format(year=2026): 403})

        state = watch(None, ReleaseLine.RAPID, failing, NOW)

        self.assertEqual(NOW, state.advisories_failed_at)
        self.assertEqual({AdvisoryVerdict.UNKNOWN}, set(verdicts(state).values()))

    def test_a_known_advisory_is_rechecked_directly_and_exploitation_sticks(
        self,
    ) -> None:
        known = watch(None, ReleaseLine.RAPID, mozilla(), NOW)
        updated = mozilla(**{advisory_file_url("mfsa2026-118"): exploited_159()})

        flagged = watch(known, ReleaseLine.RAPID, updated, NOW + timedelta(days=1))
        unflagged = watch(
            flagged, ReleaseLine.RAPID, mozilla(), NOW + timedelta(days=2)
        )

        self.assertIn(advisory_file_url("mfsa2026-118"), updated.requests)
        self.assertEqual(AdvisoryVerdict.EXPLOITED, flagged.releases[-1].verdict)
        self.assertEqual(AdvisoryVerdict.EXPLOITED, unflagged.releases[-1].verdict)

    def test_settled_releases_are_not_fetched_again(self) -> None:
        known = watch(None, ReleaseLine.RAPID, mozilla(), NOW)
        fake = mozilla()

        watch(known, ReleaseLine.RAPID, fake, NOW + timedelta(days=9))

        self.assertNotIn(advisory_file_url("mfsa2026-118"), fake.requests)

    def test_the_scan_stops_once_every_due_release_has_its_advisory(self) -> None:
        fake = mozilla()

        watch(None, ReleaseLine.RAPID, fake, NOW)

        self.assertIn(advisory_file_url("mfsa2026-118"), fake.requests)
        self.assertNotIn(advisory_file_url("mfsa2026-67"), fake.requests)

    def test_the_scan_stops_at_advisories_older_than_the_due_releases(self) -> None:
        fake = mozilla(
            **{
                ADVISORY_LISTING_URL.format(year=2026): listing(
                    "mfsa2026-01", "mfsa2026-67", "mfsa2026-120"
                )
            }
        )

        state = watch(None, ReleaseLine.RAPID, fake, NOW)

        self.assertIn(advisory_file_url("mfsa2026-67"), fake.requests)
        self.assertNotIn(advisory_file_url("mfsa2026-01"), fake.requests)
        self.assertIsNone(state.advisories_failed_at)
        self.assertEqual(AdvisoryVerdict.UNKNOWN, state.releases[-1].verdict)

    def test_releases_older_than_the_recheck_window_are_not_looked_up(self) -> None:
        fake = mozilla()

        watch(None, ReleaseLine.RAPID, fake, NOW + timedelta(days=9))

        self.assertEqual([PRODUCT_DETAILS_URL], fake.requests)

    def test_a_missing_listing_for_a_year_is_empty(self) -> None:
        fake = mozilla()

        watch(None, ReleaseLine.RAPID, fake, NOW)

        self.assertNotIn(ADVISORY_LISTING_URL.format(year=2025), fake.requests)


class RunWatchTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.data_dir = Path(directory.name) / "data"
        offline = mock.patch(
            "urllib.request.OpenerDirector.open",
            side_effect=AssertionError("tests stay offline"),
        )
        offline.start()
        self.addCleanup(offline.stop)

    def test_the_watch_state_is_written_where_the_broker_reads_it(self) -> None:
        state = run_watch(self.data_dir, ReleaseLine.RAPID, mozilla(), lambda: NOW)

        self.assertEqual(
            state, parse_watch_state(watch_state_path(self.data_dir).read_bytes())
        )

    def test_a_corrupt_previous_state_is_replaced(self) -> None:
        path = watch_state_path(self.data_dir)
        path.parent.mkdir(mode=0o700)
        path.write_bytes(b"{")

        state = run_watch(self.data_dir, ReleaseLine.RAPID, mozilla(), lambda: NOW)

        self.assertEqual(state, parse_watch_state(path.read_bytes()))

    def test_the_entry_point_reads_the_data_directory_and_line(self) -> None:
        environ = {"BETAKE_DATA_DIR": str(self.data_dir), RELEASE_LINE_ENV: "esr"}
        with (
            mock.patch.object(security_watch, "fetch_public", mozilla()),
            mock.patch("sys.stdout", new_callable=io.StringIO) as out,
        ):
            code = security_watch.main([], environ)

        state = parse_watch_state(watch_state_path(self.data_dir).read_bytes())
        self.assertEqual(0, code)
        self.assertEqual(ReleaseLine.ESR, state.line)
        self.assertIn("newest 153.6", out.getvalue())

    def test_the_entry_point_fails_when_mozilla_is_unreachable(self) -> None:
        environ = {"BETAKE_DATA_DIR": str(self.data_dir)}
        with (
            mock.patch.object(security_watch, "fetch_public", FakeMozilla({})),
            mock.patch("sys.stdout", new_callable=io.StringIO),
            mock.patch("sys.stderr", new_callable=io.StringIO) as err,
        ):
            code = main([], environ)

        self.assertEqual(1, code)
        self.assertIn("product details", err.getvalue())

    def test_the_entry_point_needs_a_data_directory(self) -> None:
        with mock.patch("sys.stderr", new_callable=io.StringIO):
            self.assertEqual(2, main([], {}))


class _Response(io.BytesIO):
    def __enter__(self) -> Self:
        return self

    def __exit__(self, *args: object) -> None:
        self.close()


class _Wire:
    def __init__(self, raw: bytes) -> None:
        self.raw = raw

    def makefile(self, mode: str) -> io.BytesIO:
        return io.BytesIO(self.raw)


def _answer(raw: bytes, opened: list[str]):
    def open_(
        handler: object, request: urllib.request.Request
    ) -> http.client.HTTPResponse:
        opened.append(request.full_url)
        response = http.client.HTTPResponse(cast("socket.socket", _Wire(raw)))
        response.begin()
        return response

    return open_


class FetchTests(unittest.TestCase):
    def test_a_redirect_away_from_https_is_refused_with_its_status(self) -> None:
        for location in (
            b"http://product-details.mozilla.org/plain",
            b"ftp://product-details.mozilla.org/plain",
        ):
            opened: list[str] = []
            moved = (
                b"HTTP/1.1 302 Found\r\nLocation: "
                + location
                + b"\r\nContent-Length: 0\r\n\r\n"
            )
            with (
                mock.patch.object(
                    urllib.request.HTTPSHandler, "https_open", _answer(moved, opened)
                ),
                mock.patch.object(
                    urllib.request.HTTPHandler,
                    "http_open",
                    side_effect=AssertionError("plain HTTP is never opened"),
                ),
                mock.patch.object(
                    urllib.request.FTPHandler,
                    "ftp_open",
                    side_effect=AssertionError("FTP is never opened"),
                ),
                self.assertRaises(FetchError) as refused,
            ):
                fetch_public(PRODUCT_DETAILS_URL)

            self.assertEqual(302, refused.exception.status)
            self.assertEqual([PRODUCT_DETAILS_URL], opened)

    def test_a_redirect_to_https_is_followed(self) -> None:
        opened: list[str] = []
        moved = b"HTTP/1.1 301 Moved\r\nLocation: /moved\r\nContent-Length: 0\r\n\r\n"
        done = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"
        answers = iter([moved, done])

        def open_(
            handler: object, request: urllib.request.Request
        ) -> http.client.HTTPResponse:
            return _answer(next(answers), opened)(handler, request)

        with mock.patch.object(urllib.request.HTTPSHandler, "https_open", open_):
            self.assertEqual(b"ok", fetch_public(PRODUCT_DETAILS_URL))

        self.assertEqual(
            [PRODUCT_DETAILS_URL, "https://product-details.mozilla.org/moved"], opened
        )

    def test_requests_carry_only_a_generic_user_agent(self) -> None:
        sent: list[urllib.request.Request] = []

        def open_(
            opener: object, request: urllib.request.Request, timeout: float
        ) -> _Response:
            sent.append(request)
            return _Response(b"{}")

        with mock.patch.object(urllib.request.OpenerDirector, "open", open_):
            self.assertEqual(b"{}", fetch_public(PRODUCT_DETAILS_URL))

        request = sent[0]
        self.assertEqual([("User-agent", USER_AGENT)], request.header_items())
        self.assertIsNone(request.data)
        self.assertEqual("betake", USER_AGENT)

    def test_only_https_urls_are_fetched(self) -> None:
        with self.assertRaises(FetchError):
            fetch_public("http://product-details.mozilla.org/1.0/firefox.json")

    def test_oversized_responses_are_refused(self) -> None:
        def open_(opener: object, request: object, timeout: float) -> _Response:
            return _Response(b"x" * (security_watch.MAX_RESPONSE_BYTES + 1))

        with (
            mock.patch.object(urllib.request.OpenerDirector, "open", open_),
            self.assertRaises(FetchError),
        ):
            fetch_public(PRODUCT_DETAILS_URL)


class VersionMatchTests(unittest.TestCase):
    def test_the_newest_fixture_release_is_firefox_159(self) -> None:
        state = watch(None, ReleaseLine.RAPID, mozilla(), NOW)

        self.assertEqual(FirefoxVersion.parse("159.0"), state.releases[-1].version)
        self.assertEqual(date(2026, 10, 27), state.releases[-1].release.published_on)


if __name__ == "__main__":
    unittest.main()
