from __future__ import annotations

import json
import time
from collections.abc import Callable, Mapping, Sequence
from pathlib import Path
from typing import Any, Final

from benchmark.viewbench import analysis, runner, strips
from benchmark.viewbench.load import DEFAULT_POLICY, LoadPolicy
from benchmark.viewbench.metrics import decode_levels, summary, wrapped_ms
from benchmark.viewbench.profiles import DEFAULT_SEED, DeviceProfile, NetworkProfile
from benchmark.viewbench.scenarios import Session, connect, now_ms, wait_for
from benchmark.viewbench.viewer import Viewer

FOREGROUND_SECONDS: Final = (5.0, 30.0, 120.0)
SOCKETS_CUT_AFTER_SECONDS: Final = 60.0
DROP_SECONDS: Final = (3.0, 15.0, 45.0)
UDP_ONLY_SECONDS: Final = 15.0
OFFLINE_SECONDS: Final = 2.0
REPLACED_WATCH_SECONDS: Final = 30.0
WOKEN_WATCH_SECONDS: Final = 10.0
BETWEEN_TRIALS_SECONDS: Final = 3.0
INPUT_KINDS: Final = frozenset({"mousemove", "mousedown", "click"})
ENDED_PREFIXES: Final = (
    "Disconnected",
    "Opened in another",
    "Handed back",
    "Cancelled",
    "The handoff timed out",
    "The tab closed",
    "Ended",
)
RECOVERING_PREFIXES: Final = ("Reconnecting", "Connecting")
EMULATION: Final = {
    "R1_phone": (
        "Every process of the viewer's Chrome is stopped with SIGSTOP and continued with SIGCONT, as a phone OS suspends a "
        "backgrounded browser: nothing answers ICE or reads the WebSocket while the kernel keeps TCP connections open. "
        "Past 60 s the relay resets TCP to stand in for the OS reclaiming sockets. The page never sees visibilitychange: "
        "Playwright's headed Chrome kept the document visible under tab switching and window minimising, and "
        "Page.setWebLifecycleState did not freeze a visible page. The viewer has no visibility handling, so only "
        "Chrome-internal background behaviour is missing. Not emulated: the radio waking, the OS killing the renderer, "
        "or the phone moving to a new address."
    ),
    "R1_desktop": (
        "Laptop sleep: every process of the viewer's Chrome is stopped with SIGSTOP while the shaper drops all UDP and "
        "the relay holds TCP bytes, then both are released together. A background tab is not emulated because this "
        "Chrome keeps the page visible; desktop Chrome keeps a background tab's network and event loop running."
    ),
    "R2": (
        "The shaper drops every UDP packet both ways and the TCP relay holds bytes in both directions without closing, "
        "like a dead access point. The UDP-only case leaves the WebSocket untouched."
    ),
    "R3": (
        "The shaper permanently drops the viewer's current UDP 5-tuple and the relay resets every TCP connection with RST. "
        "On a real switch the old TCP connection usually times out rather than resetting, so recovery cannot be faster than here; "
        "Chrome keeps its loopback address, so only an ICE restart with fresh candidates can get through."
    ),
    "R3_events": (
        "As R3, with Playwright's offline emulation switched on before the switch and off 2 s later, so Chrome fires real "
        "offline and online events; the emulation does not stop WebRTC's UDP."
    ),
    "R5": (
        "The relay resets every TCP connection with RST while UDP keeps flowing, so only the WebSocket signalling breaks."
    ),
    "R4": "A second Chrome opens the same link while the first is connected; the first stays open for 30 s.",
    "R6": (
        "Every process of the first Chrome is stopped with SIGSTOP; a second Chrome opens the same link and works; with "
        "a socket reset the relay then resets every TCP connection, standing in for the OS reclaiming the stopped "
        "viewer's sockets, and the second viewer has to resume. The first is continued and watched for 10 s. No "
        "visibilitychange or pageshow reaches either page."
    ),
    "R7": (
        "As R6 with a socket reset, after which the second viewer presses Done, so the handoff ends while the first is "
        "stopped. A handoff that ends with no other viewer, by timeout or by the agent, is not emulated."
    ),
}

