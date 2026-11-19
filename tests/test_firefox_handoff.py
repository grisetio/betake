from __future__ import annotations

import asyncio
import math
import random
import unittest
from collections.abc import Mapping
from typing import cast
from unittest import mock

from betake.challenge_input import SETTLE_DELAY_SECONDS, Point
from betake.driver import (
    NO_FOCUSED_FIELD,
    DriverBox,
    DriverFrame,
    DriverPoint,
    FilledLogin,
    FocusedField,
    KeyPress,
    KeyStroke,
    LoginRole,
    PanGesture,
    PanPhase,
    PastedText,
    PathPoint,
    PointerAim,
    PointerButton,
    PointerMove,
    PointerPath,
    PointerPress,
    PointerTap,
    TextEntry,
    WheelTurn,
    WindowRoom,
    WindowSize,
)
from betake.firefox_channel import BinaryFrame
from betake.firefox_driver import PATCH_GATES
from betake.firefox_handoff import (
    COMPOSITOR_SOURCE,
    FRAME_CAPTURE_GATE,
    SNAPSHOT_SOURCE,
    STREAM_FRAMES_PER_SECOND,
    STREAM_SNAPSHOT_SPACING,
    VIEWER_SETTLE_SECONDS,
    FirefoxHandoffOperations,
    StreamState,
    frame_of,
    stream_source,
    typed_plans,
    window_room_of,
)
from betake.firefox_input import InputState, Plan, View, admitted_ms
from betake.protocol.errors import INVALID_TARGET, ProtocolError
from tests.test_firefox_input import on_linux, on_macos

VIEW = {
    "clientWidth": 800,
    "clientHeight": 600,
    "scrollX": 0,
    "scrollY": 0,
    "screenX": 100,
    "screenY": 40,
}
TAB = "tab-1"
HANDLE = "7"


def manifest(*gates: list[str]) -> dict[str, object]:
    return {"format": 1, "patches": [{"name": "p", "gates": g} for g in gates]}


class Handoff(FirefoxHandoffOperations):
    def __init__(
        self,
        *,
        fails: set[str] | None = None,
        source: str = SNAPSHOT_SOURCE,
        started: object = None,
    ) -> None:
        self._input = InputState(random.Random(3))
        self._streams = StreamState()
        self.calls: list[tuple[str, dict[str, object]]] = []
        self.fails = fails or set()
        self.source = source
        self.started = {} if started is None else started
        self.field: object = None
        self.alike: object = False
        self.pasted: object = True
        self.aim_stops_at: Point | None = None
        self.stop_asked = asyncio.Event()
        self.aim_sent = asyncio.Event()
        self.viewports: list[dict[str, object]] = []
        self.window: object = {}

    def _handle(self, tab_id: str) -> str:
        return HANDLE

    def _stream_source(self) -> str:
        return self.source

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        self.calls.append((method, dict(params or {})))
        if method in self.fails:
            raise RuntimeError("engine failed")
        if method == "input_read":
            if len(self.viewports) > 1:
                return {"value": self.viewports.pop(0)}
            return {"value": self.viewports[0] if self.viewports else VIEW}
        if method in {"window_room", "window_size"}:
            return self.window
        if method == "input_pointer":
            return None
        if method == "stream_start":
            return self.started
        if method == "field_focused":
            return self.field
        if method == "pan_alike":
            return self.alike
        if method == "field_paste":
            return self.pasted
        if method == "input_stop":
            self.stop_asked.set()
        if method == "input_run" and "stop" in (params or {}):
            self.aim_sent.set()
            if self.aim_stops_at is not None:
                await self.stop_asked.wait()
                return {
                    "stopped": True,
                    "pointer": [self.aim_stops_at.x, self.aim_stops_at.y],
                }
        if method == "input_run" and any(
            step["kind"] == "clear"
            for step in cast("list[dict[str, object]]", (params or {})["steps"])
        ):
            return {"pasted": self.pasted}
        return {}

    def methods(self) -> list[str]:
        return [method for method, _ in self.calls]

    def runs(self) -> list[dict[str, object]]:
        return [params for method, params in self.calls if method == "input_run"]

    def steps(self) -> list[dict[str, object]]:
        return [
            step
            for params in self.runs()
            for step in cast("list[dict[str, object]]", params["steps"])
        ]


def frame(header: Mapping[str, object], payload: bytes = b"\xff\xd8") -> BinaryFrame:
    return BinaryFrame(header, payload)


class StreamSourceTests(unittest.TestCase):
    def test_the_compositor_runs_only_on_a_build_that_carries_its_enabled_gate(
        self,
    ) -> None:
        carried = manifest(["MOZ_HEADLESS_DRAG"], [FRAME_CAPTURE_GATE])
        enabled = {FRAME_CAPTURE_GATE: "1"}

        self.assertEqual(COMPOSITOR_SOURCE, stream_source(carried, enabled))
        self.assertEqual(
            SNAPSHOT_SOURCE, stream_source(manifest(["MOZ_HEADLESS_DRAG"]), enabled)
        )
        self.assertEqual(SNAPSHOT_SOURCE, stream_source(carried, {}))
        self.assertEqual(SNAPSHOT_SOURCE, stream_source(None, enabled))
        self.assertEqual(SNAPSHOT_SOURCE, stream_source({"patches": None}, enabled))

    def test_the_patched_build_enables_frame_capture(self) -> None:
        self.assertEqual("1", PATCH_GATES[FRAME_CAPTURE_GATE])


class FrameParsingTests(unittest.TestCase):
    def test_a_frame_names_its_stream_and_the_viewport_it_shows(self) -> None:
        parsed = frame_of(
            frame({"type": "frame", "stream": 3, "width": 1366, "height": 683})
        )

        self.assertEqual((3, DriverFrame(b"\xff\xd8", 1366, 683)), parsed)

    def test_malformed_frames_are_dropped(self) -> None:
        for header, payload in (
            ({"type": "other", "stream": 3, "width": 1, "height": 1}, b"x"),
            ({"type": "frame", "stream": True, "width": 1, "height": 1}, b"x"),
            ({"type": "frame", "stream": 3, "width": 0, "height": 1}, b"x"),
            ({"type": "frame", "stream": 3, "width": 1.5, "height": 1}, b"x"),
            ({"type": "frame", "stream": 3, "height": 1}, b"x"),
            ({"type": "frame", "stream": 3, "width": 1, "height": 1}, b""),
        ):
            with self.subTest(header=header, payload=payload):
                self.assertIsNone(frame_of(frame(header, payload)))


