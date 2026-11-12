from __future__ import annotations

import json
import re
from collections.abc import Iterator, Mapping, Sequence
from pathlib import Path
from typing import Any, Final

SUMMARY_KEYS: Final = frozenset({"p50", "p95", "max", "n"})
SKIPPED: Final = frozenset({"records"})
PHONE_FIRST: Final = ("fold-cover", "desktop", "pixel7", "fold-open", "tablet")
NETWORK_ORDER: Final = ("wifi", "mobile", "horrible")
HEADLINE: Final = (
    "A_connect.to_connected_ms",
    "A_connect.to_first_frame_ms",
    "A_connect.failures",
    "B_video.glass_to_glass_ms",
    "B_video.presented_fps",
    "B_video.decoded_fps",
    "B_video.helper_units_in_fps",
    "B_video.received_kbps",
    "B_video.stalls_over_100ms",
    "B_video.freezes",
    "C.far.to_photon_ms",
    "C.near.to_photon_ms",
    "C.far.glide_ms",
    "C.near.glide_ms",
    "C.far.settle_ms",
    "C.far.press_ms",
    "C.far.transit_ms",
    "C.far.mousedown_to_page_mousedown_ms",
    "C.near.mousedown_to_page_mousedown_ms",
    "C.far.mouseup_to_page_click_ms",
    "C.far.click_to_photon_ms",
    "C.near.click_to_photon_ms",
    "C.mapping_error_px",
    "C.wrong_target",
    "D_pans.drags.viewer_touchmove_hz",
    "D_pans.drags.pan_start_ms",
    "D_pans.drags.tracking_lag_ms",
    "D_pans.drags.presented_fps",
    "D_pans.drags.helper_units_in_fps",
    "D_pans.drags.longest_gap_ms",
    "D_pans.drags.scroll_ratio",
    "D_pans.drags.settle_after_lift_ms",
    "D_pans.drags.message_delay_ms",
    "D_pans.flings.fling_distance_px",
    "D_pans.flings.fling_settle_ms",
    "D_wheel.trackpad.viewer_wheel_hz",
    "D_wheel.trackpad.scroll_start_ms",
    "D_wheel.trackpad.tracking_lag_ms",
    "D_wheel.trackpad.presented_fps",
    "D_wheel.trackpad.helper_units_in_fps",
    "D_wheel.trackpad.settle_after_last_wheel_ms",
    "D_wheel.trackpad.message_delay_ms",
    "D_wheel.notched.scroll_start_ms",
    "D_wheel.notched.settle_after_last_wheel_ms",
    "E_pointer_tracking.delay_ms",
    "E_pointer_tracking.first_quarter_p50_ms",
    "E_pointer_tracking.last_quarter_p50_ms",
    "mouse_drag.press_delay_ms",
    "mouse_drag.move_delay_ms",
    "mouse_drag.release_delay_ms",
    "E_input_channel.buffered_amount_bytes",
    "F_typing.key_to_photon_ms",
    "F_typing.key_to_page_input_ms",
    "F_typing.reached_photon",
    "G_sharpness.pan_end_to_still_drawn_ms",
    "G_sharpness.still_bytes",
    "H_precision.viewer_css_px_per_page_px",
    "H_precision.text_16px_on_viewer_mm",
)
TARGET_HIT: Final = re.compile(r"^H_precision\.targets\.[a-z0-9]+\.hit_rate$")


def flatten(value: Any, prefix: str = "") -> Iterator[tuple[str, Any]]:
    if isinstance(value, Mapping):
        if SUMMARY_KEYS <= set(value):
            yield prefix, value
            return
        for key, item in value.items():
            if key in SKIPPED:
                continue
            yield from flatten(item, f"{prefix}.{key}" if prefix else str(key))
    elif (
        isinstance(value, (int, float, str, bool))
        or value is None
        or isinstance(value, list)
        and all(isinstance(item, (int, float)) for item in value)
    ):
        yield prefix, value


