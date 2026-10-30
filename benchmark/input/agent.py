from __future__ import annotations

import asyncio
import json
import math
import random
import tempfile
import time
from collections.abc import Awaitable, Callable, Sequence
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any, Final
from urllib.parse import urlencode

from benchmark.input.motor import (
    MJ_FAST,
    MJ_FLOOR,
    MJ_HUMAN,
    MJ_ULTRA,
    Box,
    FittsSession,
    HumanFit,
    KeyEvent,
    MotorSpeed,
    PointerPlan,
    Sample,
    fitted_key_plan,
    fitted_pointer_plan,
    human_fit,
    key_plan,
    new_persona,
    new_session,
    pointer_plan,
    sweep_speed,
    with_clock,
)
from benchmark.input.server import CaptureServer

THINK_SECONDS: Final = (0.15, 0.35)
SECTION_TIMEOUT_SECONDS: Final = 120.0
RESULT_TIMEOUT_SECONDS: Final = 60.0
FRAME_CLOCK_MS: Final = 1000 / 60
HUMAN_FIT_SCALES: Final = (1.0, 0.8, 0.65, 0.5, 0.35)


@dataclass(frozen=True, slots=True)
class Arm:
    name: str
    pointer: str
    keys: str
    speed: MotorSpeed = MJ_FAST
    key_speed: MotorSpeed | None = None
    humanize: bool = False
    fit: HumanFit | None = None

    @property
    def typing_speed(self) -> MotorSpeed:
        return self.speed if self.key_speed is None else self.key_speed


def default_arms() -> tuple[Arm, ...]:
    arms = [
        Arm("today-click-type", "element.click", "element.type"),
        Arm("today-click-fill", "element.click", "element.fill"),
        Arm("glide", "glide", "mj", key_speed=MJ_HUMAN),
        Arm("cursory", "cursory", "mj", key_speed=MJ_FAST, humanize=True),
    ]
    arms += [
        Arm(speed.name, "mj", "mj", speed)
        for speed in (MJ_HUMAN, MJ_FAST, MJ_FLOOR, MJ_ULTRA)
    ]
    arms += [
        Arm(speed.name, "mj", "mj", speed)
        for speed in (sweep_speed(f) for f in (0.15, 0.3, 0.45, 0.6, 0.8))
    ]
    arms += [
        Arm(s.name, "mj", "mj", s)
        for s in (
            with_clock(MJ_FAST, FRAME_CLOCK_MS),
            with_clock(MJ_FLOOR, FRAME_CLOCK_MS),
        )
    ]
    arms += [
        Arm(fit.name, "hf", "hf", fit=fit)
        for fit in (human_fit(scale) for scale in HUMAN_FIT_SCALES)
    ]
    return tuple(arms)


@dataclass(slots=True)
class Pacing:
    planned_ms: list[float] = field(default_factory=list)
    late_ms: list[float] = field(default_factory=list)


async def _at(origin: float, at_ms: float, pacing: Pacing) -> None:
    loop = asyncio.get_running_loop()
    delay = origin + at_ms / 1000 - loop.time()
    if delay > 0:
        await asyncio.sleep(delay)
    pacing.late_ms.append(max(0.0, (loop.time() - origin) * 1000 - at_ms))


async def play_samples(mouse: Any, samples: Sequence[Sample], pacing: Pacing) -> None:
    origin = asyncio.get_running_loop().time()
    for sample in samples:
        await _at(origin, sample.at_ms, pacing)
        await mouse.move(sample.x, sample.y)


async def play_keys(keyboard: Any, events: Sequence[KeyEvent], pacing: Pacing) -> None:
    origin = asyncio.get_running_loop().time()
    for event in events:
        await _at(origin, event.at_ms, pacing)
        if event.down:
            await keyboard.down(event.key)
        else:
            await keyboard.up(event.key)


def _box(raw: dict[str, float]) -> Box:
    return Box(raw["x"], raw["y"], raw["width"], raw["height"])


def _entry_point(
    viewport: tuple[float, float], rng: random.Random
) -> tuple[float, float]:
    width, height = viewport
    edge = rng.randrange(4)
    along = rng.random()
    return [
        (1.0, along * height),
        (width - 1, along * height),
        (along * width, 1.0),
        (along * width, height - 1),
    ][edge]