Disrupt = Callable[[], dict[str, Any]]


def run_recovery(
    network: NetworkProfile,
    device: DeviceProfile,
    out_dir: Path,
    seed: int = DEFAULT_SEED,
    headed: bool = True,
    policy: LoadPolicy = DEFAULT_POLICY,
    no_fit: bool = False,
) -> dict[str, Any]:
    return runner.run(
        network,
        device,
        "recovery",
        out_dir,
        play,
        analyse,
        seed,
        headed,
        policy,
        no_fit,
    )


def play(session: Session, link: str) -> None:
    connect(session, link, reloads=0)
    touch = session.viewer.device.touch
    for seconds in FOREGROUND_SECONDS:
        disrupt = (
            (lambda s=seconds: suspend(session, s, network_down=False))
            if touch
            else (lambda s=seconds: suspend(session, s, network_down=True))
        )
        trial(session, link, "R1_foreground", f"{seconds:g}s", disrupt)
    for seconds in DROP_SECONDS:
        trial(
            session,
            link,
            "R2_drop",
            f"udp+tcp {seconds:g}s",
            lambda s=seconds: drop(session, s, tcp=True),
        )
    trial(
        session,
        link,
        "R2_drop",
        f"udp {UDP_ONLY_SECONDS:g}s",
        lambda: drop(session, UDP_ONLY_SECONDS, tcp=False),
    )
    trial(session, link, "R3_path_switch", "switch", lambda: switch(session))
    trial(
        session,
        link,
        "R3_path_switch",
        "switch with offline/online events",
        lambda: switch(session, events=True),
    )
    trial(session, link, "R5_signalling_reset", "tcp reset", lambda: reset_tcp(session))
    replace(session, link)
    away(session, link, "R6_superseded_wakes", "socket kept", reset=False, end=False)
    away(session, link, "R6_superseded_wakes", "socket reset", reset=True, end=False)
    away(session, link, "R7_ended_while_away", "socket reset", reset=True, end=True)


def deadline_seconds(session: Session) -> float:
    return session.pace.completion_seconds * 3


def ended(text: str) -> bool:
    return text.startswith(ENDED_PREFIXES)


def probe_point(session: Session) -> tuple[float, float]:
    layout = session.refresh_layout()
    targets = analysis.targets_of(layout).values()
    width, height = layout["inner"]["width"], layout["inner"]["height"]
    top = layout["strips"]["height"] * layout["strips"]["count"]
    for fy in (0.9, 0.8, 0.7, 0.6, 0.5, 0.95):
        for fx in (0.5, 0.3, 0.7):
            x, y = width * fx, height * fy
            if y > top + 20 and not any(_near(target, x, y, 30) for target in targets):
                return x, y
    return width * 0.5, height * 0.9


def _near(target: analysis.Target, x: float, y: float, margin: float) -> bool:
    return (
        target.x - margin <= x <= target.x + target.width + margin
        and target.y - margin <= y <= target.y + target.height + margin
    )


def poke(session: Session, viewer: Viewer, attempt: int) -> None:
    x, y = probe_point(session)
    point = viewer.page_to_viewer(x + (attempt % 2) * 12, y)
    if viewer.device.touch:
        viewer.tap(point)
    else:
        viewer.mouse("mouseMoved", point)


def fresh_content(record: Mapping[str, Any], since: float) -> bool:
    clock = decode_levels(record.get("lv"), 3, strips.CELLS)[0]
    shown = float(record.get("shown") or record.get("t") or 0)
    return clock is not None and shown - wrapped_ms(shown, clock) >= since


