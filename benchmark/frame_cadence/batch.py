from __future__ import annotations

import argparse
import ctypes
import json
import sys
import time
import traceback
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from benchmark.frame_cadence.engines import (
    FIREFOX_REFRESH_ENV,
    ChromiumConfig,
    FirefoxConfig,
    apply_chromium_environment,
    chromium_switches,
)
from benchmark.frame_cadence.run import Tools, run_scenario
from benchmark.frame_cadence.server import CadenceSite

CHROME_BINARY = Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")

_graphics = ctypes.CDLL(
    "/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics"
)
_graphics.CGMainDisplayID.restype = ctypes.c_uint32
_graphics.CGDisplayIsAsleep.argtypes = [ctypes.c_uint32]
_graphics.CGDisplayIsAsleep.restype = ctypes.c_bool


def display_asleep() -> bool:
    return bool(_graphics.CGDisplayIsAsleep(_graphics.CGMainDisplayID()))


def chromium_configs(
    patched: Path, chrome_major: int | None
) -> dict[str, ChromiumConfig]:
    configs = {
        "c-e13": ChromiumConfig("c-e13", patched, chromium_switches()),
        "c-e13-sleep-pacer": ChromiumConfig(
            "c-e13-sleep-pacer", patched, chromium_switches(), pacer="sleep"
        ),
        "c-e13-60": ChromiumConfig(
            "c-e13-60", patched, chromium_switches(refresh=False)
        ),
        "c-strict": ChromiumConfig("c-strict", patched, chromium_switches(strict=True)),
        "c-strict-60": ChromiumConfig(
            "c-strict-60", patched, chromium_switches(refresh=False, strict=True)
        ),
        "c-strict-nobrand": ChromiumConfig(
            "c-strict-nobrand", patched, chromium_switches(strict=True, brand=False)
        ),
    }
    if chrome_major is not None:
        configs["chrome"] = ChromiumConfig(
            "chrome",
            CHROME_BINARY,
            chromium_switches(patched=False, chrome_major=chrome_major),
            branded=True,
        )
    return configs


def firefox_configs(app: Path) -> dict[str, FirefoxConfig]:
    refresh = {FIREFOX_REFRESH_ENV: "120"}
    return {
        "f-e6": FirefoxConfig("f-e6", app),
        "f-fr120": FirefoxConfig("f-fr120", app, prefs={"layout.frame_rate": 120}),
        "f-fr240": FirefoxConfig("f-fr240", app, prefs={"layout.frame_rate": 240}),
        "f-nocoalesce": FirefoxConfig(
            "f-nocoalesce", app, prefs={"dom.events.coalesce.mousemove": False}
        ),
        "f-fr120-nocoalesce": FirefoxConfig(
            "f-fr120-nocoalesce",
            app,
            prefs={"layout.frame_rate": 120, "dom.events.coalesce.mousemove": False},
        ),
        "f-patch": FirefoxConfig("f-patch", app, env=refresh),
    }


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.frame_cadence.batch")
    parser.add_argument(
        "--e14",
        type=Path,
        required=True,
        help="checkout holding benchmark/engine_gaps/cdp.py",
    )
    parser.add_argument(
        "--e6",
        type=Path,
        required=True,
        help="checkout holding prototypes/honest-firefox",
    )
    parser.add_argument("--chromium", type=Path, help="patched Chromium binary")
    parser.add_argument("--firefox", type=Path, help="patched Firefox app bundle")
    parser.add_argument(
        "--chrome-major",
        type=int,
        help="run branded Chrome with this major version in its UA",
    )
    parser.add_argument("--config", action="append", required=True)
    parser.add_argument(
        "--scenario", action="append", choices=("cadence", "cpu", "memory")
    )
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    work = arguments.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    arguments.out.mkdir(parents=True, exist_ok=True)
    apply_chromium_environment(work)
    tools = Tools(arguments.e14, arguments.e6)
    known: dict[str, ChromiumConfig | FirefoxConfig] = {}
    if arguments.chromium:
        known.update(chromium_configs(arguments.chromium, arguments.chrome_major))
    if arguments.firefox:
        known.update(firefox_configs(arguments.firefox))
    configs = [known[label] for label in arguments.config]
    with CadenceSite() as site:
        for round_index in range(1, arguments.rounds + 1):
            order = configs if round_index % 2 else list(reversed(configs))
            for config in order:
                for scenario in arguments.scenario or ("cadence",):
                    run = f"{config.label}-{scenario}-r{round_index}-{int(time.time())}"
                    record: dict[str, Any] = {
                        "label": config.label,
                        "scenario": scenario,
                        "round": round_index,
                        "display_asleep_start": display_asleep(),
                        "started": time.time(),
                    }
                    try:
                        record.update(
                            run_scenario(scenario, tools, config, site, work, run)
                        )
                    except (RuntimeError, TimeoutError, OSError) as error:
                        record["error"] = str(error)
                        record["trace"] = traceback.format_exc()
                    record["display_asleep_end"] = display_asleep()
                    path = arguments.out / f"{run}.json"
                    path.write_text(json.dumps(record) + "\n")
                    brief = record.get("summary", {}).get("idle_raf", {}).get("median")
                    print(
                        json.dumps(
                            {
                                "run": run,
                                "idle_raf_median": brief,
                                "error": record.get("error"),
                            }
                        ),
                        flush=True,
                    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
