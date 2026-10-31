from __future__ import annotations

import argparse
import json
import statistics
import sys
from collections import Counter, defaultdict
from collections.abc import Iterable, Mapping, Sequence
from pathlib import Path
from typing import Any

BASELINE_NAME_READS = {"chromium": 1, "firefox": 0}
PRESS_TYPES = ("pointerdown", "mousedown")
LATENCY_TYPES = ("pointermove", "pointerdown", "keydown", "wheel")
STATIC_KEYS = (
    "webdriver",
    "userAgent",
    "platform",
    "plugins",
    "chromeKeys",
    "notificationPermission",
    "permissions",
    "screen",
    "window",
    "media",
    "hasFocus",
    "visibilityState",
    "historyLength",
    "referrer",
    "navigationType",
    "navigationActivation",
    "devicesBefore",
    "stackFormat",
    "errorKeys",
    "nativeToString",
    "workerWebdriver",
    "navigationEntry",
    "chromeWorkers",
    "popupWithoutGesture",
    "historyFlood",
    "voices",
    "webgl",
)
SEC_FETCH = ("sec-fetch-site", "sec-fetch-mode", "sec-fetch-user", "sec-fetch-dest")


def phase_bounds(result: Mapping[str, Any]) -> list[tuple[str, float]]:
    origin = result.get("timeOrigin")
    phases = result.get("phases") or {}
    if not origin:
        return []
    return sorted(
        ((name, at * 1000 - origin) for name, at in phases.items()),
        key=lambda item: item[1],
    )


def phase_of(at: float, bounds: Sequence[tuple[str, float]]) -> str:
    current = "load"
    for name, start in bounds:
        if at >= start:
            current = name
    return current


def inspector_by_phase(result: Mapping[str, Any]) -> dict[str, dict[str, list[int]]]:
    bounds = phase_bounds(result)
    table: dict[str, dict[str, list[int]]] = defaultdict(lambda: defaultdict(list))
    for hit in (result.get("dynamic") or {}).get("inspectorHits", []):
        table[phase_of(hit["at"], bounds)][hit["kind"]].append(hit.get("count", 1))
    return {phase: dict(kinds) for phase, kinds in table.items()}


def inspector_signature(result: Mapping[str, Any]) -> list[str]:
    baseline = BASELINE_NAME_READS.get(result.get("engine", ""), 0)
    signals = []
    for phase, kinds in inspector_by_phase(result).items():
        for kind, counts in kinds.items():
            if kind == "inherited-name-getter" and max(counts) <= baseline:
                continue
            signals.append(f"{phase}:{kind}x{max(counts)}")
    return sorted(signals)


def stack_leaks(result: Mapping[str, Any]) -> dict[str, Any]:
    dynamic = result.get("dynamic") or {}
    frames = Counter(
        frame
        for hit in dynamic.get("stackHits", [])
        for frame in hit.get("foreign", [])[:1]
    )
    return {
        "count": dynamic.get("stackHitCount", 0),
        "frames": [frame for frame, _ in frames.most_common(5)],
    }


def added_globals(
    result: Mapping[str, Any], baseline: Mapping[str, Any] | None = None
) -> list[str]:
    dynamic = result.get("dynamic") or {}
    added = set(dynamic.get("addedGlobals", []))
    if baseline is not None:
        known = set((baseline.get("static") or {}).get("initialGlobals", []))
        initial = set((result.get("static") or {}).get("initialGlobals", []))
        added |= initial - known
    return sorted(added)


def latency(events: Iterable[Mapping[str, Any]], kind: str) -> dict[str, float] | None:
    values = [
        e["handlerNow"] - e["t"]
        for e in events
        if e.get("type") == kind and e.get("trusted")
    ]
    if not values:
        return None
    return {
        "n": len(values),
        "median": round(statistics.median(values), 2),
        "max": round(max(values), 2),
    }