class StreamTests(unittest.IsolatedAsyncioTestCase):
    async def test_frames_reach_the_viewer_only_while_its_stream_runs(self) -> None:
        handoff = Handoff()
        received: list[DriverFrame] = []
        header = {"type": "frame", "stream": 1, "width": 10, "height": 20}

        async with handoff.stream_tab(TAB, received.append):
            handoff._on_binary(frame(header))
            handoff._on_binary(frame({**header, "stream": 2}))
        handoff._on_binary(frame(header))

        self.assertEqual([DriverFrame(b"\xff\xd8", 10, 20)], received)
        self.assertEqual(
            ["stream_start", "stream_stop", "input_release"], handoff.methods()
        )
        started = handoff.calls[0][1]
        self.assertEqual((1, HANDLE), (started["stream"], started["tab"]))
        self.assertEqual(1000 / STREAM_FRAMES_PER_SECOND, started["intervalMs"])
        self.assertEqual(STREAM_SNAPSHOT_SPACING, started["snapshotSpacing"])
        self.assertEqual({"stream": 1}, handoff.calls[1][1])
        self.assertEqual({"tab": HANDLE}, handoff.calls[2][1])

    async def test_the_stream_asks_for_the_source_and_records_the_one_that_runs(
        self,
    ) -> None:
        handoff = Handoff(source=COMPOSITOR_SOURCE, started={"source": SNAPSHOT_SOURCE})

        async with handoff.stream_tab(TAB, lambda frame: None):
            running = dict(handoff._streams.sources)

        self.assertEqual(COMPOSITOR_SOURCE, handoff.calls[0][1]["source"])
        self.assertEqual({TAB: SNAPSHOT_SOURCE}, running)
        self.assertEqual({}, handoff._streams.sources)

    async def test_each_stream_gets_its_own_number(self) -> None:
        handoff = Handoff()
        for _ in range(2):
            async with handoff.stream_tab(TAB, lambda frame: None):
                pass

        self.assertEqual(
            [1, 2],
            [
                params["stream"]
                for method, params in handoff.calls
                if method == "stream_start"
            ],
        )

    async def test_an_aim_still_running_when_the_stream_ends_is_stopped(self) -> None:
        handoff = Handoff()
        handoff.aim_stops_at = Point(350.0, 210.0)

        async with handoff.stream_tab(TAB, lambda frame: None):
            await handoff.forward_input(TAB, PointerAim(DriverPoint(40, 30)))
            await handoff.aim_sent.wait()

        self.assertIn("input_stop", handoff.methods())
        self.assertEqual({}, handoff._streams.aims)
        self.assertEqual(Point(350.0, 210.0), handoff._input.pointers[TAB])

    async def test_held_input_is_released_even_when_stopping_fails(self) -> None:
        handoff = Handoff(fails={"stream_stop"})

        async with handoff.stream_tab(TAB, lambda frame: None):
            pass

        self.assertEqual(
            ["stream_start", "stream_stop", "input_release"], handoff.methods()
        )
        self.assertEqual({}, handoff._streams.handlers)

    async def test_a_stream_that_fails_to_start_keeps_no_handler(self) -> None:
        handoff = Handoff(fails={"stream_start"})

        with self.assertRaises(RuntimeError):
            async with handoff.stream_tab(TAB, lambda frame: None):
                pass

        self.assertEqual({}, handoff._streams.handlers)