def await_working(
    session: Session, viewer: Viewer, since: float, seconds: float
) -> dict[str, Any]:
    frames = viewer.recording.data["frames"]
    sends = viewer.recording.data["sends"]
    seen = len(frames)
    settle = 1.5 if viewer.device.touch else 0.5
    deadline = time.monotonic() + seconds
    out: dict[str, Any] = {"working": False, "attempts": 0}
    next_poke = 0.0
    sent_before = len(sends)
    while time.monotonic() < deadline:
        viewer.drain()
        text = viewer.status_text()
        if ended(text):
            out["ended_with"] = text
            break
        if "frame_t" not in out:
            fresh = [record for record in frames[seen:] if fresh_content(record, since)]
            if fresh:
                out["frame_t"] = float(fresh[0]["t"])
        if "input_page_t" not in out:
            reached = [
                entry
                for entry in session.log.since(since)
                if entry.get("k") in INPUT_KINDS
            ]
            if reached:
                out["input_page_t"] = float(str(reached[0]["t"]))
            elif time.monotonic() >= next_poke:
                delivered = len(sends) > sent_before
                if delivered and "first_send_t" not in out:
                    out["first_send_t"] = float(sends[sent_before]["t"])
                sent_before = len(sends)
                try:
                    poke(session, viewer, out["attempts"])
                    out["attempts"] += 1
                except RuntimeError:
                    pass
                next_poke = time.monotonic() + (settle if delivered else 0.3)
        if "frame_t" in out and "input_page_t" in out:
            out["working"] = True
            break
        time.sleep(0.05)
    out["status"] = viewer.status_text()
    return out


def quiet(session: Session, seconds: float) -> None:
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        session.viewer.drain()
        time.sleep(min(1.0, max(0.0, deadline - time.monotonic())))


def counts(session: Session) -> dict[str, Any]:
    reply = session.stack.control_request(op="counts")
    return {
        "accepted_tcp": reply.get("accepted_tcp"),
        "open_tcp": reply.get("open_tcp"),
    }


def reload_until_working(session: Session, viewer: Viewer) -> dict[str, Any]:
    at = viewer.reload()
    outcome = await_working(session, viewer, at, deadline_seconds(session))
    return {
        "reload_at": at,
        **{f"reload_{key}": value for key, value in outcome.items()},
    }


def ensure_working(session: Session, link: str) -> dict[str, Any] | None:
    viewer = session.viewer
    if viewer.status_text().startswith("Connected"):
        return None
    try:
        return reload_until_working(session, viewer)
    except Exception:  # noqa: BLE001
        viewer.open(link)
        return {"reopened": True}


def trial(
    session: Session, link: str, scenario: str, variant: str, disrupt: Disrupt
) -> None:
    with session.scenario(f"{scenario} {variant}"):
        _trial(session, link, scenario, variant, disrupt)


def _trial(
    session: Session, link: str, scenario: str, variant: str, disrupt: Disrupt
) -> None:
    viewer = session.viewer
    repaired = ensure_working(session, link)
    quiet(session, BETWEEN_TRIALS_SECONDS)
    before = counts(session)
    start = now_ms()
    detail = disrupt()
    restored = now_ms()
    outcome = await_working(session, viewer, restored, deadline_seconds(session))
    record: dict[str, Any] = {
        "scenario": scenario,
        "variant": variant,
        "start": start,
        "restored": restored,
        "repaired_before": repaired,
        "tcp_before": before,
        **detail,
        "recovered_without_reload": outcome["working"],
        "outcome": outcome,
        "transport": viewer.transport(),
        "handoff_open": session.stack.handoff_open(),
    }
    if not outcome["working"]:
        record["after_reload"] = reload_until_working(session, viewer)
        record["transport_after_reload"] = viewer.transport()
    record["tcp_after"] = counts(session)
    record["end"] = now_ms()
    session.mark("recovery", **record)


