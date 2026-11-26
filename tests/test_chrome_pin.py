from __future__ import annotations

import hashlib
import http.client
import importlib.util
import io
import json
import sys
import tempfile
import unittest
import urllib.request
import urllib.response
from collections.abc import Iterator, Mapping
from contextlib import contextmanager
from pathlib import Path
from types import ModuleType
from typing import Any
from unittest import mock

REPOSITORY = Path(__file__).resolve().parents[1]
CHROME_ENGINE = REPOSITORY / "engine" / "chrome"


def load_update() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "betake_engine_chrome_update", CHROME_ENGINE / "update.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


update: Any = load_update()

ARCHIVE = "https://storage.googleapis.com/chrome-for-testing-public/158.0.8127.88/mac-arm64/chrome-mac-arm64.zip"


class Response(urllib.response.addinfourl):
    msg = "Found"


def response(url: str, code: int, body: bytes, location: str | None) -> Any:
    headers = http.client.HTTPMessage()
    if location is not None:
        headers["Location"] = location
    return Response(io.BytesIO(body), headers, url, code)


@contextmanager
def served(redirects: Mapping[str, str], body: bytes) -> Iterator[None]:
    def open_url(_: Any, request: urllib.request.Request) -> Any:
        url = request.full_url
        location = redirects.get(url)
        return response(url, 302 if location else 200, body, location)

    with (
        mock.patch.object(urllib.request.HTTPSHandler, "https_open", open_url),
        mock.patch.object(urllib.request.HTTPHandler, "http_open", open_url),
        mock.patch.object(urllib.request.FTPHandler, "ftp_open", open_url),
    ):
        yield


def archive(version: str, platform: str) -> dict[str, str]:
    return {
        "platform": platform,
        "url": f"https://storage.googleapis.com/chrome-for-testing-public/{version}/{platform}/chrome-{platform}.zip",
    }


def listing(version: str, platforms: tuple[str, ...]) -> dict[str, Any]:
    return {
        "timestamp": "2026-11-25T18:14:22.025Z",
        "channels": {
            "Stable": {
                "channel": "Stable",
                "version": version,
                "revision": "1727472",
                "downloads": {
                    "chrome": [archive(version, platform) for platform in platforms],
                    "chromedriver": [archive(version, "mac-x64")],
                },
            },
            "Beta": {
                "channel": "Beta",
                "version": "159.0.8154.33",
                "revision": "1739869",
                "downloads": {"chrome": [archive("159.0.8154.33", "linux-arm64")]},
            },
        },
    }


