from __future__ import annotations

import argparse
import json
import re
import shlex
import shutil
import sys
import tempfile
import time
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from benchmark.engine_gaps.cdp import Browser
from benchmark.engine_gaps.firefox import FAKE_MEDIA_PREFS, identity, load_e6
from benchmark.engine_gaps.server import FixtureSite

PAGE_BUDGET_MS = 75000
GMP_DEFAULT_URL = (
    "https://aus5.mozilla.org/update/3/GMP/%VERSION%/%BUILD_ID%/%BUILD_TARGET%/%LOCALE%/"
    "%CHANNEL%/%OS_VERSION%/%DISTRIBUTION%/%DISTRIBUTION_VERSION%/update.xml"
)
NETWORK_PREFS: dict[str, object] = {
    "network.proxy.type": 0,
    "media.gmp-manager.url": GMP_DEFAULT_URL,
}
GMP_PREF = re.compile(r'user_pref\("(media\.gmp[^"]*)",\s*(.*)\);')


def gmp_state(profile: Path) -> dict[str, Any]:
    prefs_file = profile / "prefs.js"
    prefs = {}
    if prefs_file.exists():
        for line in prefs_file.read_text(errors="replace").splitlines():
            if match := GMP_PREF.match(line):
                prefs[match.group(1)] = match.group(2)
    plugins = sorted(
        str(p.relative_to(profile)) for p in profile.glob("gmp-*/*") if p.is_dir()
    )
    return {"prefs": prefs, "plugins": plugins}


def chromium_launch(
    binary: Path, profile: Path, switches: Sequence[str], run: str, timeout: float
) -> dict[str, Any]:
    with FixtureSite() as site:
        browser = Browser(
            binary,
            profile,
            switches,
            url=site.url("eme.html", run) + f"&budget={PAGE_BUDGET_MS}",
        )
        started = time.time()
        browser.start()
        try:
            report = site.wait_for(f"{run}-eme", timeout)
        finally:
            browser.close()
        return {
            "report": report,
            "wallSeconds": round(time.time() - started, 1),
            "progress": site.reports.get(f"{run}-progress", []),
        }


def firefox_launch(
    honest: Any, app: Path, profile: Path, env: dict[str, str], run: str, timeout: float
) -> dict[str, Any]:
    with FixtureSite() as site:
        firefox = honest.Firefox(
            app=app, profile=profile, env=env, log_path=profile.parent / f"{run}.log"
        )
        started = time.time()
        firefox.launch(site.url("eme.html", run) + f"&budget={PAGE_BUDGET_MS}")
        try:
            report = site.wait_for(f"{run}-eme", timeout)
        finally:
            firefox.stop()
        return {
            "report": report,
            "wallSeconds": round(time.time() - started, 1),
            "progress": site.reports.get(f"{run}-progress", []),
        }


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.engine_gaps.eme")
    parser.add_argument("engine", choices=("chromium", "firefox"))
    parser.add_argument("--binary", type=Path, help="Chromium executable")
    parser.add_argument("--switches", default="--headless")
    parser.add_argument("--app", type=Path, help="Firefox application bundle")
    parser.add_argument(
        "--e6",
        type=Path,
        help="checkout of the E6 branch that holds prototypes/honest-firefox",
    )
    parser.add_argument(
        "--pref", action="append", nargs=2, metavar=("NAME", "JSON"), default=[]
    )
    parser.add_argument(
        "--network",
        action="store_true",
        help="let Firefox reach its CDM update service",
    )
    parser.add_argument("--launches", type=int, default=1)
    parser.add_argument("--label", required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    arguments.work.mkdir(parents=True, exist_ok=True)
    arguments.out.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="eme-", dir=arguments.work.resolve()))
    profile = root / "profile"
    timeout = PAGE_BUDGET_MS / 1000 + 45
    try:
        honest = None
        env: dict[str, str] = {}
        if arguments.engine == "firefox":
            honest = load_e6(arguments.e6.resolve())
            env, prefs = identity(2.0)
            prefs = {
                **prefs,
                **FAKE_MEDIA_PREFS,
                **(NETWORK_PREFS if arguments.network else {}),
            }
            prefs.update({name: json.loads(value) for name, value in arguments.pref})
            honest.create_profile(
                profile, driver_port=None, downloads=root / "dl", extra_prefs=prefs
            )
        for launch in range(1, arguments.launches + 1):
            run = f"{arguments.label}-l{launch}"
            if arguments.engine == "chromium":
                result = chromium_launch(
                    arguments.binary,
                    profile,
                    shlex.split(arguments.switches),
                    run,
                    timeout,
                )
            else:
                result = firefox_launch(
                    honest, arguments.app.resolve(), profile, env, run, timeout
                )
                result["gmp"] = gmp_state(profile)
            result.update(
                {
                    "engine": arguments.engine,
                    "label": arguments.label,
                    "launch": launch,
                    "network": arguments.network,
                }
            )
            path = arguments.out / f"{run}.json"
            path.write_text(json.dumps(result, indent=1) + "\n")
            report = result["report"] or {}
            print(
                json.dumps(
                    {
                        "run": run,
                        "path": str(path),
                        "elapsedMs": report.get("elapsedMs"),
                        "wall": result["wallSeconds"],
                    }
                ),
                flush=True,
            )
    finally:
        shutil.rmtree(root, ignore_errors=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