def suspend(session: Session, seconds: float, network_down: bool) -> dict[str, Any]:
    viewer = session.viewer
    viewer.drain()
    detail: dict[str, Any] = {
        "emulation": EMULATION["R1_desktop" if network_down else "R1_phone"],
        "network_down": network_down,
        "sockets_cut": False,
    }
    if network_down:
        session.stack.control_request(
            op="blackout", seconds=seconds, udp=True, tcp=True
        )
    detail["processes_stopped"] = viewer.suspend()
    try:
        if not network_down and seconds > SOCKETS_CUT_AFTER_SECONDS:
            time.sleep(SOCKETS_CUT_AFTER_SECONDS)
            detail["sockets_cut"] = True
            detail["sockets_cut_reply"] = session.stack.control_request(
                op="reset_tcp"
            ).get("reset")
            time.sleep(seconds - SOCKETS_CUT_AFTER_SECONDS)
        else:
            time.sleep(seconds)
    finally:
        viewer.resume()
    return detail


def drop(session: Session, seconds: float, tcp: bool) -> dict[str, Any]:
    reply = session.stack.control_request(
        op="blackout", seconds=seconds, udp=True, tcp=tcp
    )
    quiet(session, seconds)
    return {
        "emulation": EMULATION["R2"],
        "udp": True,
        "tcp": tcp,
        "blackout_reply_t": reply.get("t"),
    }


def switch(session: Session, events: bool = False) -> dict[str, Any]:
    context = session.viewer.context
    if events:
        context.set_offline(True)
    try:
        reply = session.stack.control_request(op="switch")
        if events:
            quiet(session, OFFLINE_SECONDS)
    finally:
        if events:
            context.set_offline(False)
    return {
        "emulation": EMULATION["R3_events" if events else "R3"],
        "banned_udp": bool(reply.get("banned")),
        "tcp_reset": reply.get("reset"),
        "lifecycle_events": events,
    }


def reset_tcp(session: Session) -> dict[str, Any]:
    reply = session.stack.control_request(op="reset_tcp")
    return {
        "emulation": EMULATION["R5"],
        "udp": False,
        "tcp_reset": reply.get("reset"),
    }


def replace(session: Session, link: str) -> None:
    with session.scenario("R4_replace"):
        _replace(session, link)


def _replace(session: Session, link: str) -> None:
    first = session.viewer
    repaired = ensure_working(session, link)
    quiet(session, BETWEEN_TRIALS_SECONDS)
    before = counts(session)
    start = now_ms()
    second = first.sibling()
    record: dict[str, Any] = {
        "scenario": "R4_replace",
        "variant": "second viewer",
        "start": start,
        "repaired_before": repaired,
        "tcp_before": before,
        "emulation": EMULATION["R4"],
    }
    try:
        opened = second.open(link)
        record["second_opened"] = opened
        record["second_initial"] = await_working(
            session, second, opened, deadline_seconds(session)
        )
        watch_start = now_ms()
        record["watch_start"] = watch_start
        deadline = time.monotonic() + REPLACED_WATCH_SECONDS
        first_attempts = 0
        while time.monotonic() < deadline:
            first.drain()
            second.drain()
            try:
                poke(session, first, first_attempts)
                first_attempts += 1
            except RuntimeError:
                pass
            time.sleep(2.0)
        watch_end = now_ms()
        record["watch_end"] = watch_end
        record["first_pokes"] = first_attempts
        record["first_status"] = first.status_text()
        record["first_transport"] = first.transport()
        record["second_status"] = second.status_text()
        record["second_after_watch"] = await_working(
            session, second, now_ms(), deadline_seconds(session)
        )
        record["second_transport"] = second.transport()
        second.drain()
        record["second_recording"] = second.recording.data
        record["second_offsets"] = second.recording.offsets
    finally:
        second.close()
    record["handoff_open"] = session.stack.handoff_open()
    record["first_reload"] = reload_until_working(session, first)
    record["tcp_after"] = counts(session)
    record["end"] = now_ms()
    session.mark("recovery", **record)


def away(
    session: Session, link: str, scenario: str, variant: str, reset: bool, end: bool
) -> None:
    with session.scenario(f"{scenario} {variant}"):
        _away(session, link, scenario, variant, reset, end)


