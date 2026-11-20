from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import functools
import itertools
import time
from collections.abc import (
    AsyncIterator,
    Callable,
    Iterable,
    Iterator,
    Mapping,
    Sequence,
)
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Final, cast

from .challenge_input import PRESS_DELAY_SECONDS, SETTLE_DELAY_SECONDS, Point
from .deadlines import DeadlineExpired, engine_timeout_ms
from .device_identity import SCREEN_HEIGHT, SCREEN_WIDTH
from .driver import (
    BITRATE_FLOOR_DETAIL,
    MIN_ENCODED_BITRATE,
    STREAM_FRAME_QUALITY,
    UNSET,
    Crop,
    DriverFrame,
    DriverPoint,
    EncodedCodec,
    EncodedHandler,
    EncodedProfile,
    FilledLogin,
    FocusedField,
    ForwardedInput,
    FrameHandler,
    KeyPress,
    KeyStroke,
    PanGesture,
    PanPhase,
    PastedText,
    PointerAim,
    PointerButton,
    PointerMove,
    PointerPath,
    PointerPress,
    PointerTap,
    TextEntry,
    Unset,
    UnsupportedCodecError,
    WheelTurn,
    WindowRoom,
    WindowSize,
    focused_field_of,
)
from .encoded_stream import encoded_message, is_jpeg_frame
from .firefox_channel import BinaryFrame
from .firefox_input import (
    EDITING,
    MODIFIER_KEYS,
    FirefoxInputOperations,
    Key,
    Plan,
    View,
    admitted_ms,
    key_named,
    page_safe,
    same_point,
)
from .input_pace import KEY_GAP
from .protocol.errors import INVALID_TARGET, UNSUPPORTED_OPERATION, ProtocolError

STREAM_EXPERIMENT_FILES: Final = ("stream_schema.json", "stream_parent.js")
FIELD_EXPERIMENT_FILES: Final = (
    "field_schema.json",
    "field_parent.js",
    "field_actor.sys.mjs",
)
STREAM_FRAMES_PER_SECOND: Final = 30
STREAM_SNAPSHOT_SPACING: Final = 10
FRAME_CAPTURE_GATE: Final = "MOZ_HEADLESS_FRAME_CAPTURE"
COMPOSITOR_SOURCE: Final = "compositor"
SNAPSHOT_SOURCE: Final = "snapshot"
TYPED_BUDGET_SHARE: Final = 0.5
WINDOW_SETTLE_SECONDS: Final = 2.0
WINDOW_POLL_SECONDS: Final = 0.02
VIEWER_SETTLE_SECONDS: Final = (0.02, 0.06)
NO_ENCODED_STREAM_DETAIL: Final = "no encoded stream runs on this tab"
ENCODED_STREAM_RUNNING_DETAIL: Final = "an encoded stream already runs on this tab"
NOT_PASTED_DETAIL: Final = "nothing in the tab took the paste"


def _refuse_below_floor(bitrate: int | None) -> None:
    if bitrate is not None and bitrate < MIN_ENCODED_BITRATE:
        raise ProtocolError(UNSUPPORTED_OPERATION, BITRATE_FLOOR_DETAIL)


NATIVE_BUTTONS: Final[Mapping[PointerButton, int]] = {
    PointerButton.LEFT: 0,
    PointerButton.MIDDLE: 1,
    PointerButton.RIGHT: 2,
}
HANDOFF_KEYS: Final[Mapping[str, Key]] = {
    "CapsLock": Key("CapsLock", "CapsLock", 20),
}
SHORTCUT_MODIFIERS: Final = frozenset({"Meta", "Control"})
VIEWER_COMMAND_KEY: Final = "Meta"
ALT_GRAPH: Final = frozenset({"Control", "Alt"})


