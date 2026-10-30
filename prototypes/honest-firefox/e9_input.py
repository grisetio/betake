from __future__ import annotations

import argparse
import asyncio
import json
import sys
import tempfile
from collections.abc import Awaitable, Callable, Sequence
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path[:0] = [str(HERE), str(ROOT)]

from honest import (
    HEADLESS_INPUT_PREFS,
    DriverSocket,
    Firefox,
    create_profile,
)

from benchmark.input import agent
from benchmark.input.agent import Arm, RunPlan, default_arms, generate_arm

WINDOW_SIZE = (1440, 900)
CONNECT_TIMEOUT_SECONDS = 90
E9_ARMS = ("glide", "mj-human", "mj-fast", "hf-1.00", "hf-0.80", "hf-0.35")
ENGINES = ("honest", "camoufox")

BOUNDING_BOX = (
    "node => { if (!node) return null; const r = node.getBoundingClientRect();"
    " return { x: r.x, y: r.y, width: r.width, height: r.height }; }"
)
ATTRIBUTE = "(node, name) => node ? node.getAttribute(name) : null"
TEXT_CONTENT = "node => node ? node.textContent : null"
VISIBLE = (
    "node => { if (!node) return false; const r = node.getBoundingClientRect();"
    " return r.width > 0 && r.height > 0 && node.checkVisibility({ visibilityProperty: true }); }"
)
VIEWPORT = "() => ({ width: window.innerWidth, height: window.innerHeight })"
CLICK_MOVES = 12
CLICK_SPACING_MS = 8
CLICK_HOLD_MS = 60