def unified(metrics: Mapping[str, Any]) -> dict[str, Any]:
    return {
        re.sub(r"^C_(taps|clicks)\.", "C.", key): value
        for key, value in flatten(metrics)
    }


def cell(value: Any) -> str:
    if isinstance(value, Mapping) and SUMMARY_KEYS <= set(value):
        if not value["n"]:
            return "n=0"
        return f"{value['p50']} / {value['p95']} / {value['max']} (n={value['n']})"
    if isinstance(value, float):
        return f"{value:.3g}"
    return str(value)


def short(value: Any) -> str:
    if value is None:
        return ""
    if isinstance(value, Mapping) and SUMMARY_KEYS <= set(value):
        if not value["n"]:
            return "n=0"
        return f"{value['p50']} / {value['p95']} (n={value['n']})"
    return cell(value)


def state_of(meta: Mapping[str, Any]) -> str:
    state = str(meta.get("load", {}).get("state", "unknown"))
    if meta.get("sanity_flagged"):
        state += ", harness flagged"
    if meta.get("error"):
        state += ", error"
    return state


def run_line(
    device: str, network: str, scenario_set: str, result: Mapping[str, Any]
) -> str:
    meta = result.get("meta", {})
    return (
        f"{device} {network} {scenario_set}: {state_of(meta)}; worst 1-minute load "
        f"{meta.get('load', {}).get('worst_1min')}"
    )


def sanity_lines(sanity: Mapping[str, Any]) -> list[str]:
    if not sanity:
        return []
    lines = []
    for name, key in (("viewer page", "viewer_raf"), ("fixture page", "fixture_raf")):
        rate = sanity[key]
        lines.append(
            f"- {name} rAF {cell(rate['hz'])} Hz, p05 {rate.get('p05_hz')} Hz, "
            f"{rate['below_floor_share']} of half-second windows below {sanity['floor_hz']} Hz"
        )
    for kind, rate in sanity.get("driver", {}).items():
        lines.append(
            f"- driver {kind}: requested {rate['requested_hz']} Hz, achieved {cell(rate['achieved_hz'])} Hz"
        )
    lines += [f"- harness flag: {reason}" for reason in sanity.get("reasons", [])]
    return lines


def render_run(result: Mapping[str, Any]) -> str:
    meta = result.get("meta", {})
    load = meta.get("load", {})
    lines = [
        f"# {meta.get('device', {}).get('name')} under {meta.get('network', {}).get('name')} ({meta.get('set')})",
        "",
        f"- state: {state_of(meta)}; worst 1-minute load {load.get('worst_1min')}",
        f"- load gate before the run: {meta.get('load_gate')}",
        f"- git {meta.get('git_head')}, Chrome {meta.get('chrome_version')}, headless {meta.get('headless')}",
        f"- tab viewport {meta.get('tab', {}).get('inner')} at DPR {meta.get('tab', {}).get('device_pixel_ratio')}; stream frame {meta.get('stream_frame')}",
        f"- viewer CSS px per page px {meta.get('viewer_css_px_per_page_px')}; stage {meta.get('stage')}",
        f"- load average start {meta.get('load_average_start')} end {meta.get('load_average_end')}",
        f"- page clock resolution {meta.get('tab', {}).get('clock_resolution')}",
        f"- {meta.get('signalling')}",
        f"- error: {'none' if not meta.get('error') else meta['error'].splitlines()[-1]}",
    ]
    lines += [f"- load: {reason}" for reason in load.get("reasons", [])]
    lines += sanity_lines(result.get("sanity", {}))
    lines += [
        f"- {entry['name']}: load {entry.get('load_start')} → {entry.get('load_end')}"
        for entry in load.get("per_scenario", [])
    ]
    lines += [f"- note: {note}" for note in meta.get("notes", []) or []]
    lines += ["", "| metric | p50 / p95 / max (n) or value |", "|---|---|"]
    for section in ("in_run_check", "metrics"):
        for key, value in flatten(result.get(section, {}), section):
            lines.append(f"| {key} | {cell(value)} |")
    for trial in result.get("metrics", {}).get("R_trials", []):
        lines += [
            "",
            f"## {trial['scenario']} {trial['variant']}",
            "",
            "```",
            json.dumps(trial, indent=1),
            "```",
        ]
    return "\n".join(lines) + "\n"


