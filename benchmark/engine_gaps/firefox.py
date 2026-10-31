from __future__ import annotations

import argparse
import asyncio
import importlib
import json
import shutil
import sys
import tempfile
import time
import traceback
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from benchmark.engine_gaps.plan import (
    Step,
    interaction,
    mouse_steps_for_firefox,
    navigation,
    segments,
)
from benchmark.engine_gaps.server import FixtureSite

FAKE_MEDIA_PREFS: dict[str, object] = {
    "media.navigator.streams.fake": True,
    "media.navigator.permission.disabled": True,
}
WINDOW = (1440, 900)


def load_e6(e6: Path) -> Any:
    sys.path.insert(0, str(e6 / "prototypes" / "honest-firefox"))
    honest = importlib.import_module("honest")

    honest.HEADLESS_INPUT_PREFS.clear()
    return honest


def identity(scale: float) -> tuple[dict[str, str], dict[str, object]]:
    env = {
        "MOZ_HEADLESS_WIDTH": str(round(1512 * scale)),
        "MOZ_HEADLESS_HEIGHT": str(round(982 * scale)),
        "MOZ_HEADLESS_COLOR_DEPTH": "30",
        "MOZ_HEADLESS_HDR": "1",
    }
    return env, {"layout.css.devPixelsPerPx": f"{scale:g}"}


async def run_steps(sock: Any, tab: int, steps: list[Step]) -> list[dict[str, Any]]:
    sent = []
    for family, group in segments(steps):
        at = time.time()
        if family == "mouse":
            await sock.call("mouse", tabId=tab, steps=mouse_steps_for_firefox(group))
        elif family == "key":
            await sock.call(
                "keys",
                tabId=tab,
                mode="tip",
                keys=[s.key for s in group],
                delayMs=group[0].delay_ms,
            )
        elif family == "wheel":
            first = group[0]
            await sock.call(
                "wheel",
                tabId=tab,
                mode="native",
                x=first.x,
                y=first.y,
                deltaY=first.delta_y,
                steps=len(group),
                delayMs=first.delay_ms,
            )
        elif family == "pause":
            await asyncio.sleep(sum(s.delay_ms for s in group) / 1000)
        sent.append({"family": family, "count": len(group), "at": at})
    return sent


CONTROL_ARGS = {
    "marionette": ["-marionette"],
    "remote-agent": ["--remote-debugging-port=0"],
}
DOM_CALLS = (
    "n => { n.focus(); document.querySelector('#target').click();"
    " document.querySelector('#target').scrollIntoView(); window.scrollTo(0, 0); return true; }"
)


