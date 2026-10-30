from __future__ import annotations

import itertools
import tempfile
import unittest
from collections.abc import Mapping, Sequence
from pathlib import Path

from benchmark.input.traces import (
    SHIFT,
    Keystroke,
    aalto_windows,
    capture_hops,
    capture_windows,
    keyrecs_windows,
    sapimouse_hops,
    windows,
)


def _move(at: float, x: float, y: float, section: str = "targets") -> list[object]:
    return [
        "pointermove",
        at,
        x,
        y,
        0,
        1,
        0,
        1,
        1,
        "mouse",
        1,
        1,
        0,
        0,
        0,
        section,
        0,
        0,
    ]


def _button(kind: str, at: float, x: float, y: float) -> list[object]:
    return [kind, at, x, y, 1, 0, 0.5, 1, 1, "mouse", 1, 1, 0, 0, 0, "targets", 0, 0]


def _record(
    pointer: list[list[object]],
    targets: Sequence[Mapping[str, object]],
    keys=(),
    phrases=(),
) -> dict[str, object]:
    return {
        "schema": 1,
        "pointer": pointer,
        "targets": targets,
        "rounds": [{"index": 0, "device": "agent"}],
        "keys": list(keys),
        "phrases": list(phrases),
        "inputs": [],
    }


class SapiMouseTests(unittest.TestCase):
    def write(self, rows: list[str]) -> Path:
        root = Path(tempfile.mkdtemp())
        (root / "user7").mkdir()
        (root / "user7" / "session_2020_01_01_1min.csv").write_text(
            "client timestamp,button,state,x,y\n" + "\n".join(rows) + "\n"
        )
        return root

    def test_keeps_clean_left_click_hops_and_drops_drags(self) -> None:
        rows = [
            "0,Left,Released,100,100",
            *(f"{10 + i * 16},NoButton,Move,{100 + i * 20},100" for i in range(10)),
            "200,Left,Pressed,280,100",
            "280,Left,Released,280,100",
            "300,NoButton,Move,290,110",
            "320,Left,Pressed,300,120",
            "330,Left,Drag,350,150",
            "400,Left,Released,400,200",
        ]
        hops = list(sapimouse_hops(self.write(rows)))

        self.assertEqual(len(hops), 1)
        self.assertEqual(hops[0].group, "user7")
        self.assertEqual(hops[0].hold_ms, 80)
        self.assertAlmostEqual(hops[0].distance, 180)


class CaptureTests(unittest.TestCase):
    def test_hops_run_between_target_hits_and_skip_the_entry(self) -> None:
        pointer = [
            _move(0, 10, 10),
            _button("pointerdown", 5, 10, 10),
            _button("pointerup", 50, 10, 10),
        ]
        pointer += [_move(60 + i * 8, 10 + i * 30, 10) for i in range(10)]
        pointer += [
            _button("pointerdown", 200, 280, 10),
            _button("pointerup", 240, 280, 10),
        ]
        targets = [
            {
                "round": 0,
                "index": 0,
                "x": 0,
                "y": 0,
                "width": 20,
                "height": 20,
                "hitAt": 50,
            },
            {
                "round": 0,
                "index": 1,
                "x": 270,
                "y": 0,
                "width": 20,
                "height": 20,
                "hitAt": 241,
            },
        ]
        hops = list(capture_hops(_record(pointer, targets), "agent", "arm/run"))

        self.assertEqual(len(hops), 1)
        self.assertEqual(hops[0].hold_ms, 40)
        assert hops[0].target is not None
        self.assertEqual(hops[0].target.x, 270)

    def test_clicks_off_target_are_not_hops(self) -> None:
        pointer = [_button("pointerdown", 5, 10, 10), _button("pointerup", 50, 10, 10)]
        pointer += [_move(60 + i * 8, 10 + i * 30, 10) for i in range(10)]
        pointer += [
            _button("pointerdown", 200, 280, 10),
            _button("pointerup", 240, 280, 10),
        ]
        targets = [
            {
                "round": 0,
                "index": 0,
                "x": 0,
                "y": 0,
                "width": 20,
                "height": 20,
                "hitAt": 50,
            }
        ]

        self.assertEqual(
            list(capture_hops(_record(pointer, targets), "agent", "g")), []
        )

    def test_key_windows_rebuild_characters_from_positions(self) -> None:
        phrase = "abcdefghijklmnopqrstuvwxy"
        keys = []
        for position in range(len(phrase)):
            keys.append(["down", position * 100, 0, position, "char", 0, 1])
            keys.append(["up", position * 100 + 60, 0, position, "key", 0, 1])
        window = list(
            capture_windows(_record([], [], keys, [phrase]), "agent", "arm/run")
        )

        self.assertEqual(len(window), 1)
        self.assertEqual("".join(s.char for s in window[0].strokes), phrase)
        self.assertEqual(window[0].group, "arm/run/0")


class WindowTests(unittest.TestCase):
    def test_edits_split_windows(self) -> None:
        strokes = [Keystroke("a", i * 100, i * 100 + 50) for i in range(45)]
        strokes.insert(10, Keystroke("\x00edit", 1000, 1050))

        self.assertEqual(len(list(windows("s", "g", strokes))), 1)

    def test_short_runs_are_dropped(self) -> None:
        self.assertEqual(
            list(windows("s", "g", [Keystroke("a", i, i + 1) for i in range(5)])), []
        )


class DatasetTests(unittest.TestCase):
    def test_keyrecs_chains_digraphs_into_strokes(self) -> None:
        root = Path(tempfile.mkdtemp())
        header = "participant,session,key1,key2,DU.key1.key1,DD.key1.key2,DU.key1.key2,UD.key1.key2,UU.key1.key2 ,\n"
        text = "Shiftabcdefghijklmnopqrstuvwxyz"
        names = ["Shift", *"abcdefghijklmnopqrstuvwxyz"]
        rows = [
            f"p001,1,{a},{b},0.08,0.15,0,0.07,0,\n"
            for a, b in itertools.pairwise(names)
        ]
        (root / "free.csv").write_text(header + "".join(rows))
        result = list(keyrecs_windows(root / "free.csv"))

        self.assertTrue(text)
        self.assertEqual(len(result), 1)
        self.assertEqual(result[0].strokes[0].char, SHIFT)
        self.assertEqual(result[0].strokes[1].down - result[0].strokes[0].down, 150)

    def test_aalto_reads_sections(self) -> None:
        root = Path(tempfile.mkdtemp())
        lines = [
            "PARTICIPANT_ID\tTEST_SECTION_ID\tSENTENCE\tUSER_INPUT\tKEYSTROKE_ID\tPRESS_TIME\tRELEASE_TIME\tLETTER\tKEYCODE"
        ]
        for i, letter in enumerate(
            [
                "SHIFT",
                "a",
                "b",
                "c",
                "d",
                "e",
                "f",
                "g",
                "h",
                "i",
                "j",
                "k",
                "l",
                "m",
                "n",
                "o",
                "p",
                "q",
                "r",
                "s",
                "t",
                "u",
            ]
        ):
            lines.append(
                f"5\t9\ts\ts\t{i}\t{1000 + i * 120}\t{1080 + i * 120}\t{letter}\t0"
            )
        (root / "5_keystrokes.txt").write_text("\n".join(lines) + "\n")
        result = list(aalto_windows(root))

        self.assertEqual(len(result), 1)
        self.assertEqual(result[0].group, "5")
        self.assertEqual(result[0].strokes[0].char, SHIFT)