class ChromePinTests(unittest.TestCase):
    def test_the_tracked_pin_is_what_the_script_writes_for_its_version(self) -> None:
        text = (CHROME_ENGINE / "pin.json").read_text(encoding="utf-8")
        pin = json.loads(text)
        release = update.stable_release(
            listing(pin["version"], ("linux-arm64", "mac-arm64", "win64"))
        )
        digests = {
            platform: entry["sha256"] for platform, entry in pin["archives"].items()
        }

        self.assertEqual(text, update.pin_text(release, digests))
        for digest in digests.values():
            self.assertRegex(digest, r"\A[0-9a-f]{64}\Z")

    def test_the_chrome_adapter_pin_matches_engine_chrome_pin(self) -> None:
        self.assertEqual(
            (REPOSITORY / "crates" / "betake-chrome-adapter" / "pin.json").read_text(
                encoding="utf-8"
            ),
            (CHROME_ENGINE / "pin.json").read_text(encoding="utf-8"),
        )

    def test_stable_names_the_chrome_archive_of_each_pinned_platform(self) -> None:
        release = update.stable_release(
            listing("158.0.8127.88", ("linux64", "linux-arm64", "mac-arm64", "mac-x64"))
        )

        self.assertEqual("158.0.8127.88", release.version)
        self.assertEqual(
            {
                "linux-arm64": "https://storage.googleapis.com/chrome-for-testing-public/158.0.8127.88/linux-arm64/chrome-linux-arm64.zip",
                "mac-arm64": "https://storage.googleapis.com/chrome-for-testing-public/158.0.8127.88/mac-arm64/chrome-mac-arm64.zip",
            },
            dict(release.urls),
        )

    def test_a_stable_version_without_a_linux_arm64_archive_is_refused(self) -> None:
        with self.assertRaisesRegex(
            update.ListingError,
            r"\AStable 149\.0\.7827\.55 publishes no chrome archive for linux-arm64\Z",
        ):
            update.stable_release(
                listing("149.0.7827.55", ("linux64", "mac-arm64", "mac-x64"))
            )

    def test_a_listing_without_stable_or_with_an_odd_version_or_url_is_refused(
        self,
    ) -> None:
        odd_url = listing("158.0.8127.88", ("linux-arm64", "mac-arm64"))
        odd_url["channels"]["Stable"]["downloads"]["chrome"][0]["url"] = (
            "http://example.test/chrome.zip"
        )
        cases = {
            "the last known good list has no Stable chrome downloads": {"channels": {}},
            "the last known good list names Stable version '158'": listing(
                "158", ("linux-arm64", "mac-arm64")
            ),
            "Stable 158.0.8127.88 names 'http://example.test/chrome.zip' as the linux-arm64 archive": odd_url,
        }
        for message, case in cases.items():
            with (
                self.subTest(message),
                self.assertRaises(update.ListingError) as raised,
            ):
                update.stable_release(case)
            self.assertEqual(message, str(raised.exception))

    def test_a_new_stable_version_rewrites_the_pin_with_each_archive_digest(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            pin = Path(scratch) / "pin.json"
            pin.write_text(
                '{"version": "157.0.8100.1", "archives": {}}\n', encoding="utf-8"
            )
            fetched: list[str] = []

            def digest(url: str) -> str:
                fetched.append(url)
                return ("a" if "linux" in url else "b") * 64

            release, changed = update.update(
                pin, listing("158.0.8127.88", ("linux-arm64", "mac-arm64")), digest
            )

            self.assertTrue(changed)
            self.assertEqual(sorted(release.urls.values()), sorted(fetched))
            self.assertEqual(
                {
                    "version": "158.0.8127.88",
                    "archives": {
                        "linux-arm64": {
                            "url": release.urls["linux-arm64"],
                            "sha256": "a" * 64,
                        },
                        "mac-arm64": {
                            "url": release.urls["mac-arm64"],
                            "sha256": "b" * 64,
                        },
                    },
                },
                json.loads(pin.read_text(encoding="utf-8")),
            )

    def test_a_valid_pin_of_the_stable_version_keeps_its_digests_without_a_download(
        self,
    ) -> None:
        release = update.stable_release(
            listing("158.0.8127.88", ("linux-arm64", "mac-arm64"))
        )
        with tempfile.TemporaryDirectory() as scratch:
            pin = Path(scratch) / "pin.json"
            before = update.pin_text(
                release, {"linux-arm64": "c" * 64, "mac-arm64": "d" * 64}
            )
            pin.write_text(before, encoding="utf-8")

            def digest(url: str) -> str:
                raise AssertionError(f"downloaded {url}")

            _, changed = update.update(
                pin, listing("158.0.8127.88", ("linux-arm64", "mac-arm64")), digest
            )

            self.assertFalse(changed)
            self.assertEqual(before, pin.read_text(encoding="utf-8"))

    def test_an_invalid_pin_of_the_stable_version_is_downloaded_again(self) -> None:
        stable = listing("158.0.8127.88", ("linux-arm64", "mac-arm64"))
        release = update.stable_release(stable)
        valid = json.loads(
            update.pin_text(release, {"linux-arm64": "c" * 64, "mac-arm64": "d" * 64})
        )
        no_linux = json.loads(json.dumps(valid))
        del no_linux["archives"]["linux-arm64"]
        odd_digest = json.loads(json.dumps(valid))
        odd_digest["archives"]["mac-arm64"]["sha256"] = "first"
        odd_url = json.loads(json.dumps(valid))
        odd_url["archives"]["linux-arm64"]["url"] = "https://example.test/chrome.zip"
        extra = json.loads(json.dumps(valid))
        extra["archives"]["win64"] = valid["archives"]["mac-arm64"]
        no_url = json.loads(json.dumps(valid))
        del no_url["archives"]["mac-arm64"]["url"]
        cases = {
            "no linux-arm64 archive": no_linux,
            "a mac-arm64 digest that is not SHA-256": odd_digest,
            "another linux-arm64 url": odd_url,
            "an archive for another platform": extra,
            "a mac-arm64 archive without its url": no_url,
            "archives that are a list": {
                "version": "158.0.8127.88",
                "archives": ["linux-arm64", "mac-arm64"],
            },
        }
        for name, pinned in cases.items():
            with self.subTest(name), tempfile.TemporaryDirectory() as scratch:
                pin = Path(scratch) / "pin.json"
                pin.write_text(json.dumps(pinned) + "\n", encoding="utf-8")

                def digest(url: str) -> str:
                    return ("a" if "linux" in url else "b") * 64

                _, changed = update.update(pin, stable, digest)

                self.assertTrue(changed)
                self.assertEqual(
                    update.pin_text(
                        release, {"linux-arm64": "a" * 64, "mac-arm64": "b" * 64}
                    ),
                    pin.read_text(encoding="utf-8"),
                )

    def test_an_https_redirect_is_followed_to_the_bytes_it_hashes(self) -> None:
        moved = "https://mirror.example.test/chrome-mac-arm64.zip"
        with served({ARCHIVE: moved}, b"archive"):
            digest = update.archive_digest(ARCHIVE)

        self.assertEqual(hashlib.sha256(b"archive").hexdigest(), digest)

    def test_a_redirect_that_leaves_https_is_refused(self) -> None:
        for insecure in (
            "http://mirror.example.test/chrome.zip",
            "ftp://mirror.example.test/chrome.zip",
        ):
            for name, fetch, url in (
                ("archive", lambda: update.archive_digest(ARCHIVE), ARCHIVE),
                ("listing", update.fetch_listing, update.LAST_KNOWN_GOOD_URL),
            ):
                with (
                    self.subTest(name, to=insecure),
                    served({url: insecure}, b'{"channels": {}}'),
                ):
                    with self.assertRaises(update.ListingError) as raised:
                        fetch()
                    self.assertEqual(
                        f"{url} redirects to {insecure}, which is not HTTPS",
                        str(raised.exception),
                    )


if __name__ == "__main__":
    unittest.main()
