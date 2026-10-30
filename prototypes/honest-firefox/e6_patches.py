from __future__ import annotations

import argparse
import asyncio
import contextlib
import itertools
import json
import statistics
import time
from collections import Counter
from collections.abc import AsyncIterator, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from honest import (
    DriverSocket,
    Firefox,
    FixtureServer,
    create_profile,
)

APZ_OFF = {"layers.async-pan-zoom.enabled": False}
REPORT = "e6"
PRESS_TYPES = (
    "pointerdown",
    "mousedown",
    "pointermove",
    "mousemove",
    "pointerup",
    "mouseup",
    "click",
)
DRAG_TYPES = {
    "pointerdown",
    "pointercancel",
    "dragstart",
    "drag",
    "dragenter",
    "dragover",
    "dragleave",
    "drop",
    "dragend",
    "pointerup",
    "mouseup",
    "click",
    "pointermove",
    "mousemove",
}


@dataclass(frozen=True)
class Identity:
    width: int
    height: int
    scale: float
    color_depth: int
    hdr: bool
    window_width: int
    window_height: int
    window_left: int
    window_top: int

    def environment(self) -> dict[str, str]:
        return {
            "MOZ_HEADLESS_WIDTH": str(round(self.width * self.scale)),
            "MOZ_HEADLESS_HEIGHT": str(round(self.height * self.scale)),
            "MOZ_HEADLESS_COLOR_DEPTH": str(self.color_depth),
            "MOZ_HEADLESS_HDR": "1" if self.hdr else "0",
        }

    def prefs(self) -> dict[str, object]:
        return {"layout.css.devPixelsPerPx": f"{self.scale:g}"}


def identity_from_reference(path: Path) -> Identity:
    device = json.loads(path.read_text())["device"]
    screen, window, media = device["screen"], device["window"], device["media"]
    return Identity(
        width=int(screen["width"]),
        height=int(screen["height"]),
        scale=float(window["devicePixelRatio"]),
        color_depth=int(screen["colorDepth"]),
        hdr=bool(media.get("(video-dynamic-range: high)")),
        window_width=int(window["outerWidth"]),
        window_height=int(window["outerHeight"]),
        window_left=int(window["screenX"]),
        window_top=int(window["screenY"]),
    )


def expected_environment(identity: Identity) -> dict[str, Any]:
    return {
        "screen.width": identity.width,
        "screen.height": identity.height,
        "screen.availWidth": identity.width,
        "screen.availHeight": identity.height - 76,
        "screen.availLeft": 0,
        "screen.availTop": 25,
        "screen.colorDepth": identity.color_depth,
        "screen.pixelDepth": identity.color_depth,
        "window.devicePixelRatio": identity.scale,
        "window.outerWidth": identity.window_width,
        "window.outerHeight": identity.window_height,
        "window.screenX": identity.window_left,
        "window.screenY": identity.window_top,
        "media.(min-resolution: 2dppx)": identity.scale >= 2,
        "media.(color: 10)": identity.color_depth // 3 == 10,
        "media.(video-dynamic-range: high)": identity.hdr,
    }


def flatten(value: dict[str, Any], prefix: str = "") -> dict[str, Any]:
    out: dict[str, Any] = {}
    for key, item in value.items():
        if isinstance(item, dict):
            out.update(flatten(item, f"{prefix}{key}."))
        else:
            out[f"{prefix}{key}"] = item
    return out


@contextlib.asynccontextmanager
async def session(
    app: Path, work: Path, name: str, *, env: dict[str, str], prefs: dict[str, object]
) -> AsyncIterator[tuple[DriverSocket, FixtureServer]]:
    sock = DriverSocket()
    port = await sock.start()
    with FixtureServer() as server:
        profile = create_profile(
            work / f"profile-{name}",
            driver_port=port,
            downloads=work / f"downloads-{name}",
            extra_prefs=prefs,
        )
        firefox = Firefox(
            app=app,
            profile=profile,
            headless=True,
            log_path=work / f"{name}.log",
            env=env,
        )
        firefox.launch()
        try:
            await asyncio.wait_for(sock.connected.wait(), 90)
            yield sock, server
        finally:
            firefox.stop()
            await sock.stop()


