from __future__ import annotations

import contextlib
import itertools
import time
from collections.abc import AsyncIterator, Iterator, Mapping
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Final, cast

from .camoufox_driver import STREAM_FRAME_QUALITY
from .challenge_input import Point
from .deadlines import DeadlineExpired, engine_timeout_ms
from .device_identity import SCREEN_HEIGHT, SCREEN_WIDTH
from .driver import (
    DriverFrame,
    DriverPoint,
    ForwardedInput,
    FrameHandler,
    KeyPress,
    PointerButton,
    PointerMove,
    PointerPath,
    PointerPress,
    TextEntry,
    WheelTurn,
)
from .firefox_channel import BinaryFrame
from .firefox_input import (
    KEY_GAP,
    MODIFIER_KEYS,
    FirefoxInputOperations,
    Key,
    Plan,
    View,
    admitted_ms,
    key_named,
    page_safe,
)

STREAM_EXPERIMENT_FILES: Final = ("stream_schema.json", "stream_parent.js")
STREAM_FRAME_TYPE: Final = "frame"
STREAM_FRAMES_PER_SECOND: Final = 30
STREAM_SNAPSHOT_SPACING: Final = 10
FRAME_CAPTURE_GATE: Final = "MOZ_HEADLESS_FRAME_CAPTURE"
COMPOSITOR_SOURCE: Final = "compositor"
SNAPSHOT_SOURCE: Final = "snapshot"
TYPED_BUDGET_SHARE: Final = 0.5
NATIVE_BUTTONS: Final[Mapping[PointerButton, int]] = {
    PointerButton.LEFT: 0,
    PointerButton.MIDDLE: 1,
    PointerButton.RIGHT: 2,
}
HANDOFF_KEYS: Final[Mapping[str, Key]] = {
    "CapsLock": Key("CapsLock", "CapsLock", 20),
}
SHORTCUT_MODIFIERS: Final = frozenset({"Meta", "Control"})
ALT_GRAPH: Final = frozenset({"Control", "Alt"})


def frame_of(frame: BinaryFrame) -> tuple[int, DriverFrame] | None:
    header = frame.header
    stream, width, height = (header.get(name) for name in ("stream", "width", "height"))
    if (
        header.get("type") != STREAM_FRAME_TYPE
        or not all(
            isinstance(value, int) and not isinstance(value, bool) and value > 0
            for value in (stream, width, height)
        )
        or not frame.payload
    ):
        return None
    return cast("int", stream), DriverFrame(
        frame.payload, cast("int", width), cast("int", height)
    )


def carries_gate(patches: Mapping[str, object] | None, gate: str) -> bool:
    listed = patches.get("patches") if patches is not None else None
    return isinstance(listed, list) and any(
        isinstance(patch, Mapping)
        and isinstance(patch.get("gates"), list)
        and gate in patch["gates"]
        for patch in listed
    )


def stream_source(
    patches: Mapping[str, object] | None, gates: Mapping[str, str]
) -> str:
    if (
        carries_gate(patches, FRAME_CAPTURE_GATE)
        and gates.get(FRAME_CAPTURE_GATE) == "1"
    ):
        return COMPOSITOR_SOURCE
    return SNAPSHOT_SOURCE


def handoff_key(name: str) -> Key:
    return HANDOFF_KEYS.get(name) or key_named(name)


def held_modifiers(held: Mapping[str, Key]) -> list[Key]:
    return [key for key in held.values() if key.key in MODIFIER_KEYS]


def browser_shortcut(held: Mapping[str, Key], key: Key) -> bool:
    modifiers = held_modifiers(held)
    names = frozenset(modifier.key for modifier in modifiers)
    if key.key in MODIFIER_KEYS or not names & SHORTCUT_MODIFIERS:
        return False
    if names & SHORTCUT_MODIFIERS == {"Control"} and ALT_GRAPH <= names:
        return False
    return not page_safe((*modifiers, key))


def typed_plans(text: str, plan: Plan, budget_ms: float) -> Iterator[Plan]:
    for character in text:
        if plan.steps:
            plan.wait(KEY_GAP.sample(plan.rng))
        plan.character(character)
        if admitted_ms(plan) >= budget_ms:
            yield plan
            plan = Plan(plan.rng)
    if plan.steps:
        yield plan


def clamped(view: View, point: DriverPoint) -> Point:
    return view.on_screen(
        DriverPoint(
            min(max(point.x, 0.0), max(view.width - 1, 0.0)),
            min(max(point.y, 0.0), max(view.height - 1, 0.0)),
        )
    )


@dataclass
class StreamState:
    numbers: Iterator[int] = field(default_factory=lambda: itertools.count(1))
    handlers: dict[int, FrameHandler] = field(default_factory=dict)
    views: dict[str, View] = field(default_factory=dict)
    sources: dict[str, str] = field(default_factory=dict)
    keys: dict[str, dict[str, Key]] = field(default_factory=dict)

    def reset(self) -> None:
        self.handlers.clear()
        self.views.clear()
        self.sources.clear()
        self.keys.clear()


