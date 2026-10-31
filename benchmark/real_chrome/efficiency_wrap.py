from __future__ import annotations

import argparse
import functools
import importlib
import json
import sys
from collections.abc import Sequence
from pathlib import Path
from types import ModuleType
from typing import Any

CHECKOUT_PACKAGES = ("benchmark", "live_web")


def checkout_first(checkout: Path, *extra: Path) -> None:
    for path in (*reversed(extra), checkout / "src", checkout):
        sys.path.insert(0, str(path))
    for name in [m for m in sys.modules if m.split(".", 1)[0] in CHECKOUT_PACKAGES]:
        del sys.modules[name]


def loading_start(original: Any, extensions: Sequence[Path], loaded: list[Any]) -> Any:
    @functools.wraps(original)
    def start(binary: Path, profile: Path, switches: Sequence[str]) -> Any:
        browser, page = original(binary, profile, switches)
        for path in extensions:
            loaded.append(browser.call("Extensions.loadUnpacked", {"path": str(path)}))
        return browser, page

    return start


def with_settle(module: ModuleType, seconds: float | None) -> None:
    if seconds is not None:
        module.HarnessSettings = functools.partial(
            module.HarnessSettings, settle_seconds=seconds
        )


def chromium(arguments: argparse.Namespace, rest: list[str]) -> int:
    checkout_first(arguments.e11)
    efficiency = importlib.import_module("benchmark.chromium.efficiency")
    with_settle(efficiency, arguments.settle)
    loaded: list[Any] = []
    if arguments.extension:
        efficiency._start = loading_start(
            efficiency._start, [p.resolve() for p in arguments.extension], loaded
        )
    status = efficiency.main(rest)
    print(
        json.dumps({"extensionsLoaded": loaded[: len(arguments.extension)]}), flush=True
    )
    return status


def firefox(arguments: argparse.Namespace, rest: list[str]) -> int:
    honest_dir = arguments.e6 / "prototypes" / "honest-firefox"
    checkout_first(arguments.e6, honest_dir)
    e6_run = importlib.import_module("e6_run")
    efficiency = importlib.import_module("e9_efficiency")
    with_settle(efficiency, arguments.settle)
    if arguments.xpi:
        efficiency.create_profile = functools.partial(
            efficiency.create_profile, extra_xpis=[p.resolve() for p in arguments.xpi]
        )
    e6_run.configure(arguments.reference, arguments.apz == "on")
    return efficiency.main(rest)


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="python -m benchmark.real_chrome.efficiency_wrap"
    )
    sub = parser.add_subparsers(dest="engine", required=True)
    chrome = sub.add_parser("chromium")
    chrome.add_argument("--e11", type=Path, required=True)
    chrome.add_argument("--extension", action="append", type=Path, default=[])
    fox = sub.add_parser("firefox")
    fox.add_argument("--e6", type=Path, required=True)
    fox.add_argument("--xpi", action="append", type=Path, default=[])
    fox.add_argument("--reference", type=Path)
    fox.add_argument("--apz", choices=("on", "off"), default="on")
    for engine in (chrome, fox):
        engine.add_argument("--settle", type=float)
    arguments, rest = parser.parse_known_args(sys.argv[1:] if argv is None else argv)
    if rest and rest[0] == "--":
        rest = rest[1:]
    if arguments.engine == "chromium":
        return chromium(arguments, rest)
    return firefox(arguments, rest)


if __name__ == "__main__":
    raise SystemExit(main())