class Pointer:
    def __init__(self, page: Any, arm: Arm, rng: random.Random, pacing: Pacing) -> None:
        self.page = page
        self.arm = arm
        self.rng = rng
        self.pacing = pacing
        self.session: FittsSession = new_session(rng)
        self.persona = None if arm.fit is None else new_persona(arm.fit, rng)
        self.position: tuple[float, float] | None = None

    async def click(self, locator: Any) -> None:
        if self.arm.pointer == "element.click":
            await locator.click()
            return
        raw = await locator.bounding_box()
        box = _box(raw)
        if self.arm.pointer == "glide":
            await self._glide(box)
        elif self.arm.pointer == "cursory":
            await self._cursory(box)
        else:
            await self._minimum_jerk(box)

    async def move_to(self, box: Box) -> None:
        if self.arm.pointer in {"element.click", "glide", "cursory"}:
            x, y = box.centre
            await self.page.mouse.move(x, y)
            self.position = (x, y)
            return
        start = await self._start()
        plan = self._plan(start, box)
        await play_samples(self.page.mouse, plan.samples, self.pacing)
        self.position = (plan.samples[-1].x, plan.samples[-1].y)

    def _plan(self, start: tuple[float, float], box: Box) -> PointerPlan:
        if self.arm.fit is not None and self.persona is not None:
            return fitted_pointer_plan(start, box, self.arm.fit, self.persona, self.rng)
        return pointer_plan(start, box, self.arm.speed, self.session, self.rng)

    def keys(self, phrase: str) -> tuple[KeyEvent, ...]:
        if self.arm.fit is not None and self.persona is not None:
            return fitted_key_plan(phrase, self.arm.fit, self.persona, self.rng)
        return key_plan(phrase, self.arm.typing_speed, self.rng)

    async def _start(self) -> tuple[float, float]:
        if self.position is None:
            size = self.page.viewport_size or {"width": 1440, "height": 815}
            self.position = _entry_point((size["width"], size["height"]), self.rng)
            await self.page.mouse.move(*self.position)
        return self.position

    async def _glide(self, box: Box) -> None:
        from live_web.challenge_input import (
            PRESS_DELAY_SECONDS,
            SETTLE_DELAY_SECONDS,
            Point,
            aim_inside,
            approach_start,
            glide,
        )

        end = aim_inside(
            {"x": box.x, "y": box.y, "width": box.width, "height": box.height}, self.rng
        )
        if self.position is None:
            start = approach_start(end, self.rng)
            await self.page.mouse.move(start.x, start.y)
        else:
            start = Point(*self.position)
        await glide(self.page.mouse, start, end, self.rng, asyncio.sleep)
        self.position = (end.x, end.y)
        await asyncio.sleep(self.rng.uniform(*SETTLE_DELAY_SECONDS))
        await self.page.mouse.down()
        await asyncio.sleep(self.rng.uniform(*PRESS_DELAY_SECONDS))
        await self.page.mouse.up()

    async def _cursory(self, box: Box) -> None:
        from live_web.challenge_input import (
            PRESS_DELAY_SECONDS,
            SETTLE_DELAY_SECONDS,
            aim_inside,
        )

        end = aim_inside(
            {"x": box.x, "y": box.y, "width": box.width, "height": box.height}, self.rng
        )
        await self.page.mouse.move(end.x, end.y)
        self.position = (end.x, end.y)
        await asyncio.sleep(self.rng.uniform(*SETTLE_DELAY_SECONDS))
        await self.page.mouse.down()
        await asyncio.sleep(self.rng.uniform(*PRESS_DELAY_SECONDS))
        await self.page.mouse.up()

    async def _minimum_jerk(self, box: Box) -> None:
        start = await self._start()
        plan = self._plan(start, box)
        await play_samples(self.page.mouse, plan.samples, self.pacing)
        self.position = (plan.samples[-1].x, plan.samples[-1].y)
        await asyncio.sleep(plan.settle_ms / 1000)
        await self.page.mouse.down()
        await asyncio.sleep(plan.hold_ms / 1000)
        await self.page.mouse.up()


async def _wait(
    predicate: Callable[[], Awaitable[bool]], timeout: float = SECTION_TIMEOUT_SECONDS
) -> None:
    deadline = time.monotonic() + timeout
    while not await predicate():
        if time.monotonic() > deadline:
            raise TimeoutError("the capture page did not advance")
        await asyncio.sleep(0.01)


async def _section(page: Any) -> str:
    return str(await page.locator("body").get_attribute("data-section"))