def _away(
    session: Session, link: str, scenario: str, variant: str, reset: bool, end: bool
) -> None:
    first = session.viewer
    repaired = ensure_working(session, link)
    quiet(session, BETWEEN_TRIALS_SECONDS)
    record: dict[str, Any] = {
        "scenario": scenario,
        "variant": variant,
        "start": now_ms(),
        "repaired_before": repaired,
        "tcp_before": counts(session),
        "emulation": EMULATION["R7" if end else "R6"],
        "socket_reset": reset,
    }
    first.drain()
    record["processes_stopped"] = first.suspend()
    second = first.sibling()
    try:
        try:
            opened = second.open(link)
            record["second_opened"] = opened
            record["second_initial"] = await_working(
                session, second, opened, deadline_seconds(session)
            )
            if reset:
                record["tcp_reset"] = session.stack.control_request(op="reset_tcp").get(
                    "reset"
                )
                record["second_after_reset"] = await_working(
                    session, second, now_ms(), deadline_seconds(session)
                )
            if end:
                second.evaluate("document.getElementById('done').click()")
                record["ended_by_second"] = wait_for(
                    lambda: not session.stack.handoff_open(),
                    deadline_seconds(session),
                )
                record["second_ended_with"] = second.status_text()
        finally:
            first.resume()
        restored = now_ms()
        record["restored"] = restored
        record["first_after_wake"] = await_working(
            session, first, restored, WOKEN_WATCH_SECONDS
        )
        quiet(session, max(0.0, restored / 1000 + WOKEN_WATCH_SECONDS - time.time()))
        record["watch_end"] = now_ms()
        record["first_status"] = first.status_text()
        if not end:
            record["second_after_watch"] = await_working(
                session, second, now_ms(), deadline_seconds(session)
            )
        record["second_status"] = second.status_text()
        second.drain()
        record["second_recording"] = second.recording.data
        record["second_offsets"] = second.recording.offsets
    finally:
        second.close()
    record["handoff_open"] = session.stack.handoff_open()
    if record["handoff_open"]:
        record["first_reload"] = reload_until_working(session, first)
    record["tcp_after"] = counts(session)
    record["end"] = now_ms()
    session.mark("recovery", **record)


def first_fresh_frame_ms(
    timeline: analysis.Timeline, since: float, until: float
) -> float | None:
    def fresh(frame: Any) -> bool:
        return (
            frame.clock is not None
            and frame.shown - wrapped_ms(frame.shown, frame.clock) >= since
        )

    frame = timeline.first_frame(since, fresh, until)
    return round(frame.shown - since, 1) if frame else None


def first_input_ms(
    timeline: analysis.Timeline, since: float, until: float
) -> float | None:
    reached = [
        entry
        for entry in timeline.page
        if since <= entry["t"] <= until and entry.get("k") in INPUT_KINDS
    ]
    return round(reached[0]["t"] - since, 1) if reached else None


def status_sequence(
    timeline: analysis.Timeline, start: float, end: float
) -> list[tuple[float, str]]:
    sequence: list[tuple[float, str]] = []
    for entry in timeline.status:
        if start <= entry["t"] <= end and (
            not sequence or sequence[-1][1] != entry["text"]
        ):
            sequence.append((round(entry["t"] - start), str(entry["text"])))
    return sequence


def connection_sequence(
    timeline: analysis.Timeline, start: float, end: float
) -> list[tuple[float, str]]:
    sequence: list[tuple[float, str]] = []
    for entry in timeline.sockets:
        if start <= entry["t"] <= end:
            label = (
                entry["k"] if "state" not in entry else f"{entry['k']}:{entry['state']}"
            )
            if entry.get("label"):
                label += f":{entry['label']}"
            sequence.append((round(entry["t"] - start), label))
    return sequence