def resolve(name: str, results: Path) -> Path:
    path = Path(name)
    return path if path.is_dir() else results / name


def load_label(directory: Path) -> dict[tuple[str, str, str], dict[str, Any]]:
    found: dict[tuple[str, str, str], dict[str, Any]] = {}
    for path in sorted(directory.glob("*/result.json")):
        result = json.loads(path.read_text())
        meta = result.get("meta", {})
        key = (
            meta.get("device", {}).get("name", "?"),
            meta.get("network", {}).get("name", "?"),
            meta.get("set", "?"),
        )
        found[key] = result
    return found


def _order(key: tuple[str, str, str]) -> tuple[int, int, str]:
    device, network, scenario_set = key
    return (
        PHONE_FIRST.index(device) if device in PHONE_FIRST else 99,
        NETWORK_ORDER.index(network) if network in NETWORK_ORDER else 99,
        scenario_set,
    )


def render_label(directory: Path) -> str:
    runs = load_label(directory)
    lines = [f"# {directory.name}", ""]
    for key, result in sorted(runs.items(), key=lambda item: _order(item[0])):
        lines.append(f"- {run_line(*key, result)}")
    return "\n".join(lines) + "\n"


def p50(value: Any) -> float | None:
    if isinstance(value, Mapping) and SUMMARY_KEYS <= set(value):
        return value.get("p50")
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return float(value)
    return None


def noise_of(directory: Path) -> dict[tuple[str, str, str, str], float]:
    repeat = directory.parent / f"{directory.name}-repeat"
    if not repeat.is_dir():
        return {}
    first, second = load_label(directory), load_label(repeat)
    noise: dict[tuple[str, str, str, str], float] = {}
    for key in first.keys() & second.keys():
        a = unified(first[key].get("metrics", {}))
        b = unified(second[key].get("metrics", {}))
        for metric in a.keys() & b.keys():
            x, y = p50(a[metric]), p50(b[metric])
            if x is not None and y is not None:
                noise[(*key, metric)] = abs(x - y)
    return noise


def headline(metric: str) -> bool:
    return metric in HEADLINE or bool(TARGET_HIT.match(metric))


def ordered_metrics(runs: Sequence[Mapping[str, Any]], every: bool) -> list[str]:
    seen: list[str] = []
    for result in runs:
        for metric, value in unified(result.get("metrics", {})).items():
            if (
                metric not in seen
                and p50(value) is not None
                and (every or headline(metric))
            ):
                seen.append(metric)
    if every:
        return seen
    rank = {name: index for index, name in enumerate(HEADLINE)}
    return sorted(seen, key=lambda name: (rank.get(name, len(HEADLINE)), name))


def _row(name: str, values: Sequence[str]) -> str:
    return f"| {name} | " + " | ".join(values) + " |"


def header_rows(results: Sequence[Mapping[str, Any]]) -> list[str]:
    metas = [result.get("meta", {}) for result in results]
    sanities = [result.get("sanity", {}) for result in results]

    def raf(sanity: Mapping[str, Any], key: str) -> str:
        rate = sanity.get(key, {})
        return f"{rate.get('hz', {}).get('p50')} / {rate.get('p05_hz')}"

    def drivers(sanity: Mapping[str, Any]) -> str:
        return ", ".join(
            f"{kind} {rate['achieved_hz']['p50']}/{rate['requested_hz']}"
            for kind, rate in sanity.get("driver", {}).items()
        )

    return [
        _row("load state", [state_of(meta) for meta in metas]),
        _row(
            "worst 1-minute load",
            [str(meta.get("load", {}).get("worst_1min")) for meta in metas],
        ),
        _row(
            "tab viewport @DPR",
            [
                f"{meta.get('tab', {}).get('inner')} @{meta.get('tab', {}).get('device_pixel_ratio')}"
                for meta in metas
            ],
        ),
        _row("stream frame", [str(meta.get("stream_frame")) for meta in metas]),
        _row(
            "viewer rAF p50 / p05 Hz",
            [raf(sanity, "viewer_raf") for sanity in sanities],
        ),
        _row(
            "fixture rAF p50 / p05 Hz",
            [raf(sanity, "fixture_raf") for sanity in sanities],
        ),
        _row(
            "driver achieved / requested Hz", [drivers(sanity) for sanity in sanities]
        ),
    ]