def pointer_summary(result: Mapping[str, Any]) -> dict[str, Any]:
    events = (result.get("dynamic") or {}).get("events", [])
    trusted = [e for e in events if e.get("trusted")]
    presses = [e for e in trusted if e.get("type") in PRESS_TYPES]
    moves = [e for e in trusted if e.get("type") == "pointermove"]
    return {
        "types": dict(Counter(e["type"] for e in events)),
        "untrusted": sorted({e["type"] for e in events if not e.get("trusted")}),
        "pressButtons": sorted({e.get("buttons") for e in presses}, key=str),
        "pressPressure": sorted(
            {e.get("pressure") for e in presses if e.get("type") == "pointerdown"},
            key=str,
        ),
        "screenMinusClient": sorted(
            {
                (e["screenX"] - e["clientX"], e["screenY"] - e["clientY"])
                for e in presses
            }
        ),
        "moveWithMovement": sum(
            1 for e in moves if e.get("movementX") or e.get("movementY")
        ),
        "moves": len(moves),
        "coalescedMax": max((e.get("coalesced") or 0 for e in moves), default=0),
        "sourceCapabilities": sorted(
            {json.dumps(e.get("sourceCapabilities")) for e in presses}
        ),
        "latency": {kind: latency(events, kind) for kind in LATENCY_TYPES},
    }


def sec_fetch(result: Mapping[str, Any]) -> list[dict[str, str]]:
    out = []
    for request in result.get("requests", []):
        headers = {name.lower(): value for name, value in request["headers"]}
        out.append(
            {
                "path": request["path"].split("?", 1)[0],
                **{k: headers.get(k, "-") for k in SEC_FETCH},
            }
        )
    return out


def flatten(value: Any, prefix: str = "") -> dict[str, Any]:
    if isinstance(value, Mapping):
        out: dict[str, Any] = {}
        for key, item in value.items():
            out.update(flatten(item, f"{prefix}.{key}" if prefix else str(key)))
        return out
    return {prefix: value}


def static_diff(
    left: Mapping[str, Any], right: Mapping[str, Any], keys: Sequence[str] = STATIC_KEYS
) -> dict[str, tuple[Any, Any]]:
    a = flatten({k: (left.get("static") or {}).get(k) for k in keys})
    b = flatten({k: (right.get("static") or {}).get(k) for k in keys})
    return {
        key: (a.get(key), b.get(key))
        for key in sorted(a.keys() | b.keys())
        if a.get(key) != b.get(key)
    }


def summarise(
    result: Mapping[str, Any], baseline: Mapping[str, Any] | None = None
) -> dict[str, Any]:
    static = result.get("static") or {}
    return {
        "label": result.get("label"),
        "scenario": result.get("scenario"),
        "error": result.get("error"),
        "webdriver": static.get("webdriver"),
        "inspector": inspector_signature(result),
        "stack": stack_leaks(result),
        "globals": added_globals(result, baseline),
        "documentAttrs": (result.get("dynamic") or {}).get("documentAttrs", []),
        "debuggerPauses": len((result.get("dynamic") or {}).get("debuggerPauses", [])),
        "pointer": pointer_summary(result),
        "secFetch": sec_fetch(result),
        "hasFocus": [
            static.get("hasFocus"),
            (result.get("dynamic") or {}).get("hasFocus"),
        ],
        "historyLength": static.get("historyLength"),
        "staticVsBaseline": static_diff(baseline, result)
        if baseline is not None
        else {},
    }


def load(directory: Path) -> dict[tuple[str, str], dict[str, Any]]:
    results = {}
    for path in sorted(directory.glob("*.json")):
        data = json.loads(path.read_text())
        if "scenario" in data and "label" in data:
            results[(data["label"], data["scenario"])] = data
    return results


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.engine_gaps.analysis")
    parser.add_argument("results", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    results = load(arguments.results)
    summaries = []
    for (label, scenario), result in results.items():
        summaries.append(
            summarise(
                result,
                results.get((label, "undriven")) if scenario != "undriven" else None,
            )
        )
    arguments.out.write_text(json.dumps(summaries, indent=1, default=list) + "\n")
    print(json.dumps({"summaries": len(summaries), "out": str(arguments.out)}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