@on_macos
class ForwardedInputTests(unittest.IsolatedAsyncioTestCase):
    async def test_pointer_input_lands_on_the_screen_point_the_viewer_shows(
        self,
    ) -> None:
        handoff = Handoff()
        point = DriverPoint(40.5, 30)

        await handoff.forward_input(TAB, PointerMove(point))
        await handoff.forward_input(
            TAB, PointerPress(point, PointerButton.RIGHT, pressed=True)
        )
        await handoff.forward_input(
            TAB, PointerPress(point, PointerButton.RIGHT, pressed=False)
        )
        await handoff.forward_input(TAB, WheelTurn(point, DriverPoint(0, 120)))

        self.assertEqual(
            [
                {"kind": "move", "at": 0.0, "x": 140.5, "y": 70.0},
                {"kind": "down", "at": 0.0, "x": 140.5, "y": 70.0, "button": 2},
                {"kind": "up", "at": 0.0, "x": 140.5, "y": 70.0, "button": 2},
                {
                    "kind": "wheel",
                    "at": 0.0,
                    "x": 140.5,
                    "y": 70.0,
                    "dx": 0.0,
                    "dy": 120.0,
                },
            ],
            handoff.steps(),
        )
        self.assertEqual(1, handoff.methods().count("input_read"))
        self.assertTrue(
            all(run["hold"] is True and run["queue"] is True for run in handoff.runs())
        )
        self.assertEqual(
            (140.5, 70.0),
            (handoff._input.pointers[TAB].x, handoff._input.pointers[TAB].y),
        )

    async def test_a_path_moves_through_every_point_at_its_offset_in_one_run(
        self,
    ) -> None:
        handoff = Handoff()
        path = PointerPath(
            (
                PathPoint(DriverPoint(10, 20), 500.0),
                PathPoint(DriverPoint(11, 21), 504.0),
                PathPoint(DriverPoint(12, 22), 504.0),
                PathPoint(DriverPoint(950, 22), 508.5),
            )
        )

        await handoff.forward_input(TAB, path)

        self.assertEqual(1, len(handoff.runs()))
        self.assertEqual(
            [
                {"kind": "move", "at": 0.0, "x": 110.0, "y": 60.0},
                {"kind": "move", "at": 4.0, "x": 111.0, "y": 61.0},
                {"kind": "move", "at": 4.0, "x": 112.0, "y": 62.0},
                {"kind": "move", "at": 8.5, "x": 899.0, "y": 62.0},
            ],
            handoff.steps(),
        )

    async def test_points_past_the_frame_edge_stay_inside_the_viewport(
        self,
    ) -> None:
        handoff = Handoff()

        await handoff.forward_input(TAB, PointerMove(DriverPoint(800, 600)))

        step = handoff.steps()[0]
        self.assertEqual((899, 639), (step["x"], step["y"]))

    async def test_keys_go_down_and_up_as_the_person_presses_them(self) -> None:
        handoff = Handoff()

        await handoff.forward_input(TAB, KeyPress("Shift", pressed=True))
        await handoff.forward_input(TAB, KeyPress("A", pressed=True))
        await handoff.forward_input(TAB, KeyPress("A", pressed=False))
        await handoff.forward_input(TAB, KeyPress("CapsLock", pressed=True))
        await handoff.forward_input(TAB, KeyPress("Shift", pressed=False))

        self.assertEqual(
            [
                ("keydown", "Shift", "ShiftLeft"),
                ("keydown", "A", "KeyA"),
                ("keyup", "A", "KeyA"),
                ("keydown", "CapsLock", "CapsLock"),
                ("keyup", "Shift", "ShiftLeft"),
            ],
            [(step["kind"], step["key"], step["code"]) for step in handoff.steps()],
        )
        self.assertEqual(5, len(handoff.runs()))

    async def test_entered_text_is_typed_as_keys(self) -> None:
        handoff = Handoff()

        await handoff.forward_input(TAB, TextEntry("Hi é"))

        steps = handoff.steps()
        self.assertEqual(
            ["Shift", "H", "i", " "],
            [step["key"] for step in steps if step["kind"] == "keydown"],
        )
        self.assertEqual(
            [{"kind": "compose", "text": "é"}],
            [
                {"kind": step["kind"], "text": step["text"]}
                for step in steps
                if step["kind"] == "compose"
            ],
        )
        self.assertNotIn("copy", [step["kind"] for step in steps])

    async def test_pasted_text_is_typed_with_held_modifiers_lifted_then_restored(
        self,
    ) -> None:
        handoff = Handoff()

        await handoff.forward_input(TAB, KeyPress("Meta", pressed=True))
        await handoff.forward_input(TAB, KeyPress("Shift", pressed=True))
        await handoff.forward_input(TAB, TextEntry("wq"))
        await handoff.forward_input(TAB, KeyPress("Shift", pressed=False))
        await handoff.forward_input(TAB, KeyPress("Meta", pressed=False))

        self.assertEqual(
            [
                ("keydown", "Meta"),
                ("keydown", "Shift"),
                ("keyup", "Shift"),
                ("keyup", "Meta"),
                ("keydown", "w"),
                ("keyup", "w"),
                ("keydown", "q"),
                ("keyup", "q"),
                ("keydown", "Meta"),
                ("keydown", "Shift"),
                ("keyup", "Shift"),
                ("keyup", "Meta"),
            ],
            [(step["kind"], step["key"]) for step in handoff.steps()],
        )

    async def test_a_paste_reaches_the_tab_at_once_as_one_paste_with_no_keys(
        self,
    ) -> None:
        handoff = Handoff()
        text = "first line\n\tsecond é"

        await handoff.forward_input(TAB, PastedText(text))

        self.assertEqual(["input_run", "field_paste"], handoff.methods())
        self.assertEqual([[]], [run["steps"] for run in handoff.runs()])
        self.assertEqual(
            ("field_paste", {"tab": HANDLE, "text": text}), handoff.calls[-1]
        )

    async def test_a_paste_never_lands_while_a_forwarded_modifier_is_down(
        self,
    ) -> None:
        handoff = Handoff()

        await handoff.forward_input(TAB, KeyPress("Meta", pressed=True))
        await handoff.forward_input(TAB, PastedText("hunter2"))
        await handoff.forward_input(TAB, KeyPress("Meta", pressed=False))

        self.assertEqual(
            ["input_run", "input_run", "field_paste", "input_run", "input_run"],
            handoff.methods(),
        )
        self.assertEqual(
            [
                [("keydown", "Meta")],
                [("keyup", "Meta")],
                [("keydown", "Meta")],
                [("keyup", "Meta")],
            ],
            [
                [
                    (step["kind"], step["key"])
                    for step in cast("list[dict[str, object]]", run["steps"])
                    if step["kind"] in {"keydown", "keyup"}
                ]
                for run in handoff.runs()
            ],
        )

    async def test_a_paste_nothing_took_fails_without_naming_the_text(
        self,
    ) -> None:
        for handoff in (Handoff(), Handoff(fails={"field_paste"})):
            handoff.pasted = False
            with self.subTest(fails=handoff.fails):
                with self.assertRaises(Exception) as raised:
                    await handoff.forward_input(TAB, PastedText("hunter2"))
                self.assertEqual("field_paste", handoff.methods()[-1])
                self.assertNotIn("hunter2", str(raised.exception))
                self.assertNotIn("hunter2", repr(raised.exception))
        refused = Handoff()
        refused.pasted = False
        with self.assertRaises(ProtocolError) as raised:
            await refused.forward_input(TAB, PastedText("hunter2"))
        self.assertEqual(INVALID_TARGET, raised.exception.code)

    def chorded(self, handoff: Handoff) -> list[list[tuple[object, ...]]]:
        return [
            [
                (step["kind"], step.get("key", step.get("text")), step.get("frame", 0))
                for step in cast("list[dict[str, object]]", run["steps"])
            ]
            for run in handoff.runs()
        ]

    async def test_the_paste_chord_presses_the_tabs_own_v_on_its_held_command(
        self,
    ) -> None:
        handoff = Handoff()

        await handoff.forward_input(TAB, KeyPress("Meta", pressed=True))
        await handoff.forward_input(TAB, PastedText("hunter2", chord=True))
        await handoff.forward_input(TAB, KeyPress("Meta", pressed=False))

        self.assertNotIn("field_paste", handoff.methods())
        self.assertEqual(
            [
                [("keydown", "Meta", 0)],
                [
                    ("copy", "hunter2", None),
                    ("keydown", "v", 0),
                    ("keyup", "v", 0),
                    ("clear", None, None),
                ],
                [("keyup", "Meta", 0)],
            ],
            self.chorded(handoff),
        )

    async def test_the_paste_chord_lifts_other_modifiers_for_the_tabs_command_v(
        self,
    ) -> None:
        for held, lifted in (
            (("Control",), [("keyup", "Control", 0)]),
            (("Meta", "Shift"), [("keyup", "Shift", 0)]),
            ((), []),
        ):
            with self.subTest(held=held):
                handoff = Handoff()
                for name in held:
                    await handoff.forward_input(TAB, KeyPress(name, pressed=True))
                await handoff.forward_input(TAB, PastedText("hunter2", chord=True))
                chord = (
                    [("keydown", "v", 0), ("keyup", "v", 0)]
                    if "Meta" in held
                    else [
                        ("keydown", "Meta", 0),
                        ("keydown", "v", 0),
                        ("keyup", "v", 0),
                        ("keyup", "Meta", 0),
                    ]
                )
                restored = [[("keydown", name, 0) for _, name, _ in lifted]]
                self.assertEqual(
                    [
                        *([("keydown", name, 0)] for name in held),
                        [
                            *lifted,
                            ("copy", "hunter2", None),
                            *chord,
                            ("clear", None, None),
                        ],
                        *(restored if lifted else []),
                    ],
                    self.chorded(handoff),
                )

    async def test_a_paste_chord_nothing_took_fails_without_naming_the_text(
        self,
    ) -> None:
        for pasted in (False, None):
            with self.subTest(pasted=pasted):
                handoff = Handoff()
                handoff.pasted = pasted
                with self.assertRaises(ProtocolError) as raised:
                    await handoff.forward_input(TAB, PastedText("hunter2", chord=True))
                self.assertEqual(INVALID_TARGET, raised.exception.code)
                self.assertNotIn("hunter2", f"{raised.exception!s}{raised.exception!r}")
        failing = Handoff(fails={"input_run"})
        with self.assertRaises(RuntimeError) as raised:
            await failing.forward_input(TAB, PastedText("hunter2", chord=True))
        self.assertNotIn("hunter2", f"{raised.exception!s}{raised.exception!r}")

    async def test_a_tap_a_paste_and_enter_reach_the_tab_in_that_order(
        self,
    ) -> None:
        handoff = Handoff()

        await handoff.forward_input(TAB, PointerTap(DriverPoint(20, 30)))
        await handoff.forward_input(TAB, PastedText("hunter2"))
        await handoff.forward_input(TAB, KeyStroke("Enter"))

        self.assertEqual(
            ["input_run", "input_run", "field_paste", "input_run"],
            [method for method in handoff.methods() if method != "input_read"],
        )
        tap, activation, enter = handoff.runs()
        self.assertEqual(
            ["down", "up"],
            [
                step["kind"]
                for step in cast("list[dict[str, object]]", tap["steps"])
                if step["kind"] != "move"
            ],
        )
        self.assertEqual([], activation["steps"])
        self.assertEqual(
            [("keydown", "Enter"), ("keyup", "Enter")],
            [
                (step["kind"], step["key"])
                for step in cast("list[dict[str, object]]", enter["steps"])
            ],
        )

    async def test_a_fill_reaches_the_tab_as_one_call_with_only_its_values(
        self,
    ) -> None:
        handoff = Handoff()

        await handoff.forward_input(TAB, KeyPress("Meta", pressed=True))
        await handoff.forward_input(TAB, FilledLogin("ada@example.com", "hunter2"))
        await handoff.forward_input(TAB, FilledLogin(password="hunter3"))
        await handoff.forward_input(TAB, FilledLogin(code="482193"))

        self.assertEqual(
            ["input_run", "field_fill", "field_fill", "field_fill"], handoff.methods()
        )
        self.assertEqual(
            [
                {"tab": HANDLE, "username": "ada@example.com", "password": "hunter2"},
                {"tab": HANDLE, "password": "hunter3"},
                {"tab": HANDLE, "code": "482193"},
            ],
            [params for method, params in handoff.calls if method == "field_fill"],
        )

    async def test_a_tap_a_fill_and_enter_reach_the_tab_in_that_order(
        self,
    ) -> None:
        handoff = Handoff()

        await handoff.forward_input(TAB, PointerTap(DriverPoint(20, 30)))
        await handoff.forward_input(TAB, FilledLogin("ada", "hunter2"))
        await handoff.forward_input(TAB, KeyStroke("Enter"))

        self.assertEqual(
            ["input_run", "field_fill", "input_run"],
            [method for method in handoff.methods() if method != "input_read"],
        )

    async def test_a_browser_shortcut_from_the_viewer_never_reaches_the_tab(
        self,
    ) -> None:
        for modifiers, key in (
            (("Meta",), "w"),
            (("Meta",), "q"),
            (("Meta",), "l"),
            (("Control",), "w"),
            (("Control",), "Tab"),
            (("Meta", "Shift"), "A"),
        ):
            with self.subTest(modifiers=modifiers, key=key):
                handoff = Handoff()
                for modifier in modifiers:
                    await handoff.forward_input(TAB, KeyPress(modifier, pressed=True))
                await handoff.forward_input(TAB, KeyPress(key, pressed=True))
                await handoff.forward_input(TAB, KeyPress(key, pressed=False))

                self.assertEqual(
                    list(modifiers),
                    [step["key"] for step in handoff.steps()],
                )

    async def test_editing_chords_and_alt_graph_characters_reach_the_tab(
        self,
    ) -> None:
        for modifiers, key in (
            (("Meta",), "a"),
            (("Meta",), "z"),
            (("Meta", "Shift"), "Z"),
            (("Control", "Alt"), "@"),
            (("Alt",), "@"),
        ):
            with self.subTest(modifiers=modifiers, key=key):
                handoff = Handoff()
                for modifier in modifiers:
                    await handoff.forward_input(TAB, KeyPress(modifier, pressed=True))
                await handoff.forward_input(TAB, KeyPress(key, pressed=True))
                await handoff.forward_input(TAB, KeyPress(key, pressed=False))

                self.assertEqual(
                    [*modifiers, key, key],
                    [step["key"] for step in handoff.steps()],
                )

    async def test_a_key_released_after_its_shift_still_comes_up(self) -> None:
        handoff = Handoff()

        await handoff.forward_input(TAB, KeyPress("Shift", pressed=True))
        await handoff.forward_input(TAB, KeyPress("A", pressed=True))
        await handoff.forward_input(TAB, KeyPress("Shift", pressed=False))
        await handoff.forward_input(TAB, KeyPress("a", pressed=False))
        await handoff.forward_input(TAB, KeyPress("Enter", pressed=False))

        self.assertEqual(
            [("keydown", "KeyA"), ("keyup", "KeyA")],
            [
                (step["kind"], step["code"])
                for step in handoff.steps()
                if step["code"] == "KeyA"
            ],
        )
        self.assertNotIn("Enter", [step["key"] for step in handoff.steps()])

    async def test_a_new_stream_starts_with_no_keys_held(self) -> None:
        handoff = Handoff()

        async with handoff.stream_tab(TAB, lambda frame: None):
            await handoff.forward_input(TAB, KeyPress("Meta", pressed=True))
        async with handoff.stream_tab(TAB, lambda frame: None):
            await handoff.forward_input(TAB, TextEntry("w"))

        self.assertEqual(
            [("keydown", "Meta"), ("keydown", "w"), ("keyup", "w")],
            [(step["kind"], step["key"]) for step in handoff.steps()],
        )

    async def test_long_text_is_typed_in_runs_that_fit_the_deadline(self) -> None:
        handoff = Handoff()
        text = "a" * 400

        with mock.patch("betake.firefox_handoff.engine_timeout_ms", return_value=5_000):
            await handoff.forward_input(TAB, TextEntry(text))

        runs = handoff.runs()
        self.assertGreater(len(runs), 1)
        self.assertEqual(
            len(text),
            sum(1 for step in handoff.steps() if step["kind"] == "keydown"),
        )
        for run in runs:
            plan = Plan(random.Random(0))
            plan.steps = cast("list[dict[str, object]]", run["steps"])
            plan.elapsed_ms = float(cast("float", plan.steps[-1]["at"]))
            self.assertLess(admitted_ms(plan), 5_000)

    async def test_a_failed_run_recovers_the_pointer_and_raises(self) -> None:
        handoff = Handoff(fails={"input_run"})

        with self.assertRaises(RuntimeError):
            await handoff.forward_input(TAB, KeyPress("Enter", pressed=True))

        self.assertEqual(["input_run", "input_pointer"], handoff.methods())