def render_tables(directory: Path, every: bool = False) -> str:
    runs = load_label(directory)
    noise = noise_of(directory)
    lines = [
        f"# {directory.name}",
        "",
        (
            "Cells: p50 / p95 (n). `±x` is the p50 difference from the run under the same label with `-repeat`. "
            "A run is `quiet` only when the load gate passed before it and before every scenario; `harness flagged` "
            "means the driver or a page could not hold its own rate."
        ),
        "",
    ]
    sets = [key for key in runs if key[2] != "recovery"]
    for network in [n for n in NETWORK_ORDER if any(key[1] == n for key in sets)]:
        keys = sorted((key for key in sets if key[1] == network), key=_order)
        results = [runs[key] for key in keys]
        lines += [
            f"## {network}",
            "",
            _row("metric", [f"{key[0]} ({key[2]})" for key in keys]),
            "|---|" + "---|" * len(keys),
            *header_rows(results),
        ]
        flats = [unified(result.get("metrics", {})) for result in results]
        for metric in ordered_metrics(results, every):
            cells = []
            for key, flat in zip(keys, flats, strict=True):
                text = short(flat.get(metric))
                band = noise.get((*key, metric))
                if text and band is not None:
                    text += f" ±{band:.3g}"
                cells.append(text)
            lines.append(_row(metric, cells))
        lines.append("")
    lines += render_recovery(runs)
    return "\n".join(lines)


def trial_cell(trial: Mapping[str, Any]) -> str:
    if trial["scenario"] == "R4_replace":
        return (
            f"replaced page: “{trial['first_status_after_watch']}”, {trial['websocket_requests_during_watch']} reconnects; "
            f"newer viewer working after 30 s: {trial['second_still_working_after_watch']}; "
            f"replaced page reload to frame {trial['first_reload_to_new_frame_ms']} ms"
        )
    if trial["recovered_without_reload"]:
        return f"recovered: frame {trial['first_new_frame_ms']} ms, input {trial['first_input_at_page_ms']} ms"
    last = trial["status_sequence"][-1][1] if trial["status_sequence"] else ""
    inputs = trial.get("helper_to_broker", {}).get("inputs_after_restore")
    return (
        f"needed reload (last status “{last}”); helper→broker inputs after restore {inputs}; "
        f"reload to working {trial.get('reload_to_working_ms')} ms"
    )


def render_recovery(
    runs: Mapping[tuple[str, str, str], Mapping[str, Any]],
) -> list[str]:
    keys = sorted((key for key in runs if key[2] == "recovery"), key=_order)
    if not keys:
        return []
    lines = [
        "## recovery",
        "",
        _row("trial", [f"{key[0]} / {key[1]}" for key in keys]),
        "|---|" + "---|" * len(keys),
        _row("load state", [state_of(runs[key].get("meta", {})) for key in keys]),
        _row(
            "worst 1-minute load",
            [
                str(runs[key].get("meta", {}).get("load", {}).get("worst_1min"))
                for key in keys
            ],
        ),
    ]
    names: list[str] = []
    for key in keys:
        for trial in runs[key].get("metrics", {}).get("R_trials", []):
            name = f"{trial['scenario']} {trial['variant']}"
            if name not in names:
                names.append(name)
    for name in names:
        cells = []
        for key in keys:
            found = [
                trial
                for trial in runs[key].get("metrics", {}).get("R_trials", [])
                if f"{trial['scenario']} {trial['variant']}" == name
            ]
            cells.append(trial_cell(found[0]) if found else "")
        lines.append(_row(name, cells))
    lines.append("")
    return lines