class HonestLocator:
    def __init__(self, page: HonestPage, selector: str) -> None:
        self._page = page
        self._selector = selector

    async def _query(self, fn: str, arg: object = None) -> Any:
        return await self._page.query(self._selector, fn, arg)

    async def bounding_box(self) -> dict[str, float] | None:
        return await self._query(BOUNDING_BOX)

    async def get_attribute(self, name: str) -> str | None:
        return await self._query(ATTRIBUTE, name)

    async def text_content(self) -> str | None:
        return await self._query(TEXT_CONTENT)

    async def evaluate(self, fn: str, arg: object = None) -> Any:
        return await self._query(fn, arg)

    async def click(self) -> None:
        box = await self.bounding_box()
        assert box is not None
        goal = (box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
        await self._page.mouse.glide_click(goal)

    async def type(self, text: str) -> None:
        await self.click()
        await self._page.socket.call(
            "keys", tabId=self._page.tab_id, mode="tip", keys=list(text), delayMs=0
        )

    async def fill(self, text: str) -> None:
        raise NotImplementedError("the honest driver has no fill; it types")

    async def is_visible(self) -> bool:
        return bool(await self._query(VISIBLE))

    async def wait_for(self, state: str = "visible", timeout: float = 30000) -> None:
        loop = asyncio.get_running_loop()
        deadline = loop.time() + timeout / 1000
        while not await self.is_visible():
            if loop.time() > deadline:
                raise TimeoutError(f"{self._selector} did not become {state}")
            await asyncio.sleep(0.01)


class HonestMouse:
    def __init__(self, page: HonestPage) -> None:
        self._page = page
        self.position = (0.0, 0.0)
        self.moved = False

    async def glide_click(self, goal: tuple[float, float]) -> None:
        start = self.position if self.moved else (goal[0] - 120, goal[1] + 80)
        steps: list[dict[str, object]] = [
            {
                "type": "move",
                "x": start[0] + (goal[0] - start[0]) * eased,
                "y": start[1] + (goal[1] - start[1]) * eased,
                "delayMs": CLICK_SPACING_MS,
            }
            for eased in (
                (index / CLICK_MOVES) ** 2 * (3 - 2 * index / CLICK_MOVES)
                for index in range(1, CLICK_MOVES + 1)
            )
        ]
        steps += [
            {"type": "down", "x": goal[0], "y": goal[1], "delayMs": CLICK_HOLD_MS},
            {"type": "up", "x": goal[0], "y": goal[1]},
        ]
        await self._page.socket.call(
            "mouse", tabId=self._page.tab_id, mode="native", steps=steps
        )
        self.position, self.moved = goal, True

    async def _step(self, kind: str, x: float, y: float) -> None:
        await self._page.socket.call(
            "mouse",
            tabId=self._page.tab_id,
            mode="native",
            steps=[{"type": kind, "x": x, "y": y}],
        )

    async def move(self, x: float, y: float, steps: int = 1) -> None:
        self.position, self.moved = (x, y), True
        await self._step("move", x, y)

    async def down(self) -> None:
        await self._step("down", *self.position)

    async def up(self) -> None:
        await self._step("up", *self.position)

    async def wheel(self, delta_x: float, delta_y: float) -> None:
        x, y = self.position
        await self._page.socket.call(
            "wheel",
            tabId=self._page.tab_id,
            mode="native",
            x=x,
            y=y,
            deltaY=delta_y,
            steps=1,
            delayMs=0,
        )


class HonestKeyboard:
    def __init__(self, page: HonestPage) -> None:
        self._page = page

    async def down(self, key: str) -> None:
        await self._page.socket.call("key", tabId=self._page.tab_id, key=key, down=True)

    async def up(self, key: str) -> None:
        await self._page.socket.call(
            "key", tabId=self._page.tab_id, key=key, down=False
        )


class HonestPage:
    def __init__(self, socket: DriverSocket, tab_id: int) -> None:
        self.socket = socket
        self.tab_id = tab_id
        self.mouse = HonestMouse(self)
        self.keyboard = HonestKeyboard(self)
        self.viewport_size: dict[str, int] | None = None

    def locator(self, selector: str) -> HonestLocator:
        return HonestLocator(self, selector)

    async def query(self, selector: str, fn: str, arg: object = None) -> Any:
        return await self.socket.call(
            "query", tabId=self.tab_id, selector=selector, fn=fn, arg=arg
        )

    async def goto(self, url: str) -> None:
        await self.socket.call("navigate", tabId=self.tab_id, url=url)
        self.viewport_size = await self.query("html", VIEWPORT)


class HonestContext:
    def __init__(
        self, firefox: Firefox, socket: DriverSocket, page: HonestPage
    ) -> None:
        self.firefox = firefox
        self.socket = socket
        self.pages = [page]


class HonestTransport:
    async def shutdown(self, context: HonestContext) -> None:
        context.firefox.stop()
        await context.socket.stop()


def honest_launcher(
    app: Path, log_dir: Path
) -> Callable[[Path, Path, bool], Awaitable[tuple[HonestTransport, HonestContext]]]:
    async def launch(
        executable: Path, profile: Path, humanize: bool
    ) -> tuple[HonestTransport, HonestContext]:
        socket = DriverSocket()
        port = await socket.start()
        create_profile(
            profile,
            driver_port=port,
            downloads=profile.parent / "downloads",
            extra_prefs=dict(HEADLESS_INPUT_PREFS),
        )
        firefox = Firefox(
            app=app, profile=profile, headless=True, log_path=log_dir / "firefox.log"
        )
        firefox.launch()
        try:
            await asyncio.wait_for(socket.connected.wait(), CONNECT_TIMEOUT_SECONDS)
            width, height = WINDOW_SIZE
            opened = await socket.call("open", width=width, height=height)
        except BaseException:
            firefox.stop()
            await socket.stop()
            raise
        page = HonestPage(socket, opened["tabId"])
        return HonestTransport(), HonestContext(firefox, socket, page)

    return launch


def arm_seed(seed: int, arm: Arm) -> int:
    names = [candidate.name for candidate in default_arms()]
    return seed * 100 + names.index(arm.name)


async def generate(
    engine: str,
    arm: Arm,
    plan: RunPlan,
    output_dir: Path,
    double_agent: Path | None,
    seed: int,
    firefox_app: Path,
    camoufox_executable: Path,
) -> list[Path]:
    original = agent._launch
    with tempfile.TemporaryDirectory(prefix="live-web-e9-logs-") as logs:
        if engine == "honest":
            agent._launch = honest_launcher(firefox_app, Path(logs))
        try:
            return await generate_arm(
                arm,
                plan,
                camoufox_executable,
                output_dir / engine,
                double_agent,
                arm_seed(seed, arm),
            )
        finally:
            agent._launch = original


def parse_arguments(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="e9_input")
    parser.add_argument("--firefox-app", type=Path, required=True)
    parser.add_argument(
        "--camoufox", type=Path, required=True, help="Camoufox executable"
    )
    parser.add_argument("--output-dir", type=Path, required=True)
    parser.add_argument("--double-agent", type=Path)
    parser.add_argument("--engine", action="append", choices=ENGINES)
    parser.add_argument(
        "--arm", action="append", choices=[a.name for a in default_arms()]
    )
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--targets", type=int, default=60)
    parser.add_argument("--phrases", type=int, default=10)
    parser.add_argument("--distance-median", type=float, default=468.0)
    parser.add_argument("--distance-sigma", type=float, default=0.77)
    parser.add_argument("--seed", type=int, default=1)
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    arguments = parse_arguments(sys.argv[1:] if argv is None else argv)
    known = {arm.name: arm for arm in default_arms()}
    plan = RunPlan(
        arguments.targets,
        arguments.phrases,
        arguments.runs,
        arguments.distance_median,
        arguments.distance_sigma,
        arguments.double_agent is not None,
    )
    for name in arguments.arm or E9_ARMS:
        for engine in arguments.engine or ENGINES:
            saved = asyncio.run(
                generate(
                    engine,
                    known[name],
                    plan,
                    arguments.output_dir,
                    arguments.double_agent,
                    arguments.seed,
                    arguments.firefox_app,
                    arguments.camoufox,
                )
            )
            print(
                json.dumps({"engine": engine, "arm": name, "runs": len(saved)}),
                flush=True,
            )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
