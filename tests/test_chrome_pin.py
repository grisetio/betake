from __future__ import annotations

import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path
from types import ModuleType
from typing import Any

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

    def test_the_pinned_version_keeps_its_first_digests_without_a_download(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            pin = Path(scratch) / "pin.json"
            before = '{"version": "158.0.8127.88", "archives": {"mac-arm64": {"sha256": "first"}}}\n'
            pin.write_text(before, encoding="utf-8")

            def digest(url: str) -> str:
                raise AssertionError(f"downloaded {url}")

            _, changed = update.update(
                pin, listing("158.0.8127.88", ("linux-arm64", "mac-arm64")), digest
            )

            self.assertFalse(changed)
            self.assertEqual(before, pin.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