def viewport(width: int, height: int) -> dict[str, object]:
    return {
        **VIEW,
        "width": width,
        "height": height,
        "clientWidth": width,
        "clientHeight": height,
    }


def keys_in(handoff: Handoff) -> list[list[tuple[object, ...]]]:
    return [
        [
            (step["kind"], step.get("key", step.get("text")))
            for step in cast("list[dict[str, object]]", run["steps"])
            if step["kind"] in {"keydown", "keyup", "copy", "clear"}
        ]
        for run in handoff.runs()
    ]


@on_linux
class LinuxForwardedInputTests(unittest.IsolatedAsyncioTestCase):
    async def test_the_viewers_command_key_reaches_the_tab_as_control(self) -> None:
        handoff = Handoff()

        await handoff.forward_input(TAB, KeyPress("Meta", pressed=True))
        await handoff.forward_input(TAB, KeyPress("a", pressed=True))
        await handoff.forward_input(TAB, KeyPress("a", pressed=False))
        await handoff.forward_input(TAB, KeyPress("Meta", pressed=False))

        self.assertEqual(
            [
                [("keydown", "Control")],
                [("keydown", "a")],
                [("keyup", "a")],
                [("keyup", "Control")],
            ],
            keys_in(handoff),
        )

    async def test_editing_chords_from_either_command_key_reach_the_tab(
        self,
    ) -> None:
        for modifiers, key in (
            (("Meta",), "z"),
            (("Control",), "a"),
            (("Meta", "Shift"), "Z"),
            (("Control", "Alt"), "@"),
        ):
            with self.subTest(modifiers=modifiers, key=key):
                handoff = Handoff()
                for modifier in modifiers:
                    await handoff.forward_input(TAB, KeyPress(modifier, pressed=True))
                await handoff.forward_input(TAB, KeyPress(key, pressed=True))
                await handoff.forward_input(TAB, KeyPress(key, pressed=False))

                self.assertEqual(
                    [*("Control" if m == "Meta" else m for m in modifiers), key, key],
                    [step["key"] for step in handoff.steps()],
                )

    async def test_a_linux_browser_shortcut_from_the_viewer_never_reaches_the_tab(
        self,
    ) -> None:
        for modifiers, key in (
            (("Meta",), "w"),
            (("Control",), "w"),
            (("Control",), "l"),
            (("Control",), "Tab"),
        ):
            with self.subTest(modifiers=modifiers, key=key):
                handoff = Handoff()
                for modifier in modifiers:
                    await handoff.forward_input(TAB, KeyPress(modifier, pressed=True))
                await handoff.forward_input(TAB, KeyPress(key, pressed=True))
                await handoff.forward_input(TAB, KeyPress(key, pressed=False))

                self.assertNotIn(key, [step["key"] for step in handoff.steps()])

    async def test_the_paste_chord_presses_control_v_whichever_command_is_held(
        self,
    ) -> None:
        for held in (("Meta",), ("Control",), ()):
            with self.subTest(held=held):
                handoff = Handoff()
                for name in held:
                    await handoff.forward_input(TAB, KeyPress(name, pressed=True))
                await handoff.forward_input(TAB, PastedText("hunter2", chord=True))
                chord = [("keydown", "v"), ("keyup", "v")]
                if not held:
                    chord = [("keydown", "Control"), *chord, ("keyup", "Control")]
                self.assertEqual(
                    [
                        *([("keydown", "Control")] for _ in held),
                        [("copy", "hunter2"), *chord, ("clear", None)],
                    ],
                    keys_in(handoff),
                )


