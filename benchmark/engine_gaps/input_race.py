from __future__ import annotations

import argparse
import asyncio
import json
import shutil
import sys
import tempfile
import time
import zipfile
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from benchmark.engine_gaps.firefox import FAKE_MEDIA_PREFS, WINDOW, identity, load_e6
from benchmark.engine_gaps.plan import TARGET
from benchmark.engine_gaps.server import FixtureSite

JOURNAL_SOURCE = Path(__file__).resolve().parent / "diag"
PLACEMENT = {"left": 44, "top": 76}
ATTEMPTS = 5
CLICK = [
    {"type": "move", "x": TARGET[0] - 40, "y": TARGET[1] - 20, "delayMs": 16},
    {"type": "move", "x": TARGET[0], "y": TARGET[1], "delayMs": 16},
    {"type": "down", "x": TARGET[0], "y": TARGET[1], "delayMs": 30},
    {"type": "up", "x": TARGET[0], "y": TARGET[1]},
]


def modal_windows(journal: list[dict[str, Any]]) -> dict[int, set[str]]:
    found: dict[int, set[str]] = {}
    for entry in journal:
        if entry.get("kind") != "snapshot":
            continue
        for window in entry["windows"]:
            dialog = window.get("dialog")
            if dialog and dialog.get("id"):
                found.setdefault(window["id"], set()).add(dialog["id"])
    return found


def driver_window(journal: list[dict[str, Any]]) -> int | None:
    browsers = [
        w["id"]
        for e in journal
        if e.get("kind") == "snapshot"
        for w in e["windows"]
        if w.get("type") == "navigator:browser"
    ]
    return max(browsers) if browsers else None


def classify(result: dict[str, Any]) -> str:
    if result.get("error"):
        return "error"
    journal = result.get("journal", [])
    covered = driver_window(journal) in modal_windows(journal)
    if result.get("arrived"):
        return "arrived-under-modal" if covered else "arrived"
    return "blocked-by-modal" if covered else "lost"


def build_journal_xpi(destination: Path) -> Path:
    with zipfile.ZipFile(destination, "w", zipfile.ZIP_DEFLATED) as archive:
        for path in sorted(JOURNAL_SOURCE.iterdir()):
            archive.write(path, path.name)
    return destination


def trusted_downs(report: dict[str, Any] | None) -> int:
    events = (report or {}).get("events", [])
    return sum(1 for e in events if e.get("type") == "pointerdown" and e.get("trusted"))


def trusted_moves(report: dict[str, Any] | None) -> int:
    events = (report or {}).get("events", [])
    return sum(1 for e in events if e.get("type") == "pointermove" and e.get("trusted"))


