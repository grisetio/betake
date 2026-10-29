from __future__ import annotations

import random
import unittest
from typing import cast

from live_web.keystrokes import (
    CHORD_STAGGER,
    COMMAND_KEY,
    KEY_GAP,
    KEY_HOLD,
    Pace,
    paste_text,
    press_chord,
    type_keys,
)


class Recorder:
    def __init__(self) -> None:
        self.events: list[tuple[str, object]] = []

    async def down(self, key: str) -> None:
        self.events.append(("down", key))

    async def up(self, key: str) -> None:
        self.events.append(("up", key))

    async def insert_text(self, text: str) -> None:
        self.events.append(("insert", text))

    async def sleep(self, seconds: float) -> None:
        self.events.append(("sleep", seconds))


class PaceTests(unittest.TestCase):
    def test_samples_vary_and_stay_within_their_bounds(self) -> None:
        rng = random.Random(7)
        for pace in (KEY_HOLD, KEY_GAP, CHORD_STAGGER):
            with self.subTest(pace=pace):
                samples = [pace.sample(rng) for _ in range(500)]
                self.assertTrue(
                    all(pace.low <= sample <= pace.high for sample in samples)
                )
                self.assertGreater(len(set(samples)), 400)

    def test_extreme_draws_are_clamped(self) -> None:
        pace = Pace(median=0.1, spread=10.0, low=0.05, high=0.2)
        rng = random.Random(1)
        samples = {pace.sample(rng) for _ in range(200)}
        self.assertIn(pace.low, samples)
        self.assertIn(pace.high, samples)


class KeystrokeTests(unittest.IsolatedAsyncioTestCase):
    async def test_each_keyed_character_is_held_and_spaced_from_the_next(
        self,
    ) -> None:
        keyboard = Recorder()

        await type_keys(keyboard, "Ab\n", random.Random(3), keyboard.sleep)

        kinds = [kind for kind, _ in keyboard.events]
        self.assertEqual(
            ["down", "sleep", "up", "sleep"] * 2 + ["down", "sleep", "up"], kinds
        )
        self.assertEqual(
            ["A", "b", "\n"],
            [key for kind, key in keyboard.events if kind == "down"],
        )
        holds = [cast("float", keyboard.events[index][1]) for index in (1, 5, 9)]
        gaps = [cast("float", keyboard.events[index][1]) for index in (3, 7)]
        self.assertTrue(all(KEY_HOLD.low <= hold <= KEY_HOLD.high for hold in holds))
        self.assertTrue(all(KEY_GAP.low <= gap <= KEY_GAP.high for gap in gaps))

    async def test_characters_without_a_key_are_inserted_at_the_same_pace(
        self,
    ) -> None:
        keyboard = Recorder()

        await type_keys(keyboard, "é\t", random.Random(3), keyboard.sleep)

        self.assertEqual(
            ["insert", "sleep", "insert"], [kind for kind, _ in keyboard.events]
        )

    async def test_a_chord_releases_in_reverse_order(self) -> None:
        keyboard = Recorder()

        await press_chord(keyboard, ("Meta", "a"), random.Random(3), keyboard.sleep)

        self.assertEqual(
            [("down", "Meta"), ("down", "a"), ("up", "a"), ("up", "Meta")],
            [event for event in keyboard.events if event[0] != "sleep"],
        )

    async def test_a_paste_inserts_the_whole_text_while_the_command_key_is_held(
        self,
    ) -> None:
        keyboard = Recorder()

        await paste_text(keyboard, "whole value", random.Random(3), keyboard.sleep)

        self.assertEqual(
            [
                ("down", COMMAND_KEY),
                ("insert", "whole value"),
                ("up", COMMAND_KEY),
            ],
            [event for event in keyboard.events if event[0] != "sleep"],
        )


if __name__ == "__main__":
    unittest.main()