def frame_of(frame: BinaryFrame) -> tuple[int, DriverFrame] | None:
    header = frame.header
    stream, width, height = (header.get(name) for name in ("stream", "width", "height"))
    if (
        not is_jpeg_frame(header)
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


def _whole(value: object) -> int | None:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        return None
    return value


def _window_size_of(value: object) -> WindowSize | None:
    if not isinstance(value, Mapping):
        return None
    width, height = _whole(value.get("width")), _whole(value.get("height"))
    if width is None or height is None:
        return None
    return WindowSize(width, height)


def window_room_of(value: object) -> WindowRoom | None:
    if not isinstance(value, Mapping):
        return None
    normal = _window_size_of(value.get("normal"))
    chrome = _window_size_of(value.get("chrome"))
    available = _whole(value.get("available_height"))
    if normal is None or chrome is None or available is None:
        return None
    return WindowRoom(normal, chrome, available)


def shows(view: object, box: WindowSize) -> bool:
    return (
        isinstance(view, Mapping)
        and view.get("width") == box.width
        and view.get("height") == box.height
    )


def handoff_key(name: str) -> Key:
    if name == VIEWER_COMMAND_KEY:
        return key_named(EDITING.command)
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


PlanStep = Callable[[Plan], None]


def paced_plans(
    steps: Iterable[PlanStep], plan: Plan, budget_ms: float
) -> Iterator[Plan]:
    for step in steps:
        if plan.steps:
            plan.wait(KEY_GAP.sample(plan.rng))
        step(plan)
        if admitted_ms(plan) >= budget_ms:
            yield plan
            plan = Plan(plan.rng)
    if plan.steps:
        yield plan


def typed_steps(text: str) -> list[PlanStep]:
    return [functools.partial(Plan.character, character=each) for each in text]


def stroke_steps(key: Key, count: int) -> list[PlanStep]:
    return [functools.partial(Plan.chord, keys=(key,))] * count


def typed_plans(text: str, plan: Plan, budget_ms: float) -> Iterator[Plan]:
    return paced_plans(typed_steps(text), plan, budget_ms)


def clamped(view: View, point: DriverPoint) -> Point:
    return view.on_screen(
        DriverPoint(
            min(max(point.x, 0.0), max(view.width - 1, 0.0)),
            min(max(point.y, 0.0), max(view.height - 1, 0.0)),
        )
    )


@dataclass(frozen=True)
class Stop:
    token: str
    asked: asyncio.Event = field(default_factory=asyncio.Event)


@dataclass(frozen=True)
class Aim:
    stop: Stop
    run: asyncio.Task[object]


def stopped_at(reply: object, planned: Point | None) -> Point | None:
    if not isinstance(reply, Mapping) or reply.get("stopped") is not True:
        return planned
    pointer = reply.get("pointer")
    if (
        not isinstance(pointer, list)
        or len(pointer) != 2
        or not all(
            isinstance(value, (int, float)) and not isinstance(value, bool)
            for value in pointer
        )
    ):
        return None
    return Point(float(pointer[0]), float(pointer[1]))


def begins_pan(event: ForwardedInput) -> bool:
    return isinstance(event, PanGesture) and event.phase is PanPhase.BEGIN


@dataclass
class StreamState:
    numbers: Iterator[int] = field(default_factory=lambda: itertools.count(1))
    aim_numbers: Iterator[int] = field(default_factory=lambda: itertools.count(1))
    handlers: dict[int, FrameHandler] = field(default_factory=dict)
    encoded_handlers: dict[int, EncodedHandler] = field(default_factory=dict)
    encoded: dict[str, int] = field(default_factory=dict)
    views: dict[str, View] = field(default_factory=dict)
    sources: dict[str, str] = field(default_factory=dict)
    keys: dict[str, dict[str, Key]] = field(default_factory=dict)
    pans: dict[str, Point] = field(default_factory=dict)
    aims: dict[str, Aim] = field(default_factory=dict)

    def reset(self) -> None:
        self.handlers.clear()
        self.encoded_handlers.clear()
        self.encoded.clear()
        self.views.clear()
        self.sources.clear()
        self.keys.clear()
        self.pans.clear()
        self.aims.clear()


class FirefoxHandoffOperations(FirefoxInputOperations):
    if TYPE_CHECKING:
        _streams: StreamState

        def _stream_source(self) -> str: ...

    def _on_binary(self, frame: BinaryFrame) -> None:
        parsed = frame_of(frame)
        if parsed is not None:
            stream, driver_frame = parsed
            handler = self._streams.handlers.get(stream)
            if handler is not None:
                handler(driver_frame)
            return
        encoded = encoded_message(frame)
        if encoded is not None:
            stream, message = encoded
            on_message = self._streams.encoded_handlers.get(stream)
            if on_message is not None:
                on_message(message)

    @contextlib.asynccontextmanager
    async def stream_encoded(
        self,
        tab_id: str,
        on_message: EncodedHandler,
        *,
        codec: EncodedCodec,
        stills: bool = True,
        profile: EncodedProfile = EncodedProfile.CONSTRAINED_BASELINE,
        bitrate: int | None = None,
        max_fps: int | None = None,
        width: int | None = None,
        height: int | None = None,
    ) -> AsyncIterator[None]:
        handle = self._handle(tab_id)
        if self._stream_source() != COMPOSITOR_SOURCE:
            raise UnsupportedCodecError
        _refuse_below_floor(bitrate)
        if tab_id in self._streams.encoded:
            raise ProtocolError(INVALID_TARGET, ENCODED_STREAM_RUNNING_DETAIL)
        stream = next(self._streams.numbers)
        self._streams.encoded_handlers[stream] = on_message
        self._streams.encoded[tab_id] = stream
        try:
            encoded = {
                name: value
                for name, value in (
                    ("codec", EncodedCodec(codec).value),
                    ("stills", stills),
                    ("profile", EncodedProfile(profile).value),
                    ("bitrate", bitrate),
                    ("max_fps", max_fps),
                    ("width", width),
                    ("height", height),
                )
                if value is not None
            }
            await self._call(
                "stream_start",
                {
                    "stream": stream,
                    "tab": handle,
                    "source": COMPOSITOR_SOURCE,
                    "encoded": encoded,
                },
            )
            self._streams.sources[tab_id] = COMPOSITOR_SOURCE
            yield
        finally:
            await self._finish_aim(tab_id, stop=True)
            self._streams.encoded_handlers.pop(stream, None)
            self._streams.encoded.pop(tab_id, None)
            self._streams.views.pop(tab_id, None)
            self._streams.sources.pop(tab_id, None)
            self._streams.pans.pop(tab_id, None)
            with contextlib.suppress(Exception):
                await self._call("stream_stop", {"stream": stream})
            with contextlib.suppress(Exception):
                async with self._exclusive():
                    await self._call("input_release", {"tab": handle})

    async def stream_control(
        self,
        tab_id: str,
        *,
        bitrate: int | None = None,
        max_fps: int | None = None,
        width: int | None = None,
        height: int | None = None,
        crop: Crop | Unset | None = UNSET,
        keyframe: bool = False,
    ) -> Mapping[str, object]:
        stream = self._streams.encoded.get(tab_id)
        if stream is None:
            raise ProtocolError(INVALID_TARGET, NO_ENCODED_STREAM_DETAIL)
        _refuse_below_floor(bitrate)
        request: dict[str, object] = {
            name: value
            for name, value in (
                ("bitrate", bitrate),
                ("max_fps", max_fps),
                ("width", width),
                ("height", height),
            )
            if value is not None
        }
        if not isinstance(crop, Unset):
            request["crop"] = None if crop is None else dataclasses.asdict(crop)
        if keyframe:
            request["keyframe"] = True
        applied = await self._call("stream_control", {"stream": stream, **request})
        return applied if isinstance(applied, Mapping) else {}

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
            await self._finish_aim(tab_id, stop=True)
            self._streams.handlers.pop(stream, None)
            self._streams.views.pop(tab_id, None)
            self._streams.sources.pop(tab_id, None)
            self._streams.keys.pop(tab_id, None)
            self._streams.pans.pop(tab_id, None)
            with contextlib.suppress(Exception):
                await self._call("stream_stop", {"stream": stream})
            with contextlib.suppress(Exception):
                async with self._exclusive():
                    await self._call("input_release", {"tab": handle})

    async def window_room(self, tab_id: str) -> WindowRoom | None:
        return window_room_of(
            await self._call("window_room", {"tab": self._handle(tab_id)})
        )

    async def size_window(self, tab_id: str, size: WindowSize | None) -> None:
        request: dict[str, object] = {"tab": self._handle(tab_id)}
        if size is not None:
            request.update(width=size.width, height=size.height)
        async with self._exclusive():
            try:
                box = _window_size_of(await self._call("window_size", request))
                if box is not None:
                    await self._shown(tab_id, box)
            finally:
                self._streams.views.pop(tab_id, None)
            await self._keep_pointer_inside(tab_id)

    async def _shown(self, tab_id: str, box: WindowSize) -> None:
        deadline = asyncio.get_running_loop().time() + WINDOW_SETTLE_SECONDS
        while not shows(await self._read(tab_id, 0, "viewport"), box):
            if asyncio.get_running_loop().time() >= deadline:
                return
            await asyncio.sleep(WINDOW_POLL_SECONDS)

    async def _keep_pointer_inside(self, tab_id: str) -> None:
        pointer = self._input.pointers.get(tab_id)
        if pointer is None:
            return
        view = await self._view(tab_id)
        inside = clamped(
            view, DriverPoint(pointer.x - view.screen.x, pointer.y - view.screen.y)
        )
        self._input.pointers[tab_id] = inside

    async def _stream_view(self, tab_id: str) -> View:
        view = self._streams.views.get(tab_id)
        if view is None:
            view = await self._view(tab_id)
            self._streams.views[tab_id] = view
        return view

    async def forward_input(self, tab_id: str, event: ForwardedInput) -> None:
        await self._finish_aim(tab_id, stop=begins_pan(event))
        plan = Plan(self._input.rng)
        held = self._streams.keys.setdefault(tab_id, {})
        if isinstance(event, TextEntry):
            await self._type(tab_id, typed_steps(event.text), plan, held)
            return
        if isinstance(event, PastedText):
            paste = self._paste_chord if event.chord else self._paste
            await paste(tab_id, event.text, plan, held)
            return
        if isinstance(event, FilledLogin):
            await self._fill(tab_id, event)
            return
        if isinstance(event, KeyStroke):
            steps = stroke_steps(handoff_key(event.key), event.count)
            await self._type(tab_id, steps, plan, held)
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
            if event.pressed:
                self._plan_reach(tab_id, plan, point)
            plan.add(
                "down" if event.pressed else "up",
                x=point.x,
                y=point.y,
                button=NATIVE_BUTTONS[event.button],
            )
        elif isinstance(event, PointerAim):
            view = await self._stream_view(tab_id)
            self._plan_glide(tab_id, plan, clamped(view, event.point), view)
            if plan.steps:
                stop = Stop(f"aim-{next(self._streams.aim_numbers)}")
                run = asyncio.create_task(self._forward(tab_id, plan, stop))
                self._streams.aims[tab_id] = Aim(stop, run)
            return
        elif isinstance(event, PointerTap):
            view = await self._stream_view(tab_id)
            point = clamped(view, event.point)
            if event.clicks == 1:
                self._plan_glide(tab_id, plan, point, view)
                plan.wait(plan.rng.uniform(*VIEWER_SETTLE_SECONDS))
            else:
                self._plan_reach(tab_id, plan, point, VIEWER_SETTLE_SECONDS)
            button = NATIVE_BUTTONS[event.button]
            plan.add("down", x=point.x, y=point.y, button=button)
            plan.wait(plan.rng.uniform(*PRESS_DELAY_SECONDS))
            plan.add("up", x=point.x, y=point.y, button=button)
        elif isinstance(event, PanGesture):
            view = await self._stream_view(tab_id)
            point = clamped(view, event.point)
            if event.phase is PanPhase.BEGIN:
                await self._plan_pan_start(tab_id, plan, point, view)
            point = self._streams.pans.get(tab_id, point)
            if event.phase is PanPhase.END:
                self._streams.pans.pop(tab_id, None)
            plan.add(
                "pan",
                phase=event.phase.value,
                x=point.x,
                y=point.y,
                dx=event.delta.x,
                dy=event.delta.y,
            )
        elif isinstance(event, WheelTurn):
            point = clamped(await self._stream_view(tab_id), event.point)
            plan.add("wheel", x=point.x, y=point.y, dx=event.delta.x, dy=event.delta.y)
        await self._forward(tab_id, plan)

    async def _finish_aim(self, tab_id: str, *, stop: bool) -> None:
        aim = self._streams.aims.pop(tab_id, None)
        if aim is None:
            return
        if stop:
            aim.stop.asked.set()
            with contextlib.suppress(Exception):
                await self._call("input_stop", {"token": aim.stop.token})
        with contextlib.suppress(Exception):
            await aim.run

    async def _plan_pan_start(
        self, tab_id: str, plan: Plan, finger: Point, view: View
    ) -> None:
        self._streams.pans.pop(tab_id, None)
        pointer = self._input.pointers.get(tab_id)
        if pointer is not None and not same_point(pointer, finger):
            with contextlib.suppress(Exception):
                alike = await self._call(
                    "pan_alike",
                    {
                        "tab": self._handle(tab_id),
                        "pointer": [
                            pointer.x - view.screen.x,
                            pointer.y - view.screen.y,
                        ],
                        "finger": [finger.x - view.screen.x, finger.y - view.screen.y],
                    },
                )
                if alike is True:
                    self._streams.pans[tab_id] = pointer
                    return
        self._plan_reach(tab_id, plan, finger, VIEWER_SETTLE_SECONDS)

    def _plan_reach(
        self,
        tab_id: str,
        plan: Plan,
        point: Point,
        settle: tuple[float, float] = SETTLE_DELAY_SECONDS,
    ) -> None:
        start = self._input.pointers.get(tab_id)
        if start is not None and not same_point(start, point):
            plan.glide(start, point)
            plan.wait(plan.rng.uniform(*settle))

    async def focused_field(self, tab_id: str) -> FocusedField:
        return focused_field_of(
            await self._call("field_focused", {"tab": self._handle(tab_id)})
        )

    async def _type(
        self,
        tab_id: str,
        steps: Sequence[PlanStep],
        plan: Plan,
        held: Mapping[str, Key],
    ) -> None:
        modifiers = held_modifiers(held)
        for modifier in reversed(modifiers):
            plan.key("keyup", modifier)
        budget_ms = engine_timeout_ms() * TYPED_BUDGET_SHARE
        for typed in paced_plans(steps, plan, budget_ms):
            await self._forward(tab_id, typed)
        await self._restore(tab_id, modifiers)

    async def _restore(self, tab_id: str, modifiers: Sequence[Key]) -> None:
        if modifiers:
            restored = Plan(self._input.rng)
            restored.wait(KEY_GAP.sample(restored.rng))
            for modifier in modifiers:
                restored.key("keydown", modifier)
            await self._forward(tab_id, restored)

    async def _paste(
        self, tab_id: str, text: str, plan: Plan, held: Mapping[str, Key]
    ) -> None:
        modifiers = held_modifiers(held)
        for modifier in reversed(modifiers):
            plan.key("keyup", modifier)
        if modifiers:
            plan.wait(KEY_GAP.sample(plan.rng))
        async with self._exclusive():
            await self._forward(tab_id, plan)
            pasted = await self._call(
                "field_paste", {"tab": self._handle(tab_id), "text": text}
            )
        await self._restore(tab_id, modifiers)
        if pasted is not True:
            raise ProtocolError(INVALID_TARGET, NOT_PASTED_DETAIL)

    async def _paste_chord(
        self, tab_id: str, text: str, plan: Plan, held: Mapping[str, Key]
    ) -> None:
        modifiers = held_modifiers(held)
        released = [
            modifier for modifier in modifiers if modifier.key != EDITING.command
        ]
        for modifier in reversed(released):
            plan.key("keyup", modifier)
        if released:
            plan.wait(KEY_GAP.sample(plan.rng))
        command_held = len(released) < len(modifiers)
        plan.copy(text, None)
        plan.paste(None, EDITING.paste[1:] if command_held else EDITING.paste)
        ran = await self._forward(tab_id, plan)
        await self._restore(tab_id, released)
        if not isinstance(ran, Mapping) or ran.get("pasted") is not True:
            raise ProtocolError(INVALID_TARGET, NOT_PASTED_DETAIL)

    async def _fill(self, tab_id: str, login: FilledLogin) -> None:
        values = {
            slot: value
            for slot, value in (
                ("username", login.username),
                ("password", login.password),
                ("code", login.code),
            )
            if value is not None
        }
        async with self._exclusive():
            await self._call("field_fill", {"tab": self._handle(tab_id), **values})

    async def _forward(
        self, tab_id: str, plan: Plan, stop: Stop | None = None
    ) -> object:
        budget_ms = engine_timeout_ms()
        if admitted_ms(plan) >= budget_ms:
            raise DeadlineExpired
        stoppable = {} if stop is None else {"stop": stop.token}
        async with self._exclusive():
            if stop is not None and stop.asked.is_set():
                return None
            try:
                ran = await self._call(
                    "input_run",
                    {
                        "tab": self._handle(tab_id),
                        "frames": [],
                        "steps": plan.steps,
                        "deadline": time.time() * 1000 + budget_ms,
                        "check": None,
                        "hold": True,
                        "queue": True,
                        **stoppable,
                    },
                )
            except Exception:
                await self._recover_pointer(tab_id)
                raise
            pointer = plan.pointer if stop is None else stopped_at(ran, plan.pointer)
            if pointer is not None:
                self._input.pointers[tab_id] = pointer
            return ran
