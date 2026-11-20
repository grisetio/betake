from __future__ import annotations

import unittest

from betake.firefox_data import DATA_BODY_EVENT, FirefoxResponseTap
from betake.response_bodies import ResponseBodies
from tests.firefox_state_vectors import (
    FIXTURE_ROOT,
    REGENERATE,
    drain,
    fixtures,
    render,
    responded,
    wire,
)

TAB = "tab-1"


class FirefoxStateVectorTests(unittest.TestCase):
    def test_checked_in_vectors_are_what_the_python_driver_does(self) -> None:
        expected = fixtures()
        present = {
            path.relative_to(FIXTURE_ROOT).as_posix()
            for path in FIXTURE_ROOT.rglob("*.json")
        }

        self.assertEqual(present, set(expected), f"run {REGENERATE}")
        for relative, content in expected.items():
            with self.subTest(relative):
                self.assertEqual(
                    (FIXTURE_ROOT / relative).read_text(encoding="utf-8"),
                    render(content),
                    f"run {REGENERATE}",
                )


class UnportedTimingTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_response_without_a_body_takes_a_read_slot_until_the_loop_turns(
        self,
    ) -> None:
        for turned, kept in ((False, 0), (True, 1)):
            with self.subTest(turned=turned):
                tap = FirefoxResponseTap(ResponseBodies(max_reading=1))
                tap.event(TAB, responded("h1", "1", "", body=False)["message"])
                if turned:
                    await drain()
                tap.event(TAB, responded("h1", "2", "")["message"])
                tap.event(
                    TAB, {"name": DATA_BODY_EVENT, "request": "2", "body": wire(b"[1]")}
                )

                self.assertEqual(kept, len(await tap.captured(TAB, 1.0)))


if __name__ == "__main__":
    unittest.main()