def status_timing(
    timeline: analysis.Timeline,
    origin: float,
    restored: float,
    until: float,
) -> dict[str, float | None]:
    shown = [
        (float(entry["t"]), str(entry["text"]))
        for entry in timeline.status
        if origin <= entry["t"] <= until
    ]
    recovering = next(
        (t for t, text in shown if text.startswith(RECOVERING_PREFIXES)), None
    )
    after = recovering if recovering is not None else restored
    connected = next(
        (t for t, text in shown if t >= after and text.startswith("Connected")),
        None,
    )
    return {
        "status_recovering_ms": round(recovering - origin)
        if recovering is not None
        else None,
        "status_connected_after_restore_ms": round(connected - restored)
        if connected is not None
        else None,
    }


def websocket_requests(
    requests: Sequence[Mapping[str, Any]], start: float, end: float
) -> int:
    return sum(
        1
        for entry in requests
        if entry.get("kind") == "ws" and start <= float(entry["t"]) <= end
    )


BROKER_STREAM_TYPES: Final = frozenset({"input", "bitrate", "keyframe"})


def read_lines(run_dir: Path, name: str) -> list[dict[str, Any]]:
    path = run_dir / name
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def broker_traffic(
    messages: Sequence[Mapping[str, Any]], start: float, restored: float, end: float
) -> dict[str, Any]:
    window = [m for m in messages if start <= float(m["t"]) <= end]
    return {
        "events": [
            (round(float(m["t"]) - start), str(m["type"]))
            for m in window
            if m["type"] not in BROKER_STREAM_TYPES
        ],
        "inputs_after_restore": sum(
            1 for m in window if m["type"] == "input" and float(m["t"]) >= restored
        ),
        "first_input_after_restore_ms": next(
            (
                round(float(m["t"]) - restored, 1)
                for m in window
                if m["type"] == "input" and float(m["t"]) >= restored
            ),
            None,
        ),
    }


def trial_result(
    timeline: analysis.Timeline,
    mark: Mapping[str, Any],
    requests: Sequence[Mapping[str, Any]],
    messages: Sequence[Mapping[str, Any]] = (),
) -> dict[str, Any]:
    restored = mark["restored"]
    reload_at = mark.get("after_reload", {}).get("reload_at")
    until = reload_at if reload_at is not None else mark["end"]
    live_frame = mark.get("outcome", {}).get("frame_t")
    out: dict[str, Any] = {
        "scenario": mark["scenario"],
        "variant": mark["variant"],
        "recovered_without_reload": mark["recovered_without_reload"],
        "first_new_frame_ms": first_fresh_frame_ms(timeline, restored, until),
        "live_check_frame_ms": round(float(live_frame) - restored, 1)
        if live_frame is not None
        else None,
        "first_input_at_page_ms": first_input_ms(timeline, restored, until),
        "status_sequence": status_sequence(timeline, mark["start"], mark["end"]),
        "connection_sequence": connection_sequence(
            timeline, mark["start"], mark["end"]
        ),
        "transport": mark["transport"],
        "handoff_open": mark["handoff_open"],
        "websocket_requests": websocket_requests(requests, mark["start"], mark["end"]),
        "repaired_before": mark.get("repaired_before") is not None,
        "helper_to_broker": broker_traffic(messages, mark["start"], restored, until),
        "status_recovering_from": "restored"
        if "processes_stopped" in mark
        else "start",
        **status_timing(
            timeline,
            restored if "processes_stopped" in mark else mark["start"],
            restored,
            until,
        ),
    }
    for key in (
        "network_down",
        "processes_stopped",
        "sockets_cut",
        "udp",
        "tcp",
        "banned_udp",
        "tcp_reset",
        "lifecycle_events",
    ):
        if key in mark:
            out[key] = mark[key]
    if reload_at is not None:
        after = mark["after_reload"]
        out["reload_working"] = after.get("reload_working")
        out["reload_to_new_frame_ms"] = first_fresh_frame_ms(
            timeline, reload_at, mark["end"]
        )
        out["reload_to_input_at_page_ms"] = first_input_ms(
            timeline, reload_at, mark["end"]
        )
        out["reload_to_working_ms"] = (
            max(
                out["reload_to_new_frame_ms"] or 0,
                out["reload_to_input_at_page_ms"] or 0,
            )
            if after.get("reload_working")
            else None
        )
        out["transport_after_reload"] = mark.get("transport_after_reload")
    return out


