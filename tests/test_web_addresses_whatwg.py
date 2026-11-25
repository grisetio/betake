from __future__ import annotations

import json
import random
import shutil
import subprocess
import unittest
from collections.abc import Sequence
from typing import Final, TypedDict

from betake.page_classifier import registrable_site
from betake.web_addresses import UnsafeUrl, canonical_url
from tests.hang_guard import HANG_GUARD_SECONDS
from tests.test_web_addresses import ACCEPTED

NODE: Final = shutil.which("node")
WHATWG_PARSE: Final = """
let input = "";
process.stdin.on("data", (chunk) => (input += chunk));
process.stdin.on("end", () => {
  const parsed = JSON.parse(input).map((value) => {
    try {
      const url = new URL(value);
      return { href: url.href, protocol: url.protocol, host: url.host };
    } catch {
      return null;
    }
  });
  process.stdout.write(JSON.stringify(parsed));
});
"""
SCHEMES: Final = ("http://", "https://", "HTTPS://", "hTtP://")
AUTHORITY_PIECES: Final = (
    "a",
    "example",
    "com",
    "xn--gladoor-2va",
    "localhost",
    "127",
    "0",
    "1",
    "255",
    "256",
    "0x7f",
    "0x",
    "01",
    ".",
    ".",
    ".",
    ":",
    "8080",
    "443",
    "80",
    "@",
    "\\",
    "%2e",
    "%",
    "[",
    "]",
    "::1",
    "::ffff:7f00:1",
    "_",
    "-",
    "A",
    "ß",
    "é",
    "­",
    "\t",
    " ",
    ";",
    "!",
)
TAILS: Final = ("", "/", "/a", "?q", "#f", "/a\\b", "/@x", "?@x", "#@x", "//x/")
FUZZ_CASES: Final = 6000


class WhatwgPage(TypedDict):
    href: str
    protocol: str
    host: str


def whatwg_parse(values: Sequence[str]) -> list[WhatwgPage | None]:
    assert NODE is not None
    completed = subprocess.run(
        [NODE, "-e", WHATWG_PARSE],
        input=json.dumps(list(values)),
        capture_output=True,
        text=True,
        check=True,
        timeout=HANG_GUARD_SECONDS,
    )
    return json.loads(completed.stdout)


def fuzzed_addresses() -> list[str]:
    chooser = random.Random(426)
    return [
        chooser.choice(SCHEMES)
        + "".join(chooser.choices(AUTHORITY_PIECES, k=chooser.randint(1, 7)))
        + chooser.choice(TAILS)
        for _ in range(FUZZ_CASES)
    ]


def _authority(canonical: str) -> str:
    return canonical.split("://", 1)[1].split("/", 1)[0]


@unittest.skipIf(NODE is None, "Node stands in for Firefox's WHATWG parser")
class WhatwgDifferentialTests(unittest.TestCase):
    def assert_browser_reads_the_same_site(self, values: Sequence[str]) -> int:
        accepted = 0
        canonicals: dict[str, str] = {}
        for value in values:
            try:
                canonicals[value] = canonical_url(value)
            except UnsafeUrl:
                continue
        inputs = list(canonicals)
        outputs = list(canonicals.values())
        parsed = whatwg_parse(inputs + outputs)
        for index, value in enumerate(inputs):
            canonical = canonicals[value]
            typed, forwarded = parsed[index], parsed[len(inputs) + index]
            with self.subTest(value=value):
                assert typed is not None
                assert forwarded is not None
                self.assertEqual(typed["href"], forwarded["href"])
                self.assertEqual(_authority(canonical), forwarded["host"])
                self.assertEqual(canonical.split(":", 1)[0] + ":", typed["protocol"])
                self.assertEqual(
                    registrable_site(canonical), registrable_site(typed["href"])
                )
                accepted += 1
        return accepted

    def test_the_browser_loads_the_site_checked_for_every_accepted_example(
        self,
    ) -> None:
        self.assertEqual(
            len(ACCEPTED), self.assert_browser_reads_the_same_site(list(ACCEPTED))
        )

    def test_the_browser_keeps_each_ascii_canonical_form_as_written(self) -> None:
        canonicals = [value for value in ACCEPTED.values() if value.isascii()]
        parsed = whatwg_parse(canonicals)
        for canonical, page in zip(canonicals, parsed, strict=True):
            with self.subTest(canonical=canonical):
                assert page is not None
                self.assertEqual(canonical, page["href"])

    def test_the_browser_loads_the_site_checked_for_every_fuzzed_address_accepted(
        self,
    ) -> None:
        accepted = self.assert_browser_reads_the_same_site(fuzzed_addresses())
        self.assertGreater(accepted, FUZZ_CASES // 20)

    def test_the_refused_issue_examples_would_have_been_checked_as_another_site(
        self,
    ) -> None:
        crafted = (
            "https://blocked.example\\@other.example/",
            "https://glaßdoor.com/",
            "http://0x7f.1/",
            "https://%62locked.example/",
        )
        parsed = whatwg_parse(crafted)
        for value, page in zip(crafted, parsed, strict=True):
            with self.subTest(value=value):
                assert page is not None
                self.assertNotEqual(
                    registrable_site(value), registrable_site(page["href"])
                )
                with self.assertRaises(UnsafeUrl):
                    canonical_url(value)


if __name__ == "__main__":
    unittest.main()