async def launch(
    honest: Any,
    app: Path,
    work: Path,
    run: str,
    placement: bool,
    prefs: dict[str, object],
    env: dict[str, str],
    xpi: Path,
    settle: float = 0.0,
    observe: bool = False,
) -> dict[str, Any]:
    root = Path(tempfile.mkdtemp(prefix="race-", dir=work))
    journal = root / "journal.json"
    result: dict[str, Any] = {"run": run, "placement": placement, "attempts": []}
    try:
        with FixtureSite() as site:
            sock = honest.DriverSocket()
            port = await sock.start()
            profile = honest.create_profile(
                root / "profile",
                driver_port=port,
                downloads=root / "dl",
                extra_prefs={**prefs, "e14journal.path": str(journal)},
                extra_xpis=[xpi],
            )
            firefox = honest.Firefox(
                app=app, profile=profile, env=env, log_path=root / "log.txt"
            )
            result["launchedAt"] = time.time()
            firefox.launch()
            try:
                await asyncio.wait_for(sock.connected.wait(), 90)
                result["connectedAt"] = time.time()
                where = PLACEMENT if placement else {}
                opened = await sock.call(
                    "open",
                    url=site.url("tells.html", run),
                    width=WINDOW[0],
                    height=WINDOW[1],
                    **where,
                )
                result["openedAt"] = time.time()
                tab = opened["tabId"]
                await asyncio.to_thread(site.wait_for, f"{run}-static", 30)
                if observe:
                    await sock.call("observe", tabId=tab)
                await asyncio.sleep(settle)
                for attempt in range(1, ATTEMPTS + 1):
                    before = site.latest(f"{run}-dynamic")
                    at = time.time()
                    await sock.call("activate", tabId=tab)
                    sent = await sock.call("mouse", tabId=tab, steps=CLICK)
                    await asyncio.sleep(1.2)
                    after = site.latest(f"{run}-dynamic")
                    result["attempts"].append(
                        {
                            "at": at,
                            "sent": sent,
                            "downs": trusted_downs(after) - trusted_downs(before),
                            "moves": trusted_moves(after) - trusted_moves(before),
                            "pageFocus": (after or {}).get("hasFocus"),
                            "geometry": (after or {}).get("geometry"),
                        }
                    )
                    if result["attempts"][-1]["downs"]:
                        break
                await asyncio.sleep(0.3)
            finally:
                firefox.stop()
                await sock.stop()
        result["firstAttempt"] = bool(
            result["attempts"] and result["attempts"][0]["downs"]
        )
        result["arrived"] = any(a["downs"] for a in result["attempts"])
        if journal.exists():
            result["journal"] = json.loads(journal.read_text())
        return result
    finally:
        shutil.rmtree(root, ignore_errors=True)


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.engine_gaps.input_race")
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument(
        "--e6",
        type=Path,
        required=True,
        help="checkout of the E6 branch that holds prototypes/honest-firefox",
    )
    parser.add_argument("--label", required=True)
    parser.add_argument("--launches", type=int, default=30)
    parser.add_argument("--placement", choices=("identity", "none"), default="identity")
    parser.add_argument("--apz", choices=("on", "off"), default="on")
    parser.add_argument("--settle", type=float, default=0.0)
    parser.add_argument("--observe", action="store_true")
    parser.add_argument(
        "--pref", action="append", nargs=2, metavar=("NAME", "JSON"), default=[]
    )
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    honest = load_e6(arguments.e6.resolve())
    work = arguments.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    arguments.out.mkdir(parents=True, exist_ok=True)
    env, prefs = identity(2.0)
    prefs = {
        **prefs,
        **FAKE_MEDIA_PREFS,
        "layers.async-pan-zoom.enabled": arguments.apz == "on",
    }
    prefs.update({name: json.loads(value) for name, value in arguments.pref})
    xpi = build_journal_xpi(work / "e14-journal.xpi")
    first = arrived = 0
    for index in range(1, arguments.launches + 1):
        run = f"{arguments.label}-{index:02d}"
        try:
            result = asyncio.run(
                launch(
                    honest,
                    arguments.app.resolve(),
                    work,
                    run,
                    arguments.placement == "identity",
                    prefs,
                    env,
                    xpi,
                    arguments.settle,
                    arguments.observe,
                )
            )
        except (RuntimeError, TimeoutError, OSError) as error:
            result = {
                "run": run,
                "error": repr(error),
                "firstAttempt": False,
                "arrived": False,
            }
        result.update(
            {
                "label": arguments.label,
                "apz": arguments.apz,
                "settle": arguments.settle,
                "observe": arguments.observe,
                "prefs": prefs,
            }
        )
        result["outcome"] = classify(result)
        (arguments.out / f"{run}.json").write_text(json.dumps(result, indent=1) + "\n")
        first += result["firstAttempt"]
        arrived += result["arrived"]
        print(
            json.dumps(
                {
                    "run": run,
                    "first": result["firstAttempt"],
                    "arrived": result["arrived"],
                    "attempts": len(result.get("attempts", [])),
                    "outcome": result["outcome"],
                    "error": result.get("error"),
                }
            ),
            flush=True,
        )
    print(
        json.dumps(
            {
                "label": arguments.label,
                "launches": arguments.launches,
                "firstAttempt": first,
                "arrived": arrived,
            }
        ),
        flush=True,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