class WindowTests(unittest.IsolatedAsyncioTestCase):
    def test_the_room_names_the_normal_window_its_chrome_and_the_screen(
        self,
    ) -> None:
        room = {
            "normal": {"width": 1440, "height": 824},
            "chrome": {"width": 0, "height": 85},
            "available_height": 824,
        }

        self.assertEqual(
            WindowRoom(WindowSize(1440, 824), WindowSize(0, 85), 824),
            window_room_of(room),
        )
        for broken in (
            None,
            {**room, "normal": {"width": 1440}},
            {**room, "chrome": {"width": -1, "height": 85}},
            {**room, "available_height": True},
        ):
            self.assertIsNone(window_room_of(broken), broken)

    async def test_the_room_is_read_from_the_tab_window(self) -> None:
        handoff = Handoff()
        handoff.window = {
            "normal": {"width": 1440, "height": 824},
            "chrome": {"width": 0, "height": 85},
            "available_height": 824,
        }

        room = await handoff.window_room(TAB)

        self.assertEqual(WindowSize(1440, 824), room and room.normal)
        self.assertEqual([("window_room", {"tab": HANDLE})], handoff.calls)

    async def test_sizing_waits_for_the_page_to_show_the_new_viewport(self) -> None:
        handoff = Handoff()
        handoff.window = {"width": 600, "height": 795}
        handoff.viewports = [
            viewport(1440, 739),
            viewport(1440, 739),
            viewport(600, 795),
        ]
        handoff._streams.views[TAB] = View.of(viewport(1440, 739))

        await handoff.size_window(TAB, WindowSize(600, 880))

        self.assertEqual(
            ("window_size", {"tab": HANDLE, "width": 600, "height": 880}),
            handoff.calls[0],
        )
        self.assertEqual(
            ["window_size", "input_read", "input_read", "input_read"],
            handoff.methods(),
        )
        self.assertNotIn(TAB, handoff._streams.views)

    async def test_restoring_asks_for_the_normal_window(self) -> None:
        handoff = Handoff()
        handoff.window = {"width": 1440, "height": 739}
        handoff.viewports = [viewport(1440, 739)]

        await handoff.size_window(TAB, None)

        self.assertEqual(("window_size", {"tab": HANDLE}), handoff.calls[0])

    async def test_the_next_input_maps_onto_the_resized_viewport(self) -> None:
        handoff = Handoff()
        handoff.viewports = [viewport(1440, 739)]
        await handoff.forward_input(TAB, PointerMove(DriverPoint(1000, 500)))
        handoff.window = {"width": 600, "height": 795}
        handoff.viewports = [viewport(600, 795)]

        await handoff.size_window(TAB, WindowSize(600, 880))
        await handoff.forward_input(TAB, PointerMove(DriverPoint(1000, 500)))

        moves = [step for step in handoff.steps() if step["kind"] == "move"]
        self.assertEqual((1100.0, 540.0), (moves[0]["x"], moves[0]["y"]))
        self.assertEqual((699.0, 540.0), (moves[-1]["x"], moves[-1]["y"]))

    async def test_a_pointer_left_outside_the_smaller_viewport_moves_inside(
        self,
    ) -> None:
        handoff = Handoff()
        handoff._input.pointers[TAB] = Point(1300.0, 700.0)
        handoff.window = {"width": 600, "height": 795}
        handoff.viewports = [viewport(600, 795)]

        await handoff.size_window(TAB, WindowSize(600, 880))

        self.assertEqual(Point(699.0, 700.0), handoff._input.pointers[TAB])

    async def test_a_page_that_never_shows_the_size_stops_the_wait(self) -> None:
        handoff = Handoff()
        handoff.window = {"width": 600, "height": 795}
        handoff.viewports = [viewport(1440, 739)]

        with mock.patch("betake.firefox_handoff.WINDOW_SETTLE_SECONDS", 0.05):
            await handoff.size_window(TAB, WindowSize(600, 880))

        self.assertGreater(handoff.methods().count("input_read"), 1)


