from __future__ import annotations

import contextlib
import gzip
import json
import os
import subprocess
import time
import traceback
from collections.abc import Callable, Mapping, Sequence
from dataclasses import asdict
from datetime import UTC, datetime
from itertools import pairwise
from pathlib import Path
from typing import Any, Final

from benchmark.viewbench import analysis, load, sanity, scenarios
from benchmark.viewbench.load import (
    DEFAULT_POLICY,
    LoadPolicy,
    load_average,
    wait_until_quiet,
)
from benchmark.viewbench.metrics import summary
from benchmark.viewbench.profiles import (
    DEFAULT_SEED,
    NETWORKS,
    DeviceProfile,
    NetworkProfile,
)
from benchmark.viewbench.stack import (
    REPOSITORY_ROOT,
    SHAPE_SIGNALLING,
    Stack,
    StackError,
    private_dir,
)
from benchmark.viewbench.viewer import Viewer, playwright_session

SETS: Final = ("short", "full")
FITTED: Final = "fitted"
SCALED: Final = "scaled"
SENDER_MARKS: Final = ("idle", "taps", "pans", "wheel")
SIGNALING_NOTE: Final = (
    "The HTTPS page and WebSocket signalling take each direction's delay, plus one round trip per new connection, but no jitter, loss or rate limit; UDP (ICE, RTP, SCTP) is fully shaped."
    if SHAPE_SIGNALLING
    else "The HTTPS page and WebSocket signalling are not shaped; only UDP (ICE, RTP, SCTP) is."
)