class FirefoxHandoffOperations(FirefoxInputOperations):
    if TYPE_CHECKING:
        _streams: StreamState

        def _stream_source(self) -> str: ...

    def _on_binary(self, frame: BinaryFrame) -> None:
        parsed = frame_of(frame)
        if parsed is None:
            return
        stream, driver_frame = parsed
        handler = self._streams.handlers.get(stream)
        if handler is not None:
            handler(driver_frame)

    @contextlib.asynccontextmanager
    async def stream_tab(
        self, tab_id: str, on_frame: FrameHandler
    ) -> AsyncIterator[None]:
        handle = self._handle(tab_id)
        stream = next(self._streams.numbers)
        self._streams.handlers[stream] = on_frame
        try:
            started = await self._call(
                "stream_start",
                {
                    "stream": stream,
                    "tab": handle,
                    "width": SCREEN_WIDTH,
                    "height": SCREEN_HEIGHT,
                    "quality": STREAM_FRAME_QUALITY / 100,
                    "intervalMs": 1000 / STREAM_FRAMES_PER_SECOND,
                    "snapshotSpacing": STREAM_SNAPSHOT_SPACING,
                    "source": self._stream_source(),
                },
            )
            source = started.get("source") if isinstance(started, Mapping) else None
            self._streams.sources[tab_id] = (
                source if isinstance(source, str) else SNAPSHOT_SOURCE
            )
            yield
        finally:
            self._streams.handlers.pop(stream, None)
            self._streams.views.pop(tab_id, None)
            self._streams.sources.pop(tab_id, None)
            self._streams.keys.pop(tab_id, None)
            with contextlib.suppress(Exception):
                await self._call("stream_stop", {"stream": stream})
            with contextlib.suppress(Exception):
                async with self._exclusive():
                    await self._call("input_release", {"tab": handle})

    async def _stream_view(self, tab_id: str) -> View:
        view = self._streams.views.get(tab_id)
        if view is None:
            view = await self._view(tab_id)
            self._streams.views[tab_id] = view
        return view

    async def forward_input(self, tab_id: str, event: ForwardedInput) -> None:
        plan = Plan(self._input.rng)
        held = self._streams.keys.setdefault(tab_id, {})
        if isinstance(event, TextEntry):
            await self._type(tab_id, event.text, plan, held)
            return
        if isinstance(event, KeyPress):
            key = handoff_key(event.key)
            if event.pressed and browser_shortcut(held, key):
                return
            if not event.pressed and held.pop(key.code, None) is None:
                return
            plan.key("keydown" if event.pressed else "keyup", key)
            if event.pressed:
                held[key.code] = key
        elif isinstance(event, PointerMove):
            point = clamped(await self._stream_view(tab_id), event.point)
            plan.add("move", x=point.x, y=point.y)
        elif isinstance(event, PointerPath):
            view = await self._stream_view(tab_id)
            started_ms = event.points[0].at_ms
            for sample in event.points:
                offset_ms = sample.at_ms - started_ms
                plan.wait(max(0.0, offset_ms - plan.elapsed_ms) / 1000)
                point = clamped(view, sample.point)
                plan.add("move", x=point.x, y=point.y)
        elif isinstance(event, PointerPress):
            point = clamped(await self._stream_view(tab_id), event.point)
            plan.add(
                "down" if event.pressed else "up",
                x=point.x,
                y=point.y,
                button=NATIVE_BUTTONS[event.button],
            )
        elif isinstance(event, WheelTurn):
            point = clamped(await self._stream_view(tab_id), event.point)
            plan.add("wheel", x=point.x, y=point.y, dx=event.delta.x, dy=event.delta.y)
        await self._forward(tab_id, plan)

    async def _type(
        self, tab_id: str, text: str, plan: Plan, held: Mapping[str, Key]
    ) -> None:
        modifiers = held_modifiers(held)
        for modifier in reversed(modifiers):
            plan.key("keyup", modifier)
        budget_ms = engine_timeout_ms() * TYPED_BUDGET_SHARE
        for typed in typed_plans(text, plan, budget_ms):
            await self._forward(tab_id, typed)
        if modifiers:
            restored = Plan(self._input.rng)
            restored.wait(KEY_GAP.sample(restored.rng))
            for modifier in modifiers:
                restored.key("keydown", modifier)
            await self._forward(tab_id, restored)

    async def _forward(self, tab_id: str, plan: Plan) -> None:
        budget_ms = engine_timeout_ms()
        if admitted_ms(plan) >= budget_ms:
            raise DeadlineExpired
        async with self._exclusive():
            try:
                await self._call(
                    "input_run",
                    {
                        "tab": self._handle(tab_id),
                        "frames": [],
                        "steps": plan.steps,
                        "deadline": time.time() * 1000 + budget_ms,
                        "check": None,
                        "hold": True,
                        "queue": True,
                    },
                )
            except Exception:
                await self._recover_pointer(tab_id)
                raise
            if plan.pointer is not None:
                self._input.pointers[tab_id] = plan.pointer