class TypedPlanTests(unittest.TestCase):
    def test_every_character_is_typed_once_across_the_plans(self) -> None:
        plans = list(typed_plans("hello world", Plan(random.Random(1)), 400.0))

        self.assertGreater(len(plans), 1)
        typed = "".join(
            str(step["key"])
            for plan in plans
            for step in plan.steps
            if step["kind"] == "keydown"
        )
        self.assertEqual("hello world", typed)


class TouchPlanTests(unittest.IsolatedAsyncioTestCase):
    def kinds(self, steps: list[dict[str, object]]) -> list[object]:
        return [step["kind"] for step in steps]

    async def test_a_tap_glides_to_its_point_then_presses_and_releases(
        self,
    ) -> None:
        handoff = Handoff()

        await handoff.forward_input(TAB, PointerTap(DriverPoint(40.5, 30)))

        steps = handoff.steps()
        kinds = self.kinds(steps)
        self.assertEqual(["down", "up"], kinds[-2:])
        self.assertGreater(kinds.count("move"), 1)
        self.assertEqual(["move"] * (len(kinds) - 2), kinds[:-2])
        glide_end, down, up = steps[-3:]
        for step in (glide_end, down, up):
            self.assertEqual((140.5, 70.0), (step["x"], step["y"]))
        self.assertEqual([0, 0], [down["button"], up["button"]])
        self.assertGreater(cast("float", down["at"]), cast("float", glide_end["at"]))
        self.assertGreater(cast("float", up["at"]), cast("float", down["at"]))

    async def aimed(self, handoff: Handoff) -> None:
        await handoff._streams.aims[TAB].run

    async def test_an_aim_glides_to_its_point_without_pressing(self) -> None:
        handoff = Handoff()
        await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))

        await handoff.forward_input(TAB, PointerAim(DriverPoint(40.5, 30)))
        await self.aimed(handoff)

        steps = cast("list[dict[str, object]]", handoff.runs()[1]["steps"])
        self.assertGreater(len(steps), 1)
        self.assertEqual(["move"] * len(steps), self.kinds(steps))
        self.assertEqual((140.5, 70.0), (steps[-1]["x"], steps[-1]["y"]))
        self.assertEqual(Point(140.5, 70.0), handoff._input.pointers[TAB])

    async def test_an_aim_at_the_pointer_sends_nothing(self) -> None:
        handoff = Handoff()
        point = DriverPoint(40, 30)
        await handoff.forward_input(TAB, PointerMove(point))

        await handoff.forward_input(TAB, PointerAim(point))

        self.assertEqual(1, len(handoff.runs()))

    async def test_a_tap_after_its_aim_presses_without_gliding_again(self) -> None:
        handoff = Handoff()
        point = DriverPoint(40.5, 30)
        await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))
        await handoff.forward_input(TAB, PointerAim(point))

        await handoff.forward_input(TAB, PointerTap(point))

        down, up = cast("list[dict[str, object]]", handoff.runs()[2]["steps"])
        self.assertEqual(["down", "up"], [down["kind"], up["kind"]])
        self.assertEqual((140.5, 70.0), (down["x"], down["y"]))
        self.assertGreater(cast("float", down["at"]), 0)

    async def test_a_viewer_tap_settles_briefly_before_it_presses(self) -> None:
        low, high = (limit * 1000 for limit in VIEWER_SETTLE_SECONDS)
        for seed in range(40):
            handoff = Handoff()
            handoff._input = InputState(random.Random(seed))
            await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))

            await handoff.forward_input(TAB, PointerTap(DriverPoint(300, 200)))

            down, _ = cast("list[dict[str, object]]", handoff.runs()[1]["steps"])
            self.assertEqual("down", down["kind"])
            self.assertGreaterEqual(cast("float", down["at"]), low)
            self.assertLessEqual(cast("float", down["at"]), high)

    async def test_a_double_tap_presses_again_where_the_first_tap_left_off(
        self,
    ) -> None:
        handoff = Handoff()
        point = DriverPoint(40.5, 30)

        await handoff.forward_input(TAB, PointerTap(point))
        await handoff.forward_input(TAB, PointerTap(point, clicks=2))
        await handoff.forward_input(
            TAB, PointerTap(point, PointerButton.RIGHT, clicks=2)
        )

        runs = [cast("list[dict[str, object]]", run["steps"]) for run in handoff.runs()]
        self.assertEqual(["down", "up"], self.kinds(runs[1]))
        self.assertEqual([2, 2], [step["button"] for step in runs[2]])

    async def test_a_pan_reaches_its_point_then_scrolls_as_a_native_trackpad_pan(
        self,
    ) -> None:
        handoff = Handoff()
        point = DriverPoint(40, 30)
        await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))

        await handoff.forward_input(
            TAB, PanGesture(point, PanPhase.BEGIN, DriverPoint(0, 0))
        )
        await handoff.forward_input(
            TAB, PanGesture(point, PanPhase.UPDATE, DriverPoint(-4, 120))
        )
        await handoff.forward_input(
            TAB, PanGesture(point, PanPhase.END, DriverPoint(0, 0))
        )

        begin, update, end = (
            cast("list[dict[str, object]]", run["steps"]) for run in handoff.runs()[1:]
        )
        self.assertEqual("pan", self.kinds(begin)[-1])
        self.assertGreater(self.kinds(begin).count("move"), 1)
        self.assertEqual((140.0, 70.0), (begin[-2]["x"], begin[-2]["y"]))
        self.assertEqual(
            [
                {
                    "kind": "pan",
                    "phase": "update",
                    "x": 140.0,
                    "y": 70.0,
                    "dx": -4.0,
                    "dy": 120.0,
                },
                {
                    "kind": "pan",
                    "phase": "end",
                    "x": 140.0,
                    "y": 70.0,
                    "dx": 0.0,
                    "dy": 0.0,
                },
            ],
            [
                {key: value for key, value in step.items() if key != "at"}
                for step in (*update, *end)
            ],
        )

    async def test_a_pan_that_starts_under_the_pointer_does_not_glide(self) -> None:
        handoff = Handoff()
        point = DriverPoint(40, 30)
        await handoff.forward_input(TAB, PointerMove(point))

        await handoff.forward_input(
            TAB, PanGesture(point, PanPhase.BEGIN, DriverPoint(0, 0))
        )

        self.assertEqual(
            ["pan"],
            self.kinds(cast("list[dict[str, object]]", handoff.runs()[1]["steps"])),
        )

    async def test_a_pan_reach_settles_as_briefly_as_a_viewer_tap(self) -> None:
        low, high = (limit * 1000 for limit in VIEWER_SETTLE_SECONDS)

        def jump(plan: Plan, start: Point, end: Point) -> None:
            plan.add("move", x=end.x, y=end.y)

        for seed in range(40):
            handoff = Handoff()
            handoff._input = InputState(random.Random(seed))
            await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))

            with mock.patch.object(Plan, "glide", jump):
                await handoff.forward_input(
                    TAB,
                    PanGesture(DriverPoint(40, 30), PanPhase.BEGIN, DriverPoint(0, 0)),
                )

            steps = cast("list[dict[str, object]]", handoff.runs()[1]["steps"])
            glide_end, pan = steps[-2:]
            self.assertEqual(("move", "pan"), (glide_end["kind"], pan["kind"]))
            settle = cast("float", pan["at"]) - cast("float", glide_end["at"])
            self.assertGreaterEqual(settle, low)
            self.assertLessEqual(settle, high)

    async def pan(self, handoff: Handoff, point: DriverPoint, updates: int = 2) -> None:
        await handoff.forward_input(
            TAB, PanGesture(point, PanPhase.BEGIN, DriverPoint(0, 0))
        )
        for _ in range(updates):
            await handoff.forward_input(
                TAB, PanGesture(point, PanPhase.UPDATE, DriverPoint(-4, 120))
            )
        await handoff.forward_input(
            TAB, PanGesture(point, PanPhase.END, DriverPoint(0, 0))
        )

    def asked(self, handoff: Handoff) -> list[dict[str, object]]:
        return [params for method, params in handoff.calls if method == "pan_alike"]

    async def test_a_pan_the_page_scrolls_alike_runs_at_the_pointer_without_moving_it(
        self,
    ) -> None:
        handoff = Handoff()
        handoff.alike = True
        await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))

        await self.pan(handoff, DriverPoint(40, 30))

        self.assertEqual(
            [{"tab": HANDLE, "pointer": [300.0, 200.0], "finger": [40.0, 30.0]}],
            self.asked(handoff),
        )
        runs = [cast("list[dict[str, object]]", run["steps"]) for run in handoff.runs()]
        self.assertEqual([["pan"]] * 4, [self.kinds(run) for run in runs[1:]])
        self.assertEqual(
            [("begin", 400.0, 240.0)]
            + [("update", 400.0, 240.0)] * 2
            + [("end", 400.0, 240.0)],
            [(step["phase"], step["x"], step["y"]) for run in runs[1:] for step in run],
        )
        self.assertEqual(0.0, runs[1][0]["at"])
        self.assertEqual(Point(400.0, 240.0), handoff._input.pointers[TAB])

    async def test_a_pan_the_page_would_scroll_differently_reaches_the_finger_first(
        self,
    ) -> None:
        handoff = Handoff()
        await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))

        await self.pan(handoff, DriverPoint(40, 30))

        self.assertEqual(1, len(self.asked(handoff)))
        begin, *rest = (
            cast("list[dict[str, object]]", run["steps"]) for run in handoff.runs()[1:]
        )
        self.assertGreater(self.kinds(begin).count("move"), 1)
        self.assertEqual((140.0, 70.0), (begin[-2]["x"], begin[-2]["y"]))
        self.assertEqual(
            {(140.0, 70.0)},
            {(step["x"], step["y"]) for run in (begin[-1:], *rest) for step in run},
        )

    async def test_a_pan_whose_query_fails_reaches_the_finger_first(self) -> None:
        handoff = Handoff(fails={"pan_alike"})
        handoff.alike = True
        await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))

        await self.pan(handoff, DriverPoint(40, 30), updates=0)

        begin = cast("list[dict[str, object]]", handoff.runs()[1]["steps"])
        self.assertGreater(self.kinds(begin).count("move"), 1)
        self.assertEqual((140.0, 70.0), (begin[-1]["x"], begin[-1]["y"]))

    async def test_a_first_pan_with_no_pointer_yet_runs_at_the_finger_without_asking(
        self,
    ) -> None:
        handoff = Handoff()
        handoff.alike = True

        await self.pan(handoff, DriverPoint(40, 30), updates=1)

        self.assertEqual([], self.asked(handoff))
        self.assertEqual(
            [["pan"]] * 3,
            [
                self.kinds(cast("list[dict[str, object]]", run["steps"]))
                for run in handoff.runs()
            ],
        )
        self.assertEqual(
            {(140.0, 70.0)}, {(step["x"], step["y"]) for step in handoff.steps()}
        )

    async def test_each_gesture_asks_once_and_ends_its_anchor(self) -> None:
        handoff = Handoff()
        handoff.alike = True
        await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))
        await self.pan(handoff, DriverPoint(40, 30), updates=3)
        handoff.alike = False

        await self.pan(handoff, DriverPoint(60, 50), updates=1)

        self.assertEqual(
            [[300.0, 200.0], [300.0, 200.0]],
            [params["pointer"] for params in self.asked(handoff)],
        )
        second = cast("list[dict[str, object]]", handoff.runs()[6]["steps"])
        self.assertGreater(self.kinds(second).count("move"), 1)
        self.assertEqual(
            {(160.0, 90.0)},
            {
                (step["x"], step["y"])
                for run in handoff.runs()[6:]
                for step in cast("list[dict[str, object]]", run["steps"])
                if step["kind"] == "pan"
            },
        )

    async def test_a_pan_that_begins_during_an_aim_stops_it_and_scrolls_where_it_stopped(
        self,
    ) -> None:
        handoff = Handoff()
        handoff.alike = True
        handoff.aim_stops_at = Point(350.0, 210.0)
        await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))
        await handoff.forward_input(TAB, PointerAim(DriverPoint(40, 30)))
        await handoff.aim_sent.wait()

        await self.pan(handoff, DriverPoint(40, 30), updates=1)

        aim = handoff.runs()[1]
        self.assertIn(("input_stop", {"token": aim["stop"]}), handoff.calls)
        self.assertEqual(
            [[250.0, 170.0]], [params["pointer"] for params in self.asked(handoff)]
        )
        self.assertEqual(
            [("pan", 350.0, 210.0)] * 3,
            [
                (step["kind"], step["x"], step["y"])
                for run in handoff.runs()[2:]
                for step in cast("list[dict[str, object]]", run["steps"])
            ],
        )

    async def test_a_pan_that_begins_during_an_aim_reaches_on_from_where_it_stopped(
        self,
    ) -> None:
        handoff = Handoff()
        handoff.aim_stops_at = Point(350.0, 210.0)
        await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))
        await handoff.forward_input(TAB, PointerAim(DriverPoint(40, 30)))
        await handoff.aim_sent.wait()

        await self.pan(handoff, DriverPoint(40, 30), updates=0)

        begin = cast("list[dict[str, object]]", handoff.runs()[2]["steps"])
        self.assertGreater(self.kinds(begin).count("move"), 1)
        self.assertEqual(
            ("pan", 140.0, 70.0), tuple(begin[-1][k] for k in ("kind", "x", "y"))
        )
        first = begin[0]
        self.assertLess(
            math.hypot(
                cast("float", first["x"]) - 350, cast("float", first["y"]) - 210
            ),
            math.hypot(
                cast("float", first["x"]) - 400, cast("float", first["y"]) - 240
            ),
        )

    async def test_a_tap_lets_its_aim_finish_before_it_presses(self) -> None:
        handoff = Handoff()
        await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))
        await handoff.forward_input(TAB, PointerAim(DriverPoint(40, 30)))

        await handoff.forward_input(TAB, PointerTap(DriverPoint(40, 30)))

        self.assertNotIn("input_stop", handoff.methods())
        aim, tap = handoff.runs()[1:]
        self.assertIn("stop", aim)
        self.assertNotIn("stop", tap)
        self.assertEqual(
            ["down", "up"], self.kinds(cast("list[dict[str, object]]", tap["steps"]))
        )
        self.assertEqual(Point(140.0, 70.0), handoff._input.pointers[TAB])

    async def test_an_aim_stopped_before_it_moved_keeps_the_pointer(self) -> None:
        handoff = Handoff()
        handoff.aim_stops_at = Point(400.0, 240.0)
        await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))
        await handoff.forward_input(TAB, PointerAim(DriverPoint(40, 30)))
        await handoff.aim_sent.wait()

        await handoff.forward_input(
            TAB, PanGesture(DriverPoint(40, 30), PanPhase.BEGIN, DriverPoint(0, 0))
        )

        self.assertEqual(
            [[300.0, 200.0]], [params["pointer"] for params in self.asked(handoff)]
        )

    async def test_an_aim_still_waiting_for_input_when_a_pan_begins_never_runs(
        self,
    ) -> None:
        handoff = Handoff()
        handoff.alike = True
        await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))
        async with handoff._exclusive():
            await handoff.forward_input(TAB, PointerAim(DriverPoint(40, 30)))
            begin = asyncio.create_task(
                handoff.forward_input(
                    TAB,
                    PanGesture(DriverPoint(40, 30), PanPhase.BEGIN, DriverPoint(0, 0)),
                )
            )
            await handoff.stop_asked.wait()

        await begin

        self.assertEqual([], [run for run in handoff.runs() if "stop" in run])
        self.assertEqual(
            ("pan", 400.0, 240.0),
            tuple(handoff.steps()[-1][k] for k in ("kind", "x", "y")),
        )

    async def test_a_key_stroke_presses_and_releases_its_key_count_times(
        self,
    ) -> None:
        handoff = Handoff()

        await handoff.forward_input(TAB, KeyStroke("Backspace", 3))

        self.assertEqual(
            [("keydown", "Backspace"), ("keyup", "Backspace")] * 3,
            [
                (step["kind"], step["key"])
                for step in handoff.steps()
                if step["kind"] in {"keydown", "keyup"}
            ],
        )

    async def test_a_press_away_from_the_pointer_glides_there_first(self) -> None:
        handoff = Handoff()
        await handoff.forward_input(TAB, PointerMove(DriverPoint(300, 200)))

        await handoff.forward_input(
            TAB, PointerPress(DriverPoint(40, 30), PointerButton.LEFT, pressed=True)
        )

        steps = cast("list[dict[str, object]]", handoff.runs()[1]["steps"])
        self.assertGreater(self.kinds(steps).count("move"), 1)
        self.assertEqual("down", steps[-1]["kind"])
        self.assertGreaterEqual(
            cast("float", steps[-1]["at"]) - cast("float", steps[-2]["at"]),
            SETTLE_DELAY_SECONDS[0] * 1000,
        )

    async def test_the_focused_fields_login_role_is_read_from_the_tab(self) -> None:
        handoff = Handoff()
        handoff.field = {
            "password": True,
            "rect": [1, 2, 3, 4],
            "caret": None,
            "login": "current-password",
            "paired": True,
        }

        self.assertEqual(
            FocusedField(
                True,
                True,
                DriverBox(1, 2, 3, 4),
                None,
                LoginRole.CURRENT_PASSWORD,
                paired=True,
            ),
            await handoff.focused_field(TAB),
        )

    async def test_the_focused_field_is_read_from_the_tab(self) -> None:
        handoff = Handoff()
        handoff.field = {"password": False, "rect": [1, 2, 3, 4], "caret": None}

        self.assertEqual(
            FocusedField(True, False, DriverBox(1, 2, 3, 4), None),
            await handoff.focused_field(TAB),
        )
        self.assertIn(("field_focused", {"tab": HANDLE}), handoff.calls)
        handoff.field = None
        self.assertEqual(NO_FOCUSED_FIELD, await handoff.focused_field(TAB))