def git_head() -> str:
    with contextlib.suppress(Exception):
        return subprocess.run(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=REPOSITORY_ROOT,
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
    return "unknown"


def write_private(path: Path, text: str) -> None:
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(descriptor, "w") as handle:
        handle.write(text)


def write_raw(path: Path, raw: dict[str, Any]) -> None:
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(descriptor, "wb") as handle, gzip.open(handle, "wt") as compressed:
        json.dump(raw, compressed)


def shaper_series(run_dir: Path) -> list[dict[str, Any]]:
    path = run_dir / "shaper.jsonl"
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def datagram_series(run_dir: Path) -> list[dict[str, Any]]:
    path = run_dir / "datagrams.jsonl"
    if not path.exists():
        return []
    kept: list[dict[str, Any]] = []
    for line in path.read_text().splitlines():
        try:
            entry = json.loads(line)
        except ValueError:
            continue
        if entry.get("kind") != "rtcp":
            kept.append(entry)
    return kept


def bitrate_series(run_dir: Path) -> list[tuple[float, float]]:
    path = run_dir / "broker-messages.jsonl"
    if not path.exists():
        return []
    found: list[tuple[float, float]] = []
    for line in path.read_text().splitlines():
        try:
            entry = json.loads(line)
        except ValueError:
            continue
        if entry.get("type") == "bitrate":
            found.append((float(entry["t"]), float(entry["bitrate"])))
    return sorted(found)


def shaper_counts(run_dir: Path) -> dict[str, Any] | None:
    series = shaper_series(run_dir)
    return series[-1] if series else None


def annotate(meta: dict[str, Any], raw: dict[str, Any]) -> dict[str, Any]:
    scenario_entries = meta.get("scenarios") or []
    state, reasons = load.state_of(meta.get("load_gate"), scenario_entries)
    samples = [meta.get("load_average_start"), meta.get("load_average_end")]
    for entry in scenario_entries:
        samples += [entry.get("load_start"), entry.get("load_end")]
    meta["load"] = {
        "state": state,
        "reasons": reasons,
        "worst_1min": load.worst_one_minute(samples),
        "per_scenario": [
            {
                "name": entry["name"],
                "load_start": entry.get("load_start"),
                "load_end": entry.get("load_end"),
                "gate": entry.get("gate"),
            }
            for entry in scenario_entries
        ],
    }
    checked = sanity.check(raw["recording"], raw["page"])
    meta["sanity_flagged"] = checked["flagged"]
    meta["comparable"] = (
        state == "quiet" and not checked["flagged"] and not meta.get("error")
    )
    return checked


def in_run_check(
    network: NetworkProfile, timeline: analysis.Timeline, counts: dict[str, Any] | None
) -> dict[str, Any]:
    rtts = [
        s["pair"]["rtt"] * 1000
        for s in timeline.stats
        if s.get("pair") and s["pair"].get("rtt") is not None
    ]
    bitrates = []
    for a, b in pairwise(timeline.stats):
        if (
            a.get("pair")
            and b.get("pair")
            and b["t"] > a["t"]
            and a["pair"].get("received") is not None
        ):
            bitrates.append(
                (b["pair"]["received"] - a["pair"]["received"]) * 8 / (b["t"] - a["t"])
            )
    expected_rtt = network.down.delay_ms + network.up.delay_ms
    out: dict[str, Any] = {
        "chrome_rtt_ms": summary(rtts),
        "expected_rtt_ms": expected_rtt,
        "chrome_received_kbps_500ms": summary(bitrates),
        "down_ceiling_kbps": network.down.rate_kbps,
    }
    rtt_p50 = out["chrome_rtt_ms"]["p50"]
    out["rtt_pass"] = rtt_p50 is not None and abs(rtt_p50 - expected_rtt) <= max(
        5.0, 0.1 * expected_rtt
    )
    out["ceiling_pass"] = not bitrates or max(bitrates) <= network.down.rate_kbps * 1.1
    if counts is not None:
        for direction, link in (("down", network.down), ("up", network.up)):
            seen = counts[direction]
            packets = max(1, seen["packets"])
            out[f"{direction}_random_loss"] = round(seen["lost_at_random"] / packets, 4)
            out[f"{direction}_expected_loss"] = link.loss
            out[f"{direction}_queue_drops"] = seen["dropped_at_queue"]
            out[f"{direction}_blackholed"] = seen.get("blackholed", 0)
            out[f"{direction}_packets"] = seen["packets"]
    return out


Play = Callable[[scenarios.Session, str], None]
Analyse = Callable[[dict[str, Any], Path], dict[str, Any]]


def run_set(
    network: NetworkProfile,
    device: DeviceProfile,
    scenario_set: str,
    out_dir: Path,
    seed: int = DEFAULT_SEED,
    headed: bool = True,
    policy: LoadPolicy = DEFAULT_POLICY,
    no_fit: bool = False,
) -> dict[str, Any]:
    return run(
        network,
        device,
        scenario_set,
        out_dir,
        lambda session, link: run_scenarios(session, link, scenario_set),
        analyse_run,
        seed,
        headed,
        policy,
        no_fit,
    )


def view_of(no_fit: bool) -> str:
    return SCALED if no_fit else FITTED


def run(
    network: NetworkProfile,
    device: DeviceProfile,
    scenario_set: str,
    out_dir: Path,
    play: Play,
    analyser: Analyse,
    seed: int = DEFAULT_SEED,
    headed: bool = True,
    policy: LoadPolicy = DEFAULT_POLICY,
    no_fit: bool = False,
) -> dict[str, Any]:
    run_dir = private_dir(out_dir)
    gate = wait_until_quiet(policy.run_gate) if policy.run_gate else None
    meta: dict[str, Any] = {
        "network": network.helper_json(seed),
        "device": asdict(device),
        "set": scenario_set,
        "view": view_of(no_fit),
        "seed": seed,
        "git_head": git_head(),
        "started": datetime.now(UTC).isoformat(),
        "load_average_start": load_average(),
        "signalling": SIGNALING_NOTE,
        "headless": not headed,
        "load_gate": gate.as_json() if gate else None,
    }
    stack = Stack(network, run_dir, seed)
    raw: dict[str, Any] = {}
    session: scenarios.Session | None = None
    viewer: Viewer | None = None
    error: str | None = None
    try:
        stack.start()
        stack.open_fixture()
        layout = stack.fixture.log.latest("layout")
        assert layout is not None
        strips = layout["strips"]
        assert isinstance(strips, dict)
        link = stack.hand_off()
        assert stack.serving is not None
        with playwright_session() as playwright:
            viewer = Viewer(
                playwright,
                device,
                stack.serving.host,
                stack.serving.https_port,
                strips,
                headed,
                no_fit,
            )
            meta["chrome_version"] = viewer.browser.version
            session = scenarios.Session(
                stack,
                viewer,
                dict(layout),
                scenarios.Pace.of(network.name),
                scenario_gate=policy.scenario_gate,
            )
            try:
                play(session, link)
            except Exception:  # noqa: BLE001
                error = traceback.format_exc(limit=6)
            finally:
                viewer.drain()
                geometry = viewer.geometry()
                meta["geometry_at_end"] = (
                    asdict(geometry) if geometry is not None else None
                )
                with contextlib.suppress(Exception):
                    meta["stage_at_end"] = asdict(viewer.stage())
                    meta["viewer_css_px_per_page_px_at_end"] = (
                        viewer.viewer_px_per_page_px()
                    )
                    meta["viewer_viewport"] = viewer.page.evaluate(
                        "[innerWidth, innerHeight, devicePixelRatio]"
                    )
                try:
                    meta["handoff_result"] = stack.take_back()
                except StackError as taken_back_error:
                    meta["handoff_result"] = {"error": str(taken_back_error)}
                viewer.close()
    except Exception:  # noqa: BLE001
        error = traceback.format_exc(limit=6)
    finally:
        stack.stop()
    meta["ended"] = datetime.now(UTC).isoformat()
    meta["load_average_end"] = load_average()
    meta["error"] = error
    if session is not None:
        meta["notes"] = session.notes
        meta["scenarios"] = session.scenarios
        raw = {
            "meta": meta,
            "layout": session.layout,
            "initial_layout": session.initial_layout,
            "fit": session.fit,
            "recording": session.viewer.recording.data,
            "offsets": session.viewer.recording.offsets,
            "page": stack.fixture.log.entries(),
            "navigations": session.navigations,
            "marks": {k: v for k, v in session.marks.items() if not k.startswith("_")},
        }
        write_raw(run_dir / "raw.json.gz", raw)
        result = analyser(raw, run_dir)
    else:
        result = {"meta": meta, "metrics": {}}
    write_private(run_dir / "result.json", json.dumps(result, indent=1, default=str))
    return result


def run_scenarios(session: scenarios.Session, link: str, scenario_set: str) -> None:
    touch = session.viewer.device.touch
    steps: list[tuple[str, Callable[[], None]]] = [
        ("connect", lambda: scenarios.connect(session, link)),
        ("idle", lambda: scenarios.idle(session)),
        ("taps" if touch else "clicks", lambda: scenarios.tap_targets(session)),
    ]
    if scenario_set == "full":
        steps.append(("typing", lambda: scenarios.typing(session)))
        if not touch:
            steps.append(
                ("pointer_tracking", lambda: scenarios.pointer_tracking(session))
            )
            steps.append(("mouse_drag", lambda: scenarios.mouse_drag(session)))
    if touch:
        steps.append(("pans", lambda: scenarios.pans(session)))
    else:
        steps.append(("wheel", lambda: scenarios.wheel_scroll(session)))
    if scenario_set == "full":
        steps.append(("sharpness", lambda: scenarios.sharpness(session)))
    for name, step in steps:
        with session.scenario(name):
            step()


def analyse_run(raw: dict[str, Any], run_dir: Path) -> dict[str, Any]:
    return analyse(
        raw, shaper_series(run_dir), datagram_series(run_dir), bitrate_series(run_dir)
    )


def clock_offsets(raw: dict[str, Any]) -> dict[str, float]:
    viewer = sorted(o for _, o in raw["offsets"])
    return {
        "page": float(raw["layout"]["clock"]["date_minus_epoch_ms"]),
        "viewer": viewer[len(viewer) // 2] if viewer else 0.0,
        "viewer_drift": viewer[-1] - viewer[0] if viewer else 0.0,
    }


def timeline_of(raw: dict[str, Any]) -> analysis.Timeline:
    return analysis.Timeline.build(
        raw["recording"],
        analysis.drifting_offset(raw["offsets"]),
        raw["page"],
        clock_offsets(raw)["page"],
    )


def tab_meta(meta: dict[str, Any], layout: dict[str, Any]) -> None:
    meta["tab"] = {
        "inner": layout.get("inner"),
        "screen": layout.get("screen"),
        "device_pixel_ratio": layout.get("device_pixel_ratio"),
        "clock_resolution": layout.get("clock"),
        "user_agent": layout.get("user_agent"),
    }


def fit_meta(meta: dict[str, Any], raw: Mapping[str, Any]) -> None:
    fit = raw.get("fit")
    meta.setdefault("view", "unrecorded")
    if not fit:
        meta["fit"] = None
        return
    view = fit.get("view") or {}
    meta["fit"] = {
        key: fit.get(key)
        for key in (
            "fit_enabled",
            "settled",
            "waited_ms",
            "resized",
            "viewer_area",
            "area_reports",
            "window_before",
            "window_after",
            "tab_before",
            "tab_after",
            "stream_frame",
            "frame_shown",
            "layout_problems",
        )
    }
    meta["geometry"] = view.get("geometry")
    meta["stage"] = view.get("stage")
    meta["usable_area"] = view.get("usable")
    with contextlib.suppress(KeyError, TypeError, ZeroDivisionError):
        meta["viewer_css_px_per_page_px"] = analysis.viewer_per_page(view)


def fit_layout(raw: Mapping[str, Any]) -> dict[str, Any]:
    fit = raw.get("fit") or {}
    return dict(fit.get("layout") or raw["layout"])


def fitted_size(raw: Mapping[str, Any]) -> tuple[int, int] | None:
    frame = (raw.get("fit") or {}).get("stream_frame")
    if not isinstance(frame, Mapping):
        return None
    return int(frame["width"]), int(frame["height"])


def analyse(
    raw: dict[str, Any],
    series: list[dict[str, Any]],
    datagrams: Sequence[Mapping[str, Any]] = (),
    bitrates: Sequence[tuple[float, float]] = (),
) -> dict[str, Any]:
    counts = series[-1] if series else None
    meta = raw["meta"]
    fit_meta(meta, raw)
    layout = fit_layout(raw)
    timeline = timeline_of(raw)
    marks = raw["marks"]
    touch = bool(meta["device"]["touch"])
    network = NETWORKS[meta["network"]["name"]]
    metrics: dict[str, Any] = {}
    end = timeline.frames[-1].shown if timeline.frames else time.time() * 1000
    if raw["navigations"]:
        connected_until = marks.get("idle", [{"start": end}])[0]["start"]
        metrics["A_connect"] = analysis.connect(
            timeline, raw["navigations"], connected_until
        )
        metrics["A_connect"]["phases"] = analysis.connect_phases(
            timeline, raw["navigations"], connected_until, datagrams
        )
        metrics["A_connect"]["fit"] = analysis.fit_transition(
            timeline,
            raw["navigations"],
            connected_until,
            fitted_size(raw),
            (raw.get("initial_layout") or {}).get("inner"),
        )
    if "idle" in marks:
        idle = marks["idle"][0]
        metrics["B_video"] = analysis.video(timeline, idle["start"], idle["end"])
        metrics["B_video"]["helper_units_in_fps"] = sanity.media_rate(
            series, idle["start"], idle["end"], "frame"
        )
        metrics["strip_validation"] = analysis.strip_validation(
            timeline, idle["start"], idle["end"]
        )
    if "taps" in marks:
        metrics["C_taps" if touch else "C_clicks"] = analysis.taps(
            timeline, marks["taps"], touch
        )
    viewer_per_page = meta.get("viewer_css_px_per_page_px")
    if "pans" in marks and viewer_per_page:
        metrics["D_pans"] = analysis.pans(timeline, marks["pans"], 1 / viewer_per_page)
        metrics["D_pans"]["drags"]["helper_units_in_fps"] = summary(
            sanity.media_rate(series, mark["start"], mark["lift"], "frame")
            for mark in marks["pans"]
            if mark["kind"] == "drag"
        )
    if "wheel" in marks:
        metrics["D_wheel"] = analysis.wheels(timeline, marks["wheel"])
        metrics["D_wheel"]["trackpad"]["helper_units_in_fps"] = summary(
            sanity.media_rate(series, mark["start"], mark["lift"] + 300, "frame")
            for mark in marks["wheel"]
            if mark["kind"] == "trackpad"
        )
    if "pointer" in marks:
        metrics["E_pointer_tracking"] = analysis.pointer_tracking(
            timeline, marks["pointer"][0]
        )
    if "mouse_drag" in marks:
        metrics["mouse_drag"] = analysis.mouse_drag(timeline, marks["mouse_drag"][0])
    metrics["E_input_channel"] = input_channel(timeline, marks, metrics, touch)
    if datagrams:
        metrics["S_sender"] = analysis.sender_share(
            timeline,
            {name: marks[name] for name in SENDER_MARKS if name in marks},
            datagrams,
            bitrates,
        )
    if "typing" in marks:
        metrics["F_typing"] = analysis.typing(timeline, marks["typing"], touch)
    if "sharpness" in marks:
        metrics["G_sharpness"] = analysis.sharpness(timeline, marks["sharpness"])
    if viewer_per_page:
        tap_records = metrics.get("C_taps", metrics.get("C_clicks", {})).get(
            "records", []
        )
        metrics["H_precision"] = analysis.precision(
            layout, viewer_per_page, tap_records, int(meta["seed"])
        )
        metrics["H_precision"]["mapping_error_px"] = summary(
            r.get("mapping_error_px") for r in tap_records
        )
    view = (raw.get("fit") or {}).get("view")
    if view and view.get("geometry") and view.get("stage"):
        metrics["I_fit"] = analysis.view_geometry(view, layout)
    tab_meta(meta, layout)
    meta["stream_frame"] = metrics.get("B_video", {}).get("encoded_resolution")
    meta["clock_offsets_ms"] = clock_offsets(raw)
    checked = annotate(meta, raw)
    return {
        "meta": meta,
        "sanity": checked,
        "in_run_check": in_run_check(network, timeline, counts),
        "shaper_counts": counts,
        "metrics": metrics,
    }


def input_channel(
    timeline: analysis.Timeline,
    marks: dict[str, Any],
    metrics: dict[str, Any],
    touch: bool,
) -> dict[str, Any]:
    out: dict[str, Any] = {}
    taps = marks.get("taps", [])
    if taps:
        counts = [len(timeline.sent(m["start"], m["end"])) for m in taps]
        out["messages_per_tap" if touch else "messages_per_click"] = summary(counts)
        records = metrics.get("C_taps", metrics.get("C_clicks", {})).get("records", [])
        key = "transit_ms" if touch else "mousedown_to_page_mousedown_ms"
        out["tap_send_to_page_ms" if touch else "click_press_to_page_ms"] = summary(
            r.get(key) for r in records
        )
    if "D_pans" in metrics:
        out["messages_per_drag"] = metrics["D_pans"]["drags"]["messages_per_gesture"]
        out["messages_per_fling"] = metrics["D_pans"]["flings"]["messages_per_gesture"]
        out["pan_message_delay_ms"] = metrics["D_pans"]["drags"]["message_delay_ms"]
    if "D_wheel" in metrics:
        out["wheel_message_delay_ms"] = metrics["D_wheel"]["trackpad"][
            "message_delay_ms"
        ]
        out["messages_per_trackpad_burst"] = metrics["D_wheel"]["trackpad"]["messages"]
    if "E_pointer_tracking" in metrics:
        out["move_delay_ms"] = metrics["E_pointer_tracking"]["delay_ms"]
    out["buffered_amount_bytes"] = summary(
        float(s.get("buffered", 0)) for s in timeline.sends
    )
    return out


def reanalyse(run_dir: Path) -> dict[str, Any]:
    with gzip.open(run_dir / "raw.json.gz", "rt") as handle:
        raw = json.load(handle)
    if raw["meta"].get("set") == "recovery":
        from benchmark.viewbench import recovery

        result = recovery.analyse(raw, run_dir)
    else:
        result = analyse(
            raw,
            shaper_series(run_dir),
            datagram_series(run_dir),
            bitrate_series(run_dir),
        )
    write_private(run_dir / "result.json", json.dumps(result, indent=1, default=str))
    return result
