from __future__ import annotations

import argparse
import json
import shlex
import shutil
import sys
import tempfile
import time
import traceback
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Any

from benchmark.engine_gaps.cdp import Browser, ProtocolError, Tab
from benchmark.engine_gaps.plan import Step, interaction, navigation, segments
from benchmark.engine_gaps.server import FixtureSite

KEY_CODES = {c: ord(c.upper()) for c in "abcdefghijklmnopqrstuvwxyz"}
READ_SCRIPT = (
    "(() => { const nodes = document.querySelectorAll('a,button,input,h1');"
    " return Array.from(nodes).map(n => { const r = n.getBoundingClientRect();"
    " return [n.nodeName, n.textContent.trim(), r.x, r.y, r.width, r.height]; }); })()"
)
DOM_CALLS = (
    "document.querySelector('#field').focus();"
    " document.querySelector('#target').click();"
    " document.querySelector('#target').scrollIntoView(); window.scrollTo(0, 0); true"
)
ISOLATED_INIT = (
    "globalThis.e14Iso = 1; document.addEventListener('pointerdown', () => {}, true);"
    "\n//# sourceURL=e14-init.js"
)
CONTROLS: dict[str, Callable[[Tab], object]] = {
    "runtime-enable": lambda tab: tab.call("Runtime.enable"),
    "debugger-enable": lambda tab: tab.call("Debugger.enable"),
    "page-enable": lambda tab: tab.call("Page.enable"),
    "add-binding": lambda tab: tab.call("Runtime.addBinding", {"name": "e14Binding"}),
    "main-world-calls": lambda tab: tab.evaluate(
        DOM_CALLS + "\n//# sourceURL=e14-main.js"
    ),
}


def mouse(tab: Tab, step: Step, pressed: bool) -> int:
    kind = {"move": "mouseMoved", "down": "mousePressed", "up": "mouseReleased"}[
        step.kind
    ]
    params: dict[str, object] = {
        "type": kind,
        "x": step.x,
        "y": step.y,
        "buttons": 1 if pressed else 0,
    }
    if step.kind != "move" or pressed:
        params["button"] = "left"
    if step.kind != "move":
        params["clickCount"] = 1
    if pressed:
        params["force"] = 0.5
    return tab.send("Input.dispatchMouseEvent", params)


def run_steps(tab: Tab, steps: list[Step]) -> list[dict[str, Any]]:
    sent: list[dict[str, Any]] = []
    ids: list[int] = []
    pressed = False
    for family, group in segments(steps):
        for step in group:
            at = time.time()
            if family == "mouse":
                pressed = step.kind == "down" or (pressed and step.kind != "up")
                ids.append(mouse(tab, step, pressed))
            elif family == "key":
                code = KEY_CODES[step.key]
                common = {
                    "key": step.key,
                    "code": f"Key{step.key.upper()}",
                    "windowsVirtualKeyCode": code,
                    "nativeVirtualKeyCode": code,
                }
                ids.append(
                    tab.send(
                        "Input.dispatchKeyEvent",
                        {
                            "type": "keyDown",
                            "text": step.key,
                            "unmodifiedText": step.key,
                            **common,
                        },
                    )
                )
                time.sleep(0.03)
                ids.append(
                    tab.send("Input.dispatchKeyEvent", {"type": "keyUp", **common})
                )
            elif family == "wheel":
                ids.append(
                    tab.send(
                        "Input.dispatchMouseEvent",
                        {
                            "type": "mouseWheel",
                            "x": step.x,
                            "y": step.y,
                            "deltaX": 0,
                            "deltaY": step.delta_y,
                        },
                    )
                )
            sent.append({"kind": step.kind, "at": at})
            time.sleep(step.delay_ms / 1000)
    for message_id in ids:
        tab.browser.wait(message_id, 60)
    return sent


def scenario(
    binary: Path, switches: Sequence[str], name: str, label: str, work: Path
) -> dict[str, Any]:
    run = f"{label}-{name}"
    profile = Path(tempfile.mkdtemp(prefix="cr-", dir=work))
    phases: dict[str, float] = {}
    result: dict[str, Any] = {
        "engine": "chromium",
        "label": label,
        "scenario": name,
        "switches": list(switches),
    }
    try:
        with FixtureSite() as site:
            url = site.url("tells.html", run)
            if name == "undriven":
                browser = Browser(binary, profile, switches, url=url)
                browser.start()
                try:
                    result["static"] = site.wait_for(f"{run}-static", 30)
                    time.sleep(3)
                    result["dynamic"] = site.latest(f"{run}-dynamic")
                finally:
                    browser.close()
                result["requests"] = site.documents(run)
                return result
            browser = Browser(binary, profile, switches)
            browser.start()
            try:
                result["version"] = browser.call("Browser.getVersion")
                tab = Tab(browser)
                if name in ("init-isolated", "init-main"):
                    tab.call("Page.enable")
                if name == "init-isolated":
                    tab.call(
                        "Page.addScriptToEvaluateOnNewDocument",
                        {
                            "source": ISOLATED_INIT,
                            "worldName": "e14init",
                            "runImmediately": True,
                        },
                    )
                if name == "init-main":
                    tab.call(
                        "Page.addScriptToEvaluateOnNewDocument",
                        {"source": "window.e14Init = true;", "runImmediately": True},
                    )
                tab.navigate(url)
                tab.wait_title("E14 tells ready")
                result["static"] = site.wait_for(f"{run}-static", 10)
                time_origin = tab.evaluate("performance.timeOrigin", tab.world())
                result["timeOrigin"] = time_origin
                phases["settled"] = time.time()
                time.sleep(2)
                if name in CONTROLS:
                    phases["control"] = time.time()
                    CONTROLS[name](tab)
                    time.sleep(3)
                if name == "driven":
                    phases["read"] = time.time()
                    result["read"] = tab.evaluate(READ_SCRIPT, tab.world())
                    time.sleep(1.5)
                    phases["input"] = time.time()
                    result["sent"] = run_steps(tab, interaction())
                    time.sleep(1.5)
                    phases["isolated-calls"] = time.time()
                    tab.evaluate(
                        DOM_CALLS + "\n//# sourceURL=e14-isolated.js",
                        tab.world("e14calls"),
                    )
                    time.sleep(1.5)
                    phases["final"] = time.time()
                    time.sleep(1.2)
                    result["dynamic"] = site.latest(f"{run}-dynamic")
                    phases["navigate-by-click"] = time.time()
                    run_steps(tab, navigation())
                    time.sleep(1.5)
                else:
                    time.sleep(1.2)
                    result["dynamic"] = site.latest(f"{run}-dynamic")
            finally:
                browser.close()
            result["phases"] = phases
            result["requests"] = site.documents(run)
            return result
    finally:
        shutil.rmtree(profile, ignore_errors=True)


SCENARIOS = ("undriven", "driven", "init-isolated", "init-main", *CONTROLS)


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.engine_gaps.chromium")
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--label", required=True)
    parser.add_argument("--switches", default="--headless")
    parser.add_argument("--scenario", action="append", choices=SCENARIOS)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    arguments.work.mkdir(parents=True, exist_ok=True)
    arguments.out.mkdir(parents=True, exist_ok=True)
    for name in arguments.scenario or SCENARIOS:
        try:
            result = scenario(
                arguments.binary,
                shlex.split(arguments.switches),
                name,
                arguments.label,
                arguments.work,
            )
        except (ProtocolError, TimeoutError) as error:
            result = {
                "engine": "chromium",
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