def replace_result(
    timeline: analysis.Timeline,
    mark: Mapping[str, Any],
    requests: Sequence[Mapping[str, Any]],
    offsets: Mapping[str, float],
) -> dict[str, Any]:
    second = analysis.Timeline.build(
        mark["second_recording"],
        _median([o for _, o in mark["second_offsets"]]),
        [],
        offsets["page"],
    )
    page = timeline.page
    out: dict[str, Any] = {
        "scenario": mark["scenario"],
        "variant": mark["variant"],
        "first_status_sequence": status_sequence(timeline, mark["start"], mark["end"]),
        "first_connection_sequence": connection_sequence(
            timeline, mark["start"], mark["watch_end"]
        ),
        "first_status_after_watch": mark["first_status"],
        "first_transport_after_watch": mark["first_transport"],
        "first_pokes_reaching_page": _first_pokes(page, mark, mark["first_pokes"]),
        "second_status_sequence": status_sequence(second, mark["start"], mark["end"]),
        "second_status_after_watch": mark["second_status"],
        "second_transport": mark["second_transport"],
        "second_connect_working": mark["second_initial"].get("working"),
        "second_to_new_frame_ms": first_fresh_frame_ms(
            second, mark["second_opened"], mark["watch_start"]
        ),
        "second_still_working_after_watch": mark["second_after_watch"].get("working"),
        "websocket_requests_during_watch": websocket_requests(
            requests, mark["watch_start"], mark["watch_end"]
        ),
        "websocket_requests_total": websocket_requests(
            requests, mark["start"], mark["end"]
        ),
        "handoff_open": mark["handoff_open"],
    }
    reload = mark["first_reload"]
    out["first_reload_working"] = reload.get("reload_working")
    out["first_reload_to_new_frame_ms"] = first_fresh_frame_ms(
        timeline, reload["reload_at"], mark["end"]
    )
    out["first_reload_to_input_at_page_ms"] = first_input_ms(
        timeline, reload["reload_at"], mark["end"]
    )
    return out


def away_result(
    timeline: analysis.Timeline,
    mark: Mapping[str, Any],
    requests: Sequence[Mapping[str, Any]],
    offsets: Mapping[str, float],
) -> dict[str, Any]:
    second = analysis.Timeline.build(
        mark["second_recording"],
        _median([o for _, o in mark["second_offsets"]]),
        [],
        offsets["page"],
    )
    restored = mark["restored"]
    woken = mark["first_after_wake"]
    first_ended = [
        entry
        for entry in timeline.status
        if restored <= entry["t"] <= mark["watch_end"] and ended(str(entry["text"]))
    ]
    out: dict[str, Any] = {
        "scenario": mark["scenario"],
        "variant": mark["variant"],
        "first_status_sequence": status_sequence(timeline, mark["start"], mark["end"]),
        "first_connection_sequence": connection_sequence(
            timeline, restored, mark["watch_end"]
        ),
        "first_stopped": bool(first_ended) and not woken.get("working"),
        "first_ended_with": woken.get("ended_with"),
        "first_wake_to_terminal_ms": round(first_ended[0]["t"] - restored)
        if first_ended
        else None,
        "first_status_after_watch": mark["first_status"],
        "first_websockets_after_wake": sum(
            1
            for entry in timeline.sockets
            if restored <= entry["t"] <= mark["watch_end"] and entry["k"] == "ws_new"
        ),
        "first_inputs_reaching_page_after_wake": first_input_ms(
            timeline, restored, mark["watch_end"]
        ),
        "second_status_sequence": status_sequence(second, mark["start"], mark["end"]),
        "second_connect_working": mark["second_initial"].get("working"),
        "second_status_after_watch": mark["second_status"],
        "websocket_requests_total": websocket_requests(
            requests, mark["start"], mark["end"]
        ),
        "handoff_open": mark["handoff_open"],
        "processes_stopped": mark["processes_stopped"],
        "tcp_reset": mark.get("tcp_reset"),
    }
    if "second_after_reset" in mark:
        out["second_resumed_after_reset"] = mark["second_after_reset"].get("working")
    if "second_after_watch" in mark:
        out["second_still_working_after_watch"] = mark["second_after_watch"].get(
            "working"
        )
    if "ended_by_second" in mark:
        out["ended_by_second"] = mark["ended_by_second"]
        out["second_ended_with"] = mark["second_ended_with"]
    if "first_reload" in mark:
        out["first_reload_working"] = mark["first_reload"].get("reload_working")
    return out