async def scenario(
    honest: Any,
    app: Path,
    name: str,
    label: str,
    work: Path,
    scale: float,
    extra_prefs: dict[str, object],
) -> dict[str, Any]:
    run = f"{label}-{name}"
    root = Path(tempfile.mkdtemp(prefix="ff-", dir=work))
    env, prefs = identity(scale)
    prefs = {**prefs, **FAKE_MEDIA_PREFS, **extra_prefs}
    result: dict[str, Any] = {
        "engine": "firefox",
        "label": label,
        "scenario": name,
        "app": str(app),
        "env": env,
        "prefs": prefs,
    }
    phases: dict[str, float] = {}
    try:
        with FixtureSite() as site:
            url = site.url("tells.html", run)
            if name in ("undriven", *CONTROL_ARGS):
                profile = honest.create_profile(
                    root / "profile",
                    driver_port=None,
                    downloads=root / "dl",
                    extra_prefs=prefs,
                )
                firefox = honest.Firefox(
                    app=app,
                    profile=profile,
                    env=env,
                    extra_args=CONTROL_ARGS.get(name, []),
                    log_path=root / "log.txt",
                )
                firefox.launch(url)
                try:
                    result["static"] = await asyncio.to_thread(
                        site.wait_for, f"{run}-static", 60
                    )
                    await asyncio.sleep(3)
                    result["dynamic"] = site.latest(f"{run}-dynamic")
                finally:
                    firefox.stop()
                result["requests"] = site.documents(run)
                return result
            sock = honest.DriverSocket()
            port = await sock.start()
            profile = honest.create_profile(
                root / "profile",
                driver_port=port,
                downloads=root / "dl",
                extra_prefs=prefs,
            )
            firefox = honest.Firefox(
                app=app, profile=profile, env=env, log_path=root / "log.txt"
            )
            firefox.launch()
            try:
                await asyncio.wait_for(sock.connected.wait(), 90)
                result["hello"] = sock.hello
                opened = await sock.call(
                    "open", url=url, width=WINDOW[0], height=WINDOW[1]
                )
                tab = opened["tabId"]
                result["static"] = await asyncio.to_thread(
                    site.wait_for, f"{run}-static", 30
                )
                result["timeOrigin"] = await sock.call(
                    "query",
                    tabId=tab,
                    selector="body",
                    fn="() => performance.timeOrigin",
                )
                phases["settled"] = time.time()
                await asyncio.sleep(2)
                if name == "content-global":
                    phases["control"] = time.time()
                    await sock.call(
                        "query",
                        tabId=tab,
                        selector="body",
                        fn="() => { window.wrappedJSObject.e14Leak = 1; return true; }",
                    )
                    await asyncio.sleep(3)
                if name == "driven":
                    phases["read"] = time.time()
                    result["read"] = await sock.call("observe", tabId=tab)
                    await asyncio.sleep(1.5)
                    phases["input"] = time.time()
                    await sock.call("activate", tabId=tab)
                    result["sent"] = await run_steps(sock, tab, interaction())
                    await asyncio.sleep(1.5)
                    phases["isolated-calls"] = time.time()
                    await sock.call("query", tabId=tab, selector="#field", fn=DOM_CALLS)
                    await asyncio.sleep(1.5)
                    phases["final"] = time.time()
                    await asyncio.sleep(1.2)
                    result["dynamic"] = site.latest(f"{run}-dynamic")
                    phases["navigate-by-click"] = time.time()
                    await run_steps(sock, tab, navigation())
                    await asyncio.sleep(1.5)
                else:
                    await asyncio.sleep(1.2)
                    result["dynamic"] = site.latest(f"{run}-dynamic")
            finally:
                firefox.stop()
                await sock.stop()
            result["phases"] = phases
            result["requests"] = site.documents(run)
            return result
    finally:
        shutil.rmtree(root, ignore_errors=True)


SCENARIOS = ("undriven", "driven", "content-global", *CONTROL_ARGS)


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.engine_gaps.firefox")
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument(
        "--e6",
        type=Path,
        required=True,
        help="checkout of the E6 branch that holds prototypes/honest-firefox",
    )
    parser.add_argument("--label", required=True)
    parser.add_argument("--scale", type=float, default=2.0)
    parser.add_argument(
        "--pref", action="append", nargs=2, metavar=("NAME", "JSON"), default=[]
    )
    parser.add_argument("--scenario", action="append", choices=SCENARIOS)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    honest = load_e6(arguments.e6.resolve())
    arguments.work.mkdir(parents=True, exist_ok=True)
    arguments.out.mkdir(parents=True, exist_ok=True)
    extra = {name: json.loads(value) for name, value in arguments.pref}
    for name in arguments.scenario or SCENARIOS:
        try:
            result = asyncio.run(
                scenario(
                    honest,
                    arguments.app.resolve(),
                    name,
                    arguments.label,
                    arguments.work.resolve(),
                    arguments.scale,
                    extra,
                )
            )
        except (RuntimeError, TimeoutError, OSError) as error:
            result = {
                "engine": "firefox",
                "label": arguments.label,
                "scenario": name,
                "error": str(error),
                "trace": traceback.format_exc(),
            }
        path = arguments.out / f"{arguments.label}-{name}.json"
        path.write_text(json.dumps(result, indent=1) + "\n")
        print(
            json.dumps(
                {"scenario": name, "path": str(path), "error": result.get("error")}
            ),
            flush=True,
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