async def collect(
    server: FixtureServer, settle: float = 0.6, timeout: float = 10.0
) -> dict[str, Any]:
    await asyncio.sleep(settle)
    mark = time.time() * 1000
    merged: dict[str, Any] = {"log": [], "frames": []}
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        reports = server.take(REPORT)
        for report in reports:
            merged["log"].extend(report["log"])
            merged["frames"].extend(report["frames"])
            merged.update(
                {k: v for k, v in report.items() if k not in ("log", "frames")}
            )
        if merged.get("sentAt", 0) >= mark:
            return merged
        await asyncio.sleep(0.05)
    return merged


async def fresh(sock: DriverSocket, server: FixtureServer, tab: int) -> None:
    await sock.call("navigate", tabId=tab, url=server.base_url + "/e6.html")
    await collect(server, 0.3)


async def ref(sock: DriverSocket, tab: int, query: str) -> str:
    return (await sock.call("find", tabId=tab, query=query))[0]["ref"]


def press_summary(log: list[dict[str, Any]]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for kind in PRESS_TYPES:
        events = [e for e in log if e["type"] == kind]
        out[kind] = dict(
            Counter(f"b{e.get('buttons')}/p{e.get('pressure', '-')}" for e in events)
        )
    out["click_detail"] = [e.get("detail") for e in log if e["type"] == "click"]
    out["all_trusted"] = all(e["trusted"] for e in log)
    return out


def held_summary(log: list[dict[str, Any]]) -> dict[str, Any]:
    down = next((i for i, e in enumerate(log) if e["type"] == "pointerdown"), None)
    up = next((i for i, e in enumerate(log) if e["type"] == "pointerup"), None)
    held = (
        [e for e in log[down:up] if e["type"] == "pointermove"]
        if down is not None and up is not None
        else []
    )
    return {
        "moves_while_held": len(held),
        "held_buttons_pressure": dict(
            Counter(f"b{e['buttons']}/p{e['pressure']}" for e in held)
        ),
        "mousemove_buttons_while_held": dict(
            Counter(e["buttons"] for e in log[down:up] if e["type"] == "mousemove")
        )
        if down is not None and up is not None
        else {},
    }


def half_pixel_summary(log: list[dict[str, Any]]) -> dict[str, Any]:
    xs = [e["x"] for e in log if e["type"] == "pointermove"]
    coalesced = [
        x
        for e in log
        if e["type"] == "pointermove"
        for x in (e.get("coalescedX") or [])
    ]
    mouse = [e["x"] for e in log if e["type"] == "mousemove"]

    def share(values: list[float]) -> float | None:
        return (
            round(sum((v % 1) == 0.5 for v in values) / len(values), 3)
            if values
            else None
        )

    return {
        "pointermoves": len(xs),
        "pointermove_half_share": share(xs),
        "coalesced_half_share": share(coalesced),
        "mousemove_half_share": share(mouse),
        "fractions": sorted({round(v % 1, 3) for v in xs + coalesced}),
    }


def drag_summary(report: dict[str, Any]) -> dict[str, Any]:
    events = [e for e in report["log"] if e["type"] in DRAG_TYPES]
    sequence: list[str] = []
    counts: Counter[str] = Counter()
    for event in events:
        counts[event["type"]] += 1
        if not sequence or sequence[-1] != event["type"]:
            sequence.append(event["type"])
    over = [
        e["handlerNow"]
        for e in events
        if e["type"] == "dragover" and e["target"] == "dst"
    ]
    gaps = [b - a for a, b in itertools.pairwise(over)]
    end = next((e for e in events if e["type"] == "dragend"), None)
    drag_buttons = Counter(
        e.get("buttons") for e in events if e["type"] in ("drag", "dragover")
    )
    return {
        "sequence": sequence,
        "counts": dict(counts),
        "dropped": report.get("dropped"),
        "dragend_dropEffect": end and end.get("dropEffect"),
        "drag_event_buttons": dict(drag_buttons),
        "dragover_gap_ms_median": round(statistics.median(gaps), 1) if gaps else None,
        "all_trusted": all(e["trusted"] for e in events),
    }


async def click_reliability(
    sock: DriverSocket, server: FixtureServer, tab: int, trials: int, scrolled: bool
) -> dict[str, Any]:
    delivered = 0
    misses: list[dict[str, Any]] = []
    for trial in range(trials):
        await fresh(sock, server, tab)
        if scrolled:
            await sock.call(
                "wheel", tabId=tab, x=300, y=200, deltaY=120, steps=2, delayMs=30
            )
            await collect(server, 0.4)
        button = await ref(sock, tab, "Press me")
        await sock.call("click", tabId=tab, ref=button)
        report = await collect(server, 0.5)
        clicks = [
            e for e in report["log"] if e["type"] == "click" and e["target"] == "btn"
        ]
        if len(clicks) == 1:
            delivered += 1
        else:
            misses.append(
                {
                    "trial": trial,
                    "types": dict(Counter(e["type"] for e in report["log"])),
                }
            )
    return {"trials": trials, "delivered": delivered, "misses": misses[:5]}


async def stress(
    sock: DriverSocket, server: FixtureServer, tab: int, trials: int
) -> dict[str, Any]:
    out: dict[str, Any] = {}
    counts = Counter()
    for _ in range(trials):
        await sock.call(
            "navigate", tabId=tab, url=server.base_url + "/e6.html", settle=False
        )
        button = await ref(sock, tab, "Press me")
        await sock.call("click", tabId=tab, ref=button, moves=3, spacingMs=4, holdMs=20)
        report = await collect(server, 0.6)
        counts[
            sum(e["type"] == "click" and e["target"] == "btn" for e in report["log"])
        ] += 1
    out["unsettled_navigation"] = dict(counts)
    counts = Counter()
    for _ in range(trials):
        await fresh(sock, server, tab)
        button = await ref(sock, tab, "Press me")
        target = await sock.call("target", tabId=tab, ref=button)
        await sock.call(
            "wheel", tabId=tab, x=300, y=200, deltaY=-60, steps=1, delayMs=0
        )
        await sock.call(
            "mouse",
            tabId=tab,
            steps=[
                {"type": "move", "x": target["x"], "y": target["y"], "delayMs": 8},
                {"type": "down", "x": target["x"], "y": target["y"], "delayMs": 30},
                {"type": "up", "x": target["x"], "y": target["y"]},
            ],
        )
        report = await collect(server, 0.6)
        counts[
            sum(e["type"] == "click" and e["target"] == "btn" for e in report["log"])
        ] += 1
    out["click_during_wheel"] = dict(counts)
    await fresh(sock, server, tab)
    button = await ref(sock, tab, "Press me")
    for _ in range(trials):
        await sock.call("click", tabId=tab, ref=button, moves=4, spacingMs=4, holdMs=20)
    report = await collect(server, 0.8)
    out["rapid_clicks"] = {
        "sent": trials,
        "clicks": sum(e["type"] == "click" for e in report["log"]),
        "pointerdowns": sum(e["type"] == "pointerdown" for e in report["log"]),
    }
    for _ in range(3):
        opened = await sock.call("open", url=server.base_url + "/e6.html")
        await sock.call(
            "click",
            tabId=opened["tabId"],
            ref=await ref(sock, opened["tabId"], "Press me"),
        )
        report = await collect(server, 0.6)
        out.setdefault("first_click_in_new_window", []).append(
            sum(e["type"] == "click" and e["target"] == "btn" for e in report["log"])
        )
        await sock.call("close", tabId=opened["tabId"])
    return out


async def run_probe(
    app: Path,
    work: Path,
    name: str,
    identity: Identity | None,
    *,
    apz: bool,
    trials: int,
    stress_trials: int = 0,
    extra_prefs: dict[str, object] | None = None,
) -> dict[str, Any]:
    env = identity.environment() if identity else {}
    prefs: dict[str, object] = {} if apz else dict(APZ_OFF)
    if identity:
        prefs.update(identity.prefs())
    prefs.update(extra_prefs or {})
    result: dict[str, Any] = {"name": name, "apz": apz, "env": env, "prefs": prefs}
    async with session(app, work, name, env=env, prefs=prefs) as (sock, server):
        size = (
            {
                "width": identity.window_width,
                "height": identity.window_height,
                "left": identity.window_left,
                "top": identity.window_top,
            }
            if identity
            else {}
        )
        opened = await sock.call("open", url=server.base_url + "/e6.html", **size)
        tab = opened["tabId"]
        report = await collect(server)
        environment = flatten(report.get("environment", {}))
        result["environment"] = environment
        if identity:
            expected = expected_environment(identity)
            result["environment_mismatches"] = {
                key: [environment.get(key), want]
                for key, want in expected.items()
                if environment.get(key) != want
            }
        screen_w, screen_h = (
            environment.get("screen.width"),
            environment.get("screen.height"),
        )
        result["window_fits_screen"] = (
            environment.get("window.screenX", 0)
            + environment.get("window.outerWidth", 0)
            <= screen_w
            and environment.get("window.screenY", 0)
            + environment.get("window.outerHeight", 0)
            <= screen_h
        )

        await fresh(sock, server, tab)
        await sock.call("click", tabId=tab, ref=await ref(sock, tab, "Press me"))
        result["press"] = press_summary((await collect(server))["log"])

        await fresh(sock, server, tab)
        pad = await sock.call("target", tabId=tab, ref=await ref(sock, tab, "Pad"))
        x, y = pad["x"], pad["y"]
        steps = [
            {"type": "move", "x": x - 40, "y": y, "delayMs": 30},
            {"type": "down", "x": x - 40, "y": y, "delayMs": 30},
        ]
        steps += [
            {"type": "move", "x": x - 40 + 6 * i, "y": y + 2 * i, "delayMs": 12}
            for i in range(1, 11)
        ]
        steps.append({"type": "up", "x": x + 20, "y": y + 20})
        await sock.call("mouse", tabId=tab, steps=steps)
        result["held"] = held_summary((await collect(server))["log"])

        await fresh(sock, server, tab)
        steps = [
            {
                "type": "move",
                "x": x - 100 + 0.5 * i,
                "y": y + 0.5 * (i % 3),
                "delayMs": 12,
            }
            for i in range(60)
        ]
        await sock.call("mouse", tabId=tab, steps=steps)
        result["half_pixel"] = half_pixel_summary((await collect(server))["log"])

        for label, target in (
            ("drag_to_drop_target", "Drop target"),
            ("drag_to_no_drop", "No drop"),
        ):
            await fresh(sock, server, tab)
            await sock.call(
                "drag",
                tabId=tab,
                **{
                    "from": await ref(sock, tab, "Drag source"),
                    "to": await ref(sock, tab, target),
                },
            )
            result[label] = drag_summary(await collect(server, 1.2))
            await fresh(sock, server, tab)
            await sock.call("click", tabId=tab, ref=await ref(sock, tab, "Press me"))
            after = (await collect(server))["log"]
            result[label]["click_after_drag"] = sum(e["type"] == "click" for e in after)

        if stress_trials:
            result["stress"] = await stress(sock, server, tab, stress_trials)
            return result
        if trials:
            result["clicks_after_load"] = await click_reliability(
                sock, server, tab, trials, scrolled=False
            )
            result["clicks_after_scroll"] = await click_reliability(
                sock, server, tab, trials, scrolled=True
            )
    return result


def parse_arguments(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="e6_patches")
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--name", required=True)
    parser.add_argument(
        "--reference", type=Path, help="capture whose machine values form the identity"
    )
    parser.add_argument("--apz", choices=("on", "off"), default="on")
    parser.add_argument("--trials", type=int, default=20)
    parser.add_argument("--stress", type=int, default=0)
    parser.add_argument(
        "--pref", action="append", nargs=2, metavar=("NAME", "JSON"), default=[]
    )
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    import sys

    arguments = parse_arguments(sys.argv[1:] if argv is None else argv)
    arguments.work.mkdir(parents=True, exist_ok=True)
    identity = (
        identity_from_reference(arguments.reference) if arguments.reference else None
    )
    result = asyncio.run(
        run_probe(
            arguments.app,
            arguments.work,
            arguments.name,
            identity,
            apz=arguments.apz == "on",
            trials=arguments.trials,
            stress_trials=arguments.stress,
            extra_prefs={name: json.loads(value) for name, value in arguments.pref},
        )
    )
    arguments.out.write_text(json.dumps(result, indent=2, default=str))
    print(
        json.dumps(
            {k: v for k, v in result.items() if k not in ("environment", "env")},
            indent=1,
            default=str,
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