async def _scroll(page: Any, pointer: Pointer, rng: random.Random) -> None:
    from live_web.camoufox_driver import (
        _SCROLL_EVENT_GAP_SECONDS,
        _SCROLL_FLICK_EVENTS,
        _SCROLL_FLICK_PAUSE_SECONDS,
        _SCROLL_STEP_JITTER,
        _SCROLL_STEP_PX,
    )

    scroller = page.locator("#scroller")
    await pointer.move_to(_box(await scroller.bounding_box()))
    for sign in (1, -1):
        flick = rng.randint(*_SCROLL_FLICK_EVENTS)
        for _ in range(400):
            if await _section(page) != "scroll":
                return
            at_edge = await scroller.evaluate(
                "(node, sign) => sign > 0 ? node.scrollTop + node.clientHeight >= node.scrollHeight - 2 : node.scrollTop <= 1",
                sign,
            )
            if at_edge:
                break
            await page.mouse.wheel(
                0, sign * round(_SCROLL_STEP_PX * rng.uniform(*_SCROLL_STEP_JITTER))
            )
            flick -= 1
            if flick == 0:
                flick = rng.randint(*_SCROLL_FLICK_EVENTS)
                await asyncio.sleep(rng.uniform(*_SCROLL_FLICK_PAUSE_SECONDS))
            else:
                await asyncio.sleep(rng.uniform(*_SCROLL_EVENT_GAP_SECONDS))
    await _wait(lambda: _is_not(page, "scroll"), 10.0)


async def _is_not(page: Any, name: str) -> bool:
    return await _section(page) != name


async def _type(
    page: Any, arm: Arm, pointer: Pointer, rng: random.Random, pacing: Pacing
) -> None:
    field_locator = page.locator("#field")
    phrase_locator = page.locator("#phrase")
    seen: set[str] = set()
    while await _section(page) == "typing":
        phrase = await phrase_locator.text_content() or ""
        if phrase in seen:
            await asyncio.sleep(0.01)
            continue
        seen.add(phrase)
        await asyncio.sleep(rng.uniform(*THINK_SECONDS))
        if arm.keys == "element.fill":
            await field_locator.fill(phrase)
        elif arm.keys == "element.type":
            await field_locator.type(phrase)
        else:
            await pointer.click(field_locator)
            await play_keys(page.keyboard, pointer.keys(phrase), pacing)
        await _wait(lambda phrase=phrase: _phrase_changed(page, phrase), 15.0)


async def _phrase_changed(page: Any, phrase: str) -> bool:
    if await _section(page) != "typing":
        return True
    return (await page.locator("#phrase").text_content() or "") != phrase


async def drive_run(page: Any, arm: Arm, url: str, seed: int) -> Pacing:
    rng = random.Random(seed)
    pacing = Pacing()
    await page.goto(url)
    await _wait(lambda: _is_not(page, "loading"))
    await _wait(lambda: _is_not(page, "device"))
    pointer = Pointer(page, arm, rng, pacing)
    target = page.locator("#target")
    while await _section(page) == "targets":
        index = await target.get_attribute("data-index")
        await asyncio.sleep(rng.uniform(*THINK_SECONDS))
        await pointer.click(target)
        await _wait(lambda index=index: _target_moved(page, index))
    if await _section(page) == "scroll":
        await _scroll(page, pointer, rng)
    await _type(page, arm, pointer, rng, pacing)
    return pacing


async def _target_moved(page: Any, index: str | None) -> bool:
    if await _section(page) != "targets":
        return True
    return await page.locator("#target").get_attribute("data-index") != index


async def _launch(executable: Path, profile: Path, humanize: bool) -> tuple[Any, Any]:
    from live_web.camoufox_driver import AsyncCamoufoxTransport, CamoufoxLaunch
    from live_web.device_identity import new_identity

    transport = AsyncCamoufoxTransport()
    launch = CamoufoxLaunch(
        executable_path=str(executable),
        user_data_dir=profile,
        identity=new_identity(native_fonts=True),
        disable_addons=True,
    )
    extra: dict[str, object] = {"humanize": True} if humanize else {}
    options = await transport._options(launch, user_data_dir=str(profile), **extra)
    context = await transport._enter(options, persistent=True)
    return transport, context


@dataclass(frozen=True, slots=True)
class RunPlan:
    targets: int
    phrases: int
    runs: int
    distance_median: float
    distance_sigma: float
    double_agent: bool


def capture_url(origin: str, arm: Arm, plan: RunPlan, seed: int) -> str:
    query = {
        "mode": "agent",
        "label": arm.name,
        "seed": seed,
        "targets": plan.targets,
        "phrases": plan.phrases,
        "dmedian": f"{plan.distance_median:.1f}",
        "dsigma": f"{plan.distance_sigma:.3f}",
        "da": "1" if plan.double_agent else "0",
    }
    return f"{origin}/?{urlencode(query)}"