def render_compare(before: Path, after: Path) -> str:
    old, new = load_label(before), load_label(after)
    noise = noise_of(before)
    shared = [
        key
        for key in sorted(old.keys() & new.keys(), key=_order)
        if key[2] != "recovery"
    ]
    lines = [
        f"# {before.name} → {after.name}",
        "",
        "Cells: before p50 → after p50 (Δ). `~` marks a change within twice the run-to-run noise measured for the before label.",
        "",
    ]
    unfit = [
        f"{side} {key[0]} / {key[1]} / {key[2]}: {state_of(results[key].get('meta', {}))}"
        for side, results in (("before", old), ("after", new))
        for key in shared
        if not results[key].get("meta", {}).get("comparable")
    ]
    if unfit:
        lines += [
            "**Warning: these runs were loaded, flagged or failed, so their numbers are not comparable:**",
            "",
            *[f"- {entry}" for entry in unfit],
            "",
        ]
    for network in [n for n in NETWORK_ORDER if any(key[1] == n for key in shared)]:
        keys = [key for key in shared if key[1] == network]
        lines += [
            f"## {network}",
            "",
            _row("metric", [f"{key[0]} ({key[2]})" for key in keys]),
            "|---|" + "---|" * len(keys),
            _row(
                "load state",
                [
                    f"{state_of(old[key]['meta'])} → {state_of(new[key]['meta'])}"
                    for key in keys
                ],
            ),
            _row(
                "worst 1-minute load",
                [
                    f"{old[key]['meta'].get('load', {}).get('worst_1min')} → {new[key]['meta'].get('load', {}).get('worst_1min')}"
                    for key in keys
                ],
            ),
        ]
        olds = [unified(old[key].get("metrics", {})) for key in keys]
        news = [unified(new[key].get("metrics", {})) for key in keys]
        for metric in ordered_metrics([old[key] for key in keys], every=True):
            cells = []
            for key, a_flat, b_flat in zip(keys, olds, news, strict=True):
                a, b = p50(a_flat.get(metric)), p50(b_flat.get(metric))
                if a is None or b is None:
                    cells.append("")
                    continue
                delta = b - a
                band = noise.get((*key, metric))
                flag = "~" if band is not None and abs(delta) <= 2 * band else ""
                cells.append(f"{a:.4g} → {b:.4g} ({delta:+.3g}){flag}")
            if any(cells):
                lines.append(_row(metric, cells))
        lines.append("")
    return "\n".join(lines)


def render_selfcheck(checks: list[Mapping[str, Any]]) -> str:
    lines = [
        "| profile | RTT median (expected) | loss (expected) | down kbit/s (expected) | up kbit/s (expected) | max one-way down/up ms (bound) | pass |",
        "|---|---|---|---|---|---|---|",
    ]
    for check in checks:
        rates = {rate["direction"]: rate for rate in check["rates"]}
        down, up = rates["down"], rates["up"]
        lines.append(
            f"| {check['profile']['name']} | {check['rtt']['median_ms']:.1f} ({check['rtt']['expected_ms']:.0f}) "
            f"| {check['loss']['measured']:.4f} ({check['loss']['expected']:.4f}) "
            f"| {down['measured_kbps']:.0f} ({down['expected_kbps']:.0f}) | {up['measured_kbps']:.0f} ({up['expected_kbps']:.0f}) "
            f"| {down['max_one_way_ms']:.0f}/{up['max_one_way_ms']:.0f} ({down['one_way_bound_ms']:.0f}/{up['one_way_bound_ms']:.0f}) | {check['pass']} |"
        )
    return "\n".join(lines)