def _first_pokes(
    page: Sequence[Mapping[str, Any]], mark: Mapping[str, Any], pokes: int
) -> str:
    second_inputs = [
        entry
        for entry in page
        if mark["watch_start"] <= entry["t"] <= mark["watch_end"]
        and entry.get("k") in INPUT_KINDS
    ]
    return f"{len(second_inputs)} page input events during the watch for {pokes} pokes on the replaced viewer"


def _median(values: Sequence[float]) -> float:
    ordered = sorted(values)
    return ordered[len(ordered) // 2] if ordered else 0.0


def analyse(raw: dict[str, Any], run_dir: Path) -> dict[str, Any]:
    meta = raw["meta"]
    timeline = runner.timeline_of(raw)
    offsets = runner.clock_offsets(raw)
    requests = [
        {**entry, "t": float(entry["t"])}
        for entry in read_lines(run_dir, "requests.jsonl")
    ]
    messages = read_lines(run_dir, "broker-messages.jsonl")
    trials: list[dict[str, Any]] = []
    for mark in raw["marks"].get("recovery", []):
        if mark["scenario"] == "R4_replace":
            trials.append(replace_result(timeline, mark, requests, offsets))
        elif mark["scenario"] in {"R6_superseded_wakes", "R7_ended_while_away"}:
            trials.append(away_result(timeline, mark, requests, offsets))
        else:
            trials.append(trial_result(timeline, mark, requests, messages))
    plain = [t for t in trials if "recovered_without_reload" in t]
    metrics: dict[str, Any] = {
        "R_trials": trials,
        "R_summary": {
            "recovered_without_reload": f"{sum(bool(t['recovered_without_reload']) for t in plain)}/{len(plain)}",
            "first_new_frame_ms": summary(
                t["first_new_frame_ms"] for t in plain if t["recovered_without_reload"]
            ),
            "first_input_at_page_ms": summary(
                t["first_input_at_page_ms"]
                for t in plain
                if t["recovered_without_reload"]
            ),
            "reload_to_working_ms": summary(
                t.get("reload_to_working_ms")
                for t in plain
                if not t["recovered_without_reload"]
            ),
            "status_recovering_ms": summary(t["status_recovering_ms"] for t in plain),
            "status_connected_after_restore_ms": summary(
                t["status_connected_after_restore_ms"]
                for t in plain
                if t["recovered_without_reload"]
            ),
        },
    }
    runner.tab_meta(meta, raw["layout"])
    runner.fit_meta(meta, raw)
    meta["clock_offsets_ms"] = offsets
    meta["emulation"] = EMULATION
    counts = runner.shaper_counts(run_dir)
    checked = runner.annotate(meta, raw)
    return {
        "meta": meta,
        "sanity": checked,
        "in_run_check": runner.in_run_check(
            runner.NETWORKS[meta["network"]["name"]], timeline, counts
        ),
        "shaper_counts": counts,
        "metrics": metrics,
    }