async def generate_arm(
    arm: Arm,
    plan: RunPlan,
    executable: Path,
    output_dir: Path,
    double_agent: Path | None,
    base_seed: int,
) -> list[Path]:
    saved: list[Path] = []
    with (
        tempfile.TemporaryDirectory(prefix="live-web-e2-") as scratch,
        CaptureServer(output_dir / arm.name, double_agent=double_agent) as server,
    ):
        transport, context = await _launch(
            executable, Path(scratch) / "profile", arm.humanize
        )
        try:
            page = context.pages[0] if context.pages else await context.new_page()
            for run in range(plan.runs):
                seed = base_seed * 1000 + run
                pacing = await drive_run(
                    page, arm, capture_url(server.origin, arm, plan, seed), seed
                )
                path = await asyncio.to_thread(
                    server.wait_for_result, run + 1, RESULT_TIMEOUT_SECONDS
                )
                if path is None:
                    raise TimeoutError(f"{arm.name} run {run} saved no result")
                late = sorted(pacing.late_ms)
                summary = {
                    "arm": arm.name,
                    "run": run,
                    "seed": seed,
                    "speed": _speed_dict(arm.speed),
                    "key_speed": _speed_dict(arm.typing_speed),
                    "pointer": arm.pointer,
                    "keys": arm.keys,
                    "fit": None if arm.fit is None else asdict(arm.fit),
                    "late_ms_p50": late[len(late) // 2] if late else None,
                    "late_ms_p95": late[int(len(late) * 0.95)] if late else None,
                }
                path.with_suffix(".pacing.json").write_text(json.dumps(summary))
                saved.append(path)
        finally:
            await transport.shutdown(context)
    return saved


def _speed_dict(speed: MotorSpeed) -> dict[str, object]:
    return {name: getattr(speed, name) for name in speed.__slots__}


def distance_parameters(distances: Sequence[float]) -> tuple[float, float]:
    logs = sorted(math.log(value) for value in distances if value > 0)
    if len(logs) < 2:
        raise ValueError("need at least two distances")
    median = logs[len(logs) // 2]
    spread = (logs[int(len(logs) * 0.8413)] - logs[int(len(logs) * 0.1587)]) / 2
    return math.exp(median), spread


async def _answer(page: Any, pointer: Pointer, value: str, rng: random.Random) -> None:
    button = page.locator(f'#panel-buttons button[data-value="{value}"]')
    await button.wait_for(state="visible", timeout=SECTION_TIMEOUT_SECONDS * 1000)
    await asyncio.sleep(rng.uniform(*THINK_SECONDS))
    await pointer.click(button)


async def _targets(page: Any, pointer: Pointer, rng: random.Random) -> None:
    target = page.locator("#target")
    await _wait(lambda: _section_is(page, "targets"))
    await target.wait_for(state="visible", timeout=SECTION_TIMEOUT_SECONDS * 1000)
    while await target.is_visible():
        index = await target.get_attribute("data-index")
        await asyncio.sleep(rng.uniform(*THINK_SECONDS))
        await pointer.click(target)
        await _wait(lambda index=index: _target_moved_or_hidden(page, index))


async def _section_is(page: Any, name: str) -> bool:
    return await _section(page) == name


async def _target_moved_or_hidden(page: Any, index: str | None) -> bool:
    target = page.locator("#target")
    return (
        not await target.is_visible()
        or await target.get_attribute("data-index") != index
    )


async def drive_human_page(page: Any, url: str, seed: int) -> None:
    rng = random.Random(seed)
    arm = Arm("pretest", "mj", "mj", MJ_FAST)
    pacing = Pacing()
    pointer = Pointer(page, arm, rng, pacing)
    await page.goto(url)
    await _answer(page, pointer, "start", rng)
    await _answer(page, pointer, "mouse", rng)
    await _targets(page, pointer, rng)
    await _answer(page, pointer, "yes", rng)
    await _targets(page, pointer, rng)
    await _wait(lambda: _section_is(page, "scroll"))
    await _scroll(page, pointer, rng)
    await _wait(lambda: _section_is(page, "typing"))
    await _type(page, arm, pointer, rng, pacing)
    await _wait(lambda: _saved(page))


async def _saved(page: Any) -> bool:
    return await page.locator("body").get_attribute("data-saved") is not None


async def pretest(executable: Path, output_dir: Path, seed: int) -> Path:
    with (
        tempfile.TemporaryDirectory(prefix="live-web-e3-pretest-") as scratch,
        CaptureServer(output_dir) as server,
    ):
        transport, context = await _launch(executable, Path(scratch) / "profile", False)
        try:
            page = context.pages[0] if context.pages else await context.new_page()
            await drive_human_page(page, f"{server.origin}/", seed)
            path = await asyncio.to_thread(
                server.wait_for_result, 1, RESULT_TIMEOUT_SECONDS
            )
        finally:
            await transport.shutdown(context)
    if path is None:
        raise TimeoutError("the capture page saved no result")
    return path
