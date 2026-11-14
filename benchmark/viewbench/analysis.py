from __future__ import annotations

import bisect
import json
import math
import random
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from itertools import pairwise
from typing import Any, Final

from benchmark.viewbench import strips
from benchmark.viewbench.metrics import (
    Frame,
    decode_frames,
    glass_to_glass,
    picture_age,
    quantile,
    stat_deltas,
    summary,
    video_window,
    wrapped_ms,
)
from benchmark.viewbench.profiles import CSS_PX_MM

Entry = Mapping[str, Any]
FINGER_SIGMA_PX: Final = 5.0
MONTE_CARLO_TAPS: Final = 200
LAG_STEP_MS: Final = 5.0
LAG_LIMIT_MS: Final = 4000.0
SETTLE_STABLE_MS: Final = 500.0
SEQ_MODULUS: Final = 4096
PAN_SLOP_PX: Final = 10.0
SHIFTED_KINDS: Final = ("moved", "delegated")
DRAG_KINDS: Final = frozenset({"drag", *SHIFTED_KINDS})
TEXT_PX: Final = 16.0
ARRIVAL_SLACK_MS: Final = 1.0
RECEIVE_MATCH_MS: Final = 8.0
FRAME_PACKET_LIMIT: Final = 400
LARGE_FRAME_BYTES: Final = 4000


def drifting_offset(samples: Sequence[Sequence[float]]) -> Callable[[float], float]:
    ordered = sorted((float(time), float(offset)) for time, offset in samples)
    times = [time for time, _ in ordered]

    def at(time: float) -> float:
        if not ordered:
            return 0.0
        index = bisect.bisect_left(times, time)
        if index == 0:
            return ordered[0][1]
        if index == len(ordered):
            return ordered[-1][1]
        (before, low), (after, high) = ordered[index - 1], ordered[index]
        if after <= before:
            return high
        return low + (high - low) * (time - before) / (after - before)

    return at


def shifted(
    entries: Sequence[Entry],
    offset: float | Callable[[float], float],
    keys: Sequence[str] = ("t",),
) -> list[dict[str, Any]]:
    moved: list[dict[str, Any]] = []
    for entry in entries:
        copy = dict(entry)
        for key in keys:
            value = copy.get(key)
            if isinstance(value, (int, float)):
                copy[key] = value + (offset(value) if callable(offset) else offset)
        moved.append(copy)
    return moved


@dataclass
class Timeline:
    frames: list[Frame]
    page: list[dict[str, Any]]
    sends: list[dict[str, Any]]
    events: list[dict[str, Any]]
    stats: list[dict[str, Any]]
    status: list[dict[str, Any]]
    stills: list[dict[str, Any]]
    still_draws: list[dict[str, Any]]
    sockets: list[dict[str, Any]]
    controls: list[dict[str, Any]]
    areas: list[dict[str, Any]] = field(default_factory=list)
    frame_times: list[float] = field(init=False)

    def __post_init__(self) -> None:
        self.frames.sort(key=lambda frame: frame.shown)
        self.frame_times = [frame.shown for frame in self.frames]
        self.page.sort(key=lambda entry: entry["t"])

    @classmethod
    def build(
        cls,
        recording: Mapping[str, Sequence[Entry]],
        viewer_offset: float | Callable[[float], float],
        page: Sequence[Entry],
        page_offset: float,
    ) -> Timeline:
        frame_records = shifted(
            recording.get("frames", []),
            viewer_offset,
            ("t", "shown", "presented", "received", "now"),
        )
        frame_records.sort(key=lambda record: record["shown"])
        return cls(
            frames=_dedupe(decode_frames(frame_records)),
            page=shifted(page, page_offset),
            sends=shifted(recording.get("sends", []), viewer_offset),
            events=shifted(recording.get("events", []), viewer_offset, ("t", "ts")),
            stats=shifted(recording.get("stats", []), viewer_offset),
            status=shifted(recording.get("status", []), viewer_offset),
            stills=shifted(recording.get("stills", []), viewer_offset),
            still_draws=shifted(recording.get("stillDraws", []), viewer_offset),
            sockets=shifted(recording.get("sockets", []), viewer_offset),
            controls=shifted(recording.get("controls", []), viewer_offset),
            areas=shifted(recording.get("areas", []), viewer_offset),
        )

    def page_events(
        self, kind: str, start: float, end: float = math.inf
    ) -> list[dict[str, Any]]:
        return [
            entry
            for entry in self.page
            if entry.get("k") == kind and start <= entry["t"] <= end
        ]

    def viewer_events(
        self, kind: str, start: float, end: float = math.inf
    ) -> list[dict[str, Any]]:
        return [
            entry
            for entry in self.events
            if entry.get("k") == kind and start <= entry["t"] <= end
        ]

    def sent(
        self, start: float, end: float = math.inf, kind: str | None = None
    ) -> list[dict[str, Any]]:
        found = []
        for entry in self.sends:
            if start <= entry["t"] <= end:
                message = _message(entry)
                if kind is None or message.get("type") == kind:
                    found.append({**entry, "message": message})
        return found

    def frames_between(self, start: float, end: float) -> list[Frame]:
        low = bisect.bisect_left(self.frame_times, start)
        high = bisect.bisect_right(self.frame_times, end)
        return self.frames[low:high]

    def first_frame(
        self, after: float, test: Callable[[Frame], bool], until: float = math.inf
    ) -> Frame | None:
        for frame in self.frames[bisect.bisect_left(self.frame_times, after) :]:
            if frame.shown > until:
                return None
            if test(frame):
                return frame
        return None

    def last_frame_before(
        self, at: float, test: Callable[[Frame], bool] = lambda frame: True
    ) -> Frame | None:
        for frame in reversed(self.frames[: bisect.bisect_left(self.frame_times, at)]):
            if test(frame):
                return frame
        return None


def _dedupe(frames: list[Frame]) -> list[Frame]:
    kept: list[Frame] = []
    for frame in frames:
        if kept and abs(kept[-1].shown - frame.shown) < 0.01:
            kept[-1] = frame
            continue
        kept.append(frame)
    return kept


def _message(entry: Entry) -> dict[str, Any]:
    try:
        parsed = json.loads(entry.get("m", "{}"))
    except ValueError:
        return {}
    return parsed if isinstance(parsed, dict) else {}


def seq_reached(frame: Frame, seq: int) -> bool:
    if frame.event is None:
        return False
    shown, _, _ = strips.event_fields(frame.event)
    return (shown - seq) % SEQ_MODULUS < SEQ_MODULUS // 2


def text_reached(frame: Frame, length: int) -> bool:
    if frame.event is None:
        return False
    return strips.event_fields(frame.event)[2] >= length


def page_ready(timeline: Timeline, navigation: float, end: float) -> float:
    ready = next(
        (
            entry["t"]
            for entry in timeline.sockets
            if navigation <= entry["t"] <= end and entry.get("k") == "dom_ready"
        ),
        None,
    )
    return navigation if ready is None else ready


def connect(
    timeline: Timeline, navigations: Sequence[float], until: float
) -> dict[str, Any]:
    connected: list[float | None] = []
    first: list[float | None] = []
    edges = [*navigations[1:], until]
    for navigation, end in zip(navigations, edges, strict=True):
        status = next(
            (
                s
                for s in timeline.status
                if navigation <= s["t"] <= end
                and str(s.get("text", "")).startswith("Connected")
            ),
            None,
        )
        connected.append(status["t"] - navigation if status else None)
        frame = timeline.first_frame(
            page_ready(timeline, navigation, end), lambda frame: True, end
        )
        first.append(frame.shown - navigation if frame else None)
    return {
        "to_connected_ms": summary(connected),
        "to_first_frame_ms": summary(first),
        "failures": sum(value is None for value in first),
    }


CONNECT_PHASES: Final = (
    "page_loaded",
    "scripts_loaded",
    "ws_open",
    "offer_sent",
    "answer_received",
    "ice_connected",
    "nominated",
    "client_hello_sent",
    "dtls_connected",
    "first_rtp_sent",
    "sctp_connected",
    "input_open",
    "connected",
    "first_frame",
)


def _first_between(
    entries: Sequence[Entry], start: float, end: float, test: Callable[[Entry], bool]
) -> Entry | None:
    return next((e for e in entries if start <= e["t"] < end and test(e)), None)


def _socket_at(
    sockets: Sequence[Entry],
    start: float,
    end: float,
    kind: str,
    state: str | None = None,
    label: str | None = None,
) -> float | None:
    entry = _first_between(
        sockets,
        start,
        end,
        lambda e: (
            e.get("k") == kind
            and (state is None or e.get("state") == state)
            and (label is None or e.get("label") == label)
        ),
    )
    return entry["t"] if entry else None


def _navigation_phases(
    timeline: Timeline,
    sockets: Sequence[Entry],
    handshake: Sequence[Entry],
    media: Sequence[Entry],
    navigation: float,
    end: float,
) -> dict[str, Any]:
    found: dict[str, float | None] = {}
    assets = [
        e["t"]
        for e in sockets
        if navigation <= e["t"] < end and e.get("k") == "asset_loaded"
    ]
    found["page_loaded"] = _socket_at(sockets, navigation, end, "page_loaded")
    found["scripts_loaded"] = max(assets) if assets else None
    found["ws_open"] = _socket_at(sockets, navigation, end, "ws_open")
    found["offer_sent"] = _socket_at(sockets, navigation, end, "ws_offer")
    found["answer_received"] = _socket_at(sockets, navigation, end, "ws_answer")
    ice = _first_between(
        sockets,
        navigation,
        end,
        lambda e: (
            e.get("k") == "iceconnectionstatechange"
            and e.get("state") in ("connected", "completed")
        ),
    )
    found["ice_connected"] = ice["t"] if ice else None
    nominated = _first_between(
        handshake,
        navigation,
        end,
        lambda d: d["up"] and d["kind"] == "stun:request+use" and "arrive" in d,
    )
    found["nominated"] = nominated["arrive"] if nominated else None
    hello = _first_between(
        handshake, navigation, end, lambda d: "client_hello" in d["kind"]
    )
    found["client_hello_sent"] = hello["t"] if hello else None
    found["dtls_connected"] = _socket_at(sockets, navigation, end, "dtls", "connected")
    rtp = _first_between(
        media, hello["t"] if hello else navigation, end, lambda d: True
    )
    found["first_rtp_sent"] = rtp["t"] if rtp else None
    found["sctp_connected"] = _socket_at(sockets, navigation, end, "sctp", "connected")
    found["input_open"] = _socket_at(
        sockets, navigation, end, "channel_open", label="input"
    )
    status = _first_between(
        timeline.status,
        navigation,
        end,
        lambda e: str(e.get("text", "")).startswith("Connected"),
    )
    found["connected"] = status["t"] if status else None
    frame = timeline.first_frame(
        page_ready(timeline, navigation, end), lambda frame: True, end
    )
    found["first_frame"] = frame.shown if frame else None
    settled = found["sctp_connected"] or end
    window = [d for d in handshake if navigation <= d["t"] < settled]
    row: dict[str, Any] = {
        phase: None if at is None else round(at - navigation, 1)
        for phase, at in found.items()
    }
    row["checks_before_nomination"] = sum(
        1
        for d in window
        if d["up"]
        and d["kind"] == "stun:request"
        and (nominated is None or d["t"] < nominated["t"])
    )
    row["client_hellos"] = sum("client_hello" in str(d["kind"]) for d in window)
    row["handshake_datagrams_lost"] = sum(bool(d.get("verdict")) for d in window)
    return row


def connect_phases(
    timeline: Timeline,
    navigations: Sequence[float],
    until: float,
    datagrams: Sequence[Entry],
) -> dict[str, Any]:
    edges = [*navigations[1:], until]
    sockets = sorted(timeline.sockets, key=lambda e: e["t"])
    handshake = [d for d in datagrams if not str(d["kind"]).startswith(("rtp", "rtcp"))]
    media = [d for d in datagrams if d["kind"] == "rtp" and not d["up"]]
    rows = [
        _navigation_phases(timeline, sockets, handshake, media, navigation, end)
        for navigation, end in zip(navigations, edges, strict=True)
    ]
    out: dict[str, Any] = {
        phase: summary(row[phase] for row in rows) for phase in CONNECT_PHASES
    }
    out["navigations"] = rows
    return out


def fit_transition(
    timeline: Timeline,
    navigations: Sequence[float],
    until: float,
    fitted: tuple[int, int] | None,
    tab_before: Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    edges = [*navigations[1:], until]
    rows: list[dict[str, Any]] = []
    for navigation, end in zip(navigations, edges, strict=True):
        window = timeline.frames_between(navigation, end)
        row: dict[str, Any] = {
            "wrong_mapping_frames": sum(frame.mismapped for frame in window),
            "frames_without_geometry": sum(frame.unmapped for frame in window),
        }
        rows.append(row)
        if not window or fitted is None:
            continue
        reached = next(
            (frame for frame in window if (frame.width, frame.height) == fitted), None
        )
        if reached is None:
            continue
        before = [frame for frame in window if frame.shown < reached.shown]
        gaps = [b.shown - a.shown for a, b in pairwise([*before, reached])]
        row.update(
            {
                "to_fitted_frame_ms": reached.shown - navigation,
                "first_frame_to_fitted_ms": reached.shown - window[0].shown,
                "frames_before_fitted": len(before),
                "longest_gap_to_fitted_ms": max(gaps) if gaps else None,
                "fitted_at": reached.shown,
            }
        )
    out: dict[str, Any] = {
        key: summary(row.get(key) for row in rows)
        for key in (
            "to_fitted_frame_ms",
            "first_frame_to_fitted_ms",
            "frames_before_fitted",
            "longest_gap_to_fitted_ms",
        )
    }
    out["wrong_mapping_frames"] = sum(row["wrong_mapping_frames"] for row in rows)
    out["frames_without_geometry"] = sum(row["frames_without_geometry"] for row in rows)
    out["fitted_size"] = list(fitted) if fitted else None
    first = rows[0] if rows else {}
    out["first_connect"] = {
        key: round(first[key], 1)
        if isinstance(first.get(key), float)
        else first.get(key)
        for key in (
            "to_fitted_frame_ms",
            "first_frame_to_fitted_ms",
            "frames_before_fitted",
            "longest_gap_to_fitted_ms",
            "wrong_mapping_frames",
        )
    }
    if navigations and tab_before is not None:
        out["first_connect"].update(
            resize_timing(timeline, navigations[0], edges[0], tab_before, first)
        )
    return out


def resize_timing(
    timeline: Timeline,
    navigation: float,
    end: float,
    tab_before: Mapping[str, Any],
    first: Mapping[str, Any],
) -> dict[str, Any]:
    area = next(
        (
            a
            for a in timeline.areas
            if navigation <= a["t"] <= end and not a.get("dropped")
        ),
        None,
    )
    resized = next(
        (
            entry
            for entry in timeline.page
            if entry.get("k") == "layout"
            and entry["t"] >= navigation
            and entry.get("inner") != dict(tab_before)
        ),
        None,
    )
    fitted_at = first.get("fitted_at")
    return {
        "area_to_tab_resize_ms": round(resized["t"] - area["t"], 1)
        if area and resized
        else None,
        "tab_resize_to_fitted_frame_ms": round(fitted_at - resized["t"], 1)
        if resized and fitted_at is not None
        else None,
    }


def _rect(box: Mapping[str, Any]) -> tuple[float, float, float, float]:
    left, top = float(box["left"]), float(box["top"])
    return left, top, left + float(box["width"]), top + float(box["height"])


def viewer_per_page(view: Mapping[str, Any]) -> float:
    geometry = view["geometry"]
    return (
        float(view["stage"]["width"])
        * float(geometry["device_pixel_ratio"])
        / float(geometry["source"]["width"])
    )


def view_geometry(view: Mapping[str, Any], layout: Mapping[str, Any]) -> dict[str, Any]:
    geometry = view["geometry"]
    stage = _rect(view["stage"])
    usable = _rect(view["usable"])
    per_page = viewer_per_page(view)
    across = max(0.0, min(stage[2], usable[2]) - max(stage[0], usable[0]))
    down = max(0.0, min(stage[3], usable[3]) - max(stage[1], usable[1]))
    shown = across * down
    stage_area = (stage[2] - stage[0]) * (stage[3] - stage[1])
    usable_area = (usable[2] - usable[0]) * (usable[3] - usable[1])
    targets = targets_of(layout)

    def millimetres(name: str) -> list[float] | None:
        target = targets.get(name)
        if target is None:
            return None
        return [
            round(target.width * per_page * CSS_PX_MM, 2),
            round(target.height * per_page * CSS_PX_MM, 2),
        ]

    inner = layout.get("inner") or {}
    return {
        "tab_viewport_css_px": [inner.get("width"), inner.get("height")],
        "stream_frame_px": [geometry["frame"]["width"], geometry["frame"]["height"]],
        "viewer_css_px_per_page_px": round(per_page, 4),
        "text_16px_mm": round(TEXT_PX * per_page * CSS_PX_MM, 2),
        "check16_mm": millimetres("check16"),
        "link16_mm": millimetres("link16"),
        "icon44_mm": millimetres("icon44"),
        "usable_area_css_px": [
            round(usable[2] - usable[0], 1),
            round(usable[3] - usable[1], 1),
        ],
        "stage_css_px": [round(stage[2] - stage[0], 1), round(stage[3] - stage[1], 1)],
        "usable_area_covered_share": round(shown / usable_area, 3)
        if usable_area
        else None,
        "page_visible_share": round(shown / stage_area, 3) if stage_area else None,
        "overflow_viewer_css_px": {
            "left": round(max(0.0, usable[0] - stage[0]), 1),
            "right": round(max(0.0, stage[2] - usable[2]), 1),
            "top": round(max(0.0, usable[1] - stage[1]), 1),
            "bottom": round(max(0.0, stage[3] - usable[3]), 1),
        },
    }


def layout_problems(layout: Mapping[str, Any]) -> list[str]:
    inner = layout.get("inner") or {}
    width, height = inner.get("width"), inner.get("height")
    band = layout.get("strips") or {}
    strip_bottom = float(band.get("height", 0)) * float(band.get("count", 0))
    problems: list[str] = []
    if width and float(band.get("cell", 0)) * float(band.get("cells", 0)) > width:
        problems.append(f"the strips are wider than the {width} px viewport")
    targets = sorted(targets_of(layout).values(), key=lambda target: target.ident)
    for target in targets:
        if (
            width is not None
            and height is not None
            and (
                target.x < 0
                or target.y < 0
                or target.x + target.width > width
                or target.y + target.height > height
            )
        ):
            problems.append(f"{target.name} lies outside the {width}x{height} viewport")
        if target.y < strip_bottom:
            problems.append(f"{target.name} lies under the strips")
    for index, a in enumerate(targets):
        for b in targets[index + 1 :]:
            if (
                a.x < b.x + b.width
                and b.x < a.x + a.width
                and a.y < b.y + b.height
                and b.y < a.y + a.height
            ):
                problems.append(f"{a.name} overlaps {b.name}")
    return problems


def video(timeline: Timeline, start: float, end: float) -> dict[str, Any]:
    frames = timeline.frames_between(start, end)
    decoded = [frame for frame in frames if frame.clock is not None]
    return {
        "glass_to_glass_ms": summary(glass_to_glass(frames)),
        "picture_age_ms": summary(picture_age(timeline.frames, start, end)),
        "clock_decoded_share": round(len(decoded) / len(frames), 3) if frames else None,
        **video_window(timeline.frames, start, end),
        **stat_deltas(timeline.stats, start, end),
    }


@dataclass(frozen=True)
class SentFrame:
    page_to_first_sent_ms: float
    page_to_last_sent_ms: float
    first_to_last_sent_ms: float
    bytes: int
    target_kbps: float | None


def sent_frames(
    timeline: Timeline,
    start: float,
    end: float,
    datagrams: Sequence[Entry],
    bitrates: Sequence[tuple[float, float]],
) -> list[SentFrame]:
    media = sorted(
        (
            d
            for d in datagrams
            if d.get("kind") == "rtp" and not d["up"] and "arrive" in d
        ),
        key=lambda d: float(d["arrive"]),
    )
    arrivals = [float(d["arrive"]) for d in media]
    changes = [t for t, _ in bitrates]
    out: list[SentFrame] = []
    previous: int | None = None
    for frame in timeline.frames_between(start, end):
        if frame.clock is None or frame.received is None:
            continue
        last = bisect.bisect_right(arrivals, frame.received + ARRIVAL_SLACK_MS) - 1
        if last < 0 or frame.received - arrivals[last] > RECEIVE_MATCH_MS:
            previous = None
            continue
        if previous is not None and 0 < last - previous <= FRAME_PACKET_LIMIT:
            group = media[previous + 1 : last + 1]
            sent = [float(d["t"]) for d in group]
            change = bisect.bisect_right(changes, min(sent)) - 1
            out.append(
                SentFrame(
                    page_to_first_sent_ms=wrapped_ms(min(sent), frame.clock),
                    page_to_last_sent_ms=wrapped_ms(max(sent), frame.clock),
                    first_to_last_sent_ms=max(sent) - min(sent),
                    bytes=sum(int(d["bytes"]) for d in group),
                    target_kbps=bitrates[change][1] / 1000 if change >= 0 else None,
                )
            )
        previous = last
    return out


def sender_share(
    timeline: Timeline,
    marks: Mapping[str, Sequence[Entry]],
    datagrams: Sequence[Entry],
    bitrates: Sequence[tuple[float, float]],
) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for name, windows in marks.items():
        frames = [
            frame
            for window in windows
            for frame in sent_frames(
                timeline, window["start"], window["end"], datagrams, bitrates
            )
        ]
        if not frames:
            continue
        large = [frame for frame in frames if frame.bytes >= LARGE_FRAME_BYTES]
        targets = [f.target_kbps for f in frames if f.target_kbps is not None]
        out[name] = {
            "frames": len(frames),
            "page_to_first_sent_ms": summary(f.page_to_first_sent_ms for f in frames),
            "page_to_last_sent_ms": summary(f.page_to_last_sent_ms for f in frames),
            "large_frames": len(large),
            "large_page_to_last_sent_ms": summary(
                f.page_to_last_sent_ms for f in large
            ),
            "large_first_to_last_sent_ms": summary(
                f.first_to_last_sent_ms for f in large
            ),
            "target_kbps_p5": round(quantile(targets, 0.05), 1) if targets else None,
            "target_kbps_p50": round(quantile(targets, 0.5), 1) if targets else None,
        }
    return out


@dataclass(frozen=True)
class Target:
    name: str
    ident: int
    x: float
    y: float
    width: float
    height: float

    @property
    def centre(self) -> tuple[float, float]:
        return self.x + self.width / 2, self.y + self.height / 2

    def contains(self, x: float, y: float) -> bool:
        return (
            self.x <= x <= self.x + self.width and self.y <= y <= self.y + self.height
        )


def targets_of(layout: Mapping[str, Any]) -> dict[str, Target]:
    return {
        name: Target(
            name, int(rect["id"]), rect["x"], rect["y"], rect["width"], rect["height"]
        )
        for name, rect in layout["targets"].items()
    }


def _first(entries: Sequence[dict[str, Any]]) -> dict[str, Any] | None:
    return entries[0] if entries else None


def _span(a: Mapping[str, Any] | None, b: Mapping[str, Any] | None) -> float | None:
    if a is None or b is None:
        return None
    return b["t"] - a["t"]


def tap_record(
    timeline: Timeline, mark: Mapping[str, Any], touch: bool
) -> dict[str, Any]:
    start, end = mark["start"], mark["end"]
    if touch:
        release = _first(
            [
                e
                for e in timeline.viewer_events("pointerup", start, end)
                if e.get("type") == "touch"
            ]
        )
        press = _first(
            [
                e
                for e in timeline.viewer_events("pointerdown", start, end)
                if e.get("type") == "touch"
            ]
        )
        sent = _first(timeline.sent(start, end, "tap"))
    else:
        release = _first(timeline.viewer_events("mouseup", start, end))
        press = _first(timeline.viewer_events("mousedown", start, end))
        sent = _first(timeline.sent(start, end, "up"))
    record: dict[str, Any] = {
        "target": mark["target"],
        "near": mark["near"],
        "completed": False,
    }
    if release is None or sent is None:
        return record
    after = (sent["t"] - 5) if touch else (press["t"] - 5 if press else sent["t"] - 5)
    moves = timeline.page_events("mousemove", after, end)
    downs = timeline.page_events("mousedown", after, end)
    down = _first(downs)
    up = _first(timeline.page_events("mouseup", down["t"] if down else after, end))
    click = _first(timeline.page_events("click", down["t"] if down else after, end))
    if touch:
        glide = [m for m in moves if down is None or m["t"] <= down["t"]]
        first_move, last_move = (glide[0], glide[-1]) if glide else (None, None)
        record.update(
            {
                "touchend_to_first_move_ms": _span(release, first_move or down),
                "glide_ms": _span(first_move, last_move),
                "settle_ms": _span(last_move, down),
                "transit_ms": _span(sent, first_move or down),
                "send_after_touchend_ms": _span(release, sent),
            }
        )
    else:
        record.update(
            {
                "mousedown_to_page_mousedown_ms": _span(press, down),
                "mouseup_to_page_click_ms": _span(release, click),
                "mouseup_to_page_mouseup_ms": _span(release, up),
            }
        )
    record["press_ms"] = _span(down, up)
    if down is not None:
        intended = mark["intended"]
        record["mapping_error_px"] = math.hypot(
            down["x"] - intended[0], down["y"] - intended[1]
        )
        record["mapping_dx"] = down["x"] - intended[0]
        record["mapping_dy"] = down["y"] - intended[1]
    if click is not None:
        record["hit_target"] = click.get("target")
        record["hit"] = click.get("target") == mark["target_id"]
        seq = int(click["seq"])
        photon = timeline.first_frame(
            click["t"] - 50, lambda frame: seq_reached(frame, seq), end + 5000
        )
        if photon is not None:
            record["completed"] = True
            record["to_photon_ms"] = photon.shown - release["t"]
            record["click_to_photon_ms"] = photon.shown - click["t"]
    return record


def taps(
    timeline: Timeline, marks: Sequence[Mapping[str, Any]], touch: bool
) -> dict[str, Any]:
    records = [tap_record(timeline, mark, touch) for mark in marks]
    out: dict[str, Any] = {
        "taps": len(records),
        "completed": sum(r["completed"] for r in records),
    }
    keys = (
        [
            "to_photon_ms",
            "touchend_to_first_move_ms",
            "glide_ms",
            "settle_ms",
            "press_ms",
            "click_to_photon_ms",
            "transit_ms",
            "send_after_touchend_ms",
        ]
        if touch
        else [
            "to_photon_ms",
            "mousedown_to_page_mousedown_ms",
            "mouseup_to_page_click_ms",
            "mouseup_to_page_mouseup_ms",
            "press_ms",
            "click_to_photon_ms",
        ]
    )
    for group, chosen in (
        ("far", [r for r in records if not r["near"]]),
        ("near", [r for r in records if r["near"]]),
    ):
        out[group] = {key: summary(r.get(key) for r in chosen) for key in keys}
        out[group]["completed"] = sum(r["completed"] for r in chosen)
        out[group]["n"] = len(chosen)
    out["mapping_error_px"] = summary(r.get("mapping_error_px") for r in records)
    out["wrong_target"] = sum(1 for r in records if r.get("hit") is False)
    out["records"] = records
    return out


def scroll_series(
    timeline: Timeline, start: float, end: float
) -> list[tuple[float, int]]:
    return [
        (frame.shown, frame.scroll)
        for frame in timeline.frames_between(start, end)
        if frame.scroll is not None
    ]


def interpolate(series: Sequence[tuple[float, float]], at: float) -> float:
    if not series:
        return math.nan
    times = [t for t, _ in series]
    index = bisect.bisect_right(times, at)
    if index == 0:
        return series[0][1]
    if index >= len(series):
        return series[-1][1]
    (t0, v0), (t1, v1) = series[index - 1], series[index]
    return v0 + (v1 - v0) * (at - t0) / (t1 - t0) if t1 > t0 else v1


def step_value(series: Sequence[tuple[float, float]], at: float) -> float:
    times = [t for t, _ in series]
    index = bisect.bisect_right(times, at)
    return series[index - 1][1] if index else 0.0


def tracking_lag(
    displayed: Sequence[tuple[float, float]],
    implied: Sequence[tuple[float, float]],
    start: float,
    end: float,
) -> float | None:
    window = [(t, v) for t, v in displayed if start <= t <= end]
    if len(window) < 3 or not implied:
        return None
    best: tuple[float, float] | None = None
    lag = 0.0
    while lag <= LAG_LIMIT_MS:
        error = sum(abs(v - interpolate(implied, t - lag)) for t, v in window) / len(
            window
        )
        if best is None or error < best[1] - 1e-9:
            best = (lag, error)
        lag += LAG_STEP_MS
    return best[0] if best else None


def settle_time(
    series: Sequence[tuple[float, float]], after: float
) -> tuple[float | None, float | None]:
    tail = [(t, v) for t, v in series if t >= after]
    if not tail:
        return None, None
    final = tail[-1][1]
    last_change = after
    previous = None
    for t, v in tail:
        if previous is not None and v != previous:
            last_change = t
        previous = v
    if tail[-1][0] - last_change < SETTLE_STABLE_MS:
        return None, final
    return last_change - after, final


def pan_record(
    timeline: Timeline, mark: Mapping[str, Any], page_per_viewer: float
) -> dict[str, Any]:
    start, lift, end = mark["start"], mark["lift"], mark["end"]
    touches = [
        e
        for e in timeline.events
        if e["k"] in {"pointerdown", "pointermove"}
        and e.get("type") == "touch"
        and start - 5 <= e["t"] <= lift + 5
    ]
    record: dict[str, Any] = {"kind": mark["kind"]}
    if "shift_px" in mark:
        record["shift_px"] = mark["shift_px"]
    if not touches:
        return record
    x0, y0 = touches[0]["x"], touches[0]["y"]
    slop = next(
        (e for e in touches if math.hypot(e["x"] - x0, e["y"] - y0) > PAN_SLOP_PX), None
    )
    before = timeline.last_frame_before(start, lambda frame: frame.scroll is not None)
    if slop is None or before is None or before.scroll is None:
        return record
    initial = before.scroll
    implied = [
        (e["t"], max(0.0, (y0 - e["y"])) * page_per_viewer)
        for e in touches
        if e["t"] >= slop["t"]
    ]
    implied = [(slop["t"] - 0.001, 0.0), *implied]
    displayed = [
        (t, float(v - initial)) for t, v in scroll_series(timeline, start, end)
    ]
    moved = timeline.first_frame(
        slop["t"],
        lambda frame: frame.scroll is not None and frame.scroll != initial,
        end,
    )
    record["pan_start_ms"] = moved.shown - slop["t"] if moved else None
    wheel = _first(timeline.page_events("wheel", slop["t"], end))
    record["touchmove_to_page_wheel_ms"] = _span(slop, wheel)
    finger = implied[-1][1]
    record["finger_page_px"] = round(finger, 1)
    if mark["kind"] in DRAG_KINDS:
        record["tracking_lag_ms"] = tracking_lag(
            displayed, implied, slop["t"], lift + mark.get("hold_ms", 0)
        )
        settled, final = settle_time(displayed, lift)
        final_value = (
            final if final is not None else (displayed[-1][1] if displayed else None)
        )
        record["final_scroll_px"] = final_value
        if final_value is not None and finger:
            record["scroll_ratio"] = round(final_value / finger, 3)
            record["scroll_error_px"] = round(final_value - finger, 1)
        record["settle_after_lift_ms"] = settled
    else:
        settled, final = settle_time(displayed, lift)
        record["fling_distance_px"] = (
            final if final is not None else (displayed[-1][1] if displayed else None)
        )
        record["fling_settle_ms"] = settled
    record.update(
        video_window(timeline.frames, slop["t"], lift + mark.get("hold_ms", 0) + 300)
    )
    sends = timeline.sent(start, end, "pan")
    record["messages"] = len(sends)
    record["message_delay_ms"] = message_delays(timeline, sends, start, end)
    record["viewer_touchmove_hz"] = input_rate_hz(
        [e for e in touches if e["k"] == "pointermove"]
    )
    return record


def message_delays(
    timeline: Timeline,
    sends: Sequence[Mapping[str, Any]],
    start: float,
    end: float,
) -> list[float]:
    wheels: list[tuple[float, float]] = []
    total = 0.0
    for event in timeline.page_events("wheel", start, end):
        total += float(event.get("dy", 0))
        wheels.append((event["t"], total))
    total_sent = sum(float(s["message"].get("dy", 0)) for s in sends)
    if not wheels or not total_sent or not total:
        return []
    gain = total / total_sent
    delays: list[float] = []
    cumulative = 0.0
    for send in sends:
        step = float(send["message"].get("dy", 0))
        cumulative += step
        if not step:
            continue
        wanted = abs(gain * cumulative)
        reached = next(
            (
                t
                for t, value in wheels
                if t >= send["t"] - 1 and abs(value) >= wanted - 0.5
            ),
            None,
        )
        if reached is not None:
            delays.append(reached - send["t"])
    return delays


def input_rate_hz(events: Sequence[Mapping[str, Any]]) -> float | None:
    if len(events) < 3:
        return None
    span = events[-1]["t"] - events[0]["t"]
    return round((len(events) - 1) * 1000 / span, 1) if span > 0 else None


def pans(
    timeline: Timeline, marks: Sequence[Mapping[str, Any]], page_per_viewer: float
) -> dict[str, Any]:
    records = [pan_record(timeline, mark, page_per_viewer) for mark in marks]
    drags = [r for r in records if r["kind"] == "drag"]
    flings = [r for r in records if r["kind"] == "fling"]
    keys = [
        "viewer_touchmove_hz",
        "pan_start_ms",
        "tracking_lag_ms",
        "touchmove_to_page_wheel_ms",
        "presented_fps",
        "longest_gap_ms",
        "scroll_ratio",
        "scroll_error_px",
        "settle_after_lift_ms",
    ]
    out: dict[str, Any] = {
        "drags": {key: summary(r.get(key) for r in drags) for key in keys}
    }
    out["drags"]["frame_interval_p95_ms"] = summary(
        r.get("frame_interval_ms", {}).get("p95") for r in drags
    )
    out["drags"]["stalls_over_100ms"] = summary(
        r.get("stalls_over_100ms") for r in drags
    )
    out["drags"]["messages_per_gesture"] = summary(r.get("messages") for r in drags)
    out["drags"]["message_delay_ms"] = summary(
        d for r in drags for d in r.get("message_delay_ms", [])
    )
    for kind in SHIFTED_KINDS:
        chosen = [r for r in records if r["kind"] == kind]
        if not chosen:
            continue
        out[kind] = {key: summary(r.get(key) for r in chosen) for key in keys}
        out[kind]["shift_px"] = summary(r.get("shift_px") for r in chosen)
        out[kind]["message_delay_ms"] = summary(
            d for r in chosen for d in r.get("message_delay_ms", [])
        )
    out["flings"] = {
        key: summary(r.get(key) for r in flings)
        for key in [
            "pan_start_ms",
            "fling_distance_px",
            "fling_settle_ms",
            "finger_page_px",
            "presented_fps",
            "touchmove_to_page_wheel_ms",
        ]
    }
    out["flings"]["messages_per_gesture"] = summary(r.get("messages") for r in flings)
    out["records"] = records
    return out


def wheel_record(timeline: Timeline, mark: Mapping[str, Any]) -> dict[str, Any]:
    start, last, end = mark["start"], mark["lift"], mark["end"]
    record: dict[str, Any] = {"kind": mark["kind"]}
    wheels = timeline.viewer_events("wheel", start, last + 5)
    sends = timeline.sent(start, end, "wheel")
    before = timeline.last_frame_before(start, lambda frame: frame.scroll is not None)
    if not wheels or not sends or before is None or before.scroll is None:
        return record
    initial = before.scroll
    total = sum(float(s["message"].get("dy", 0)) for s in sends)
    cumulative = 0.0
    implied = [(wheels[0]["t"] - 0.001, 0.0)]
    for send in sends:
        cumulative += float(send["message"].get("dy", 0))
        implied.append((send["t"], cumulative))
    displayed = [
        (t, float(v - initial)) for t, v in scroll_series(timeline, start, end)
    ]
    moved = timeline.first_frame(
        wheels[0]["t"],
        lambda frame: frame.scroll is not None and frame.scroll != initial,
        end,
    )
    record["scroll_start_ms"] = moved.shown - wheels[0]["t"] if moved else None
    record["tracking_lag_ms"] = tracking_lag(
        displayed, implied, wheels[0]["t"], last + 300
    )
    page_wheel = _first(timeline.page_events("wheel", wheels[0]["t"], end))
    record["viewer_wheel_to_page_wheel_ms"] = _span(wheels[0], page_wheel)
    settled, final = settle_time(displayed, last)
    final_value = (
        final if final is not None else (displayed[-1][1] if displayed else None)
    )
    record["wheel_sum_px"] = total
    record["final_scroll_px"] = final_value
    if final_value is not None and total:
        record["scroll_ratio"] = round(final_value / total, 3)
        record["scroll_error_px"] = round(final_value - total, 1)
    record["settle_after_last_wheel_ms"] = settled
    record.update(video_window(timeline.frames, wheels[0]["t"], last + 300))
    record["messages"] = len(sends)
    record["page_wheel_events"] = len(timeline.page_events("wheel", start, end))
    record["message_delay_ms"] = message_delays(timeline, sends, start, end)
    record["viewer_wheel_hz"] = input_rate_hz(wheels)
    return record


def wheels(timeline: Timeline, marks: Sequence[Mapping[str, Any]]) -> dict[str, Any]:
    records = [wheel_record(timeline, mark) for mark in marks]
    out: dict[str, Any] = {}
    keys = [
        "viewer_wheel_hz",
        "scroll_start_ms",
        "tracking_lag_ms",
        "viewer_wheel_to_page_wheel_ms",
        "presented_fps",
        "longest_gap_ms",
        "scroll_ratio",
        "scroll_error_px",
        "settle_after_last_wheel_ms",
        "messages",
        "page_wheel_events",
    ]
    for kind in ("trackpad", "notched"):
        chosen = [r for r in records if r["kind"] == kind]
        out[kind] = {key: summary(r.get(key) for r in chosen) for key in keys}
        out[kind]["frame_interval_p95_ms"] = summary(
            r.get("frame_interval_ms", {}).get("p95") for r in chosen
        )
        out[kind]["stalls_over_100ms"] = summary(
            r.get("stalls_over_100ms") for r in chosen
        )
        out[kind]["message_delay_ms"] = summary(
            d for r in chosen for d in r.get("message_delay_ms", [])
        )
    out["records"] = records
    return out


def move_delays(
    timeline: Timeline, start: float, end: float
) -> list[tuple[float, float]]:
    moves = timeline.page_events("mousemove", start, end + 3000)
    pairs: list[tuple[float, float]] = []
    cursor = 0
    for send in timeline.sent(start, end, "moves"):
        points = send["message"].get("points") or []
        if not points:
            continue
        x, y = points[-1]["x"], points[-1]["y"]
        while cursor < len(moves) and moves[cursor]["t"] < send["t"] - 1:
            cursor += 1
        for index in range(cursor, len(moves)):
            move = moves[index]
            if abs(move["x"] - x) <= 1.0 and abs(move["y"] - y) <= 1.0:
                pairs.append((send["t"], move["t"] - send["t"]))
                cursor = index
                break
    return pairs


def pointer_tracking(timeline: Timeline, mark: Mapping[str, Any]) -> dict[str, Any]:
    start, end = mark["start"], mark["end"]
    pairs = move_delays(timeline, start, end)
    delays = [delay for _, delay in pairs]
    quarter = max(1, len(delays) // 4)
    sent = timeline.sent(start, end, "moves")
    return {
        "delay_ms": summary(delays),
        "messages_sent": len(sent),
        "points_sent": sum(len(s["message"].get("points") or []) for s in sent),
        "viewer_mousemoves": len(timeline.viewer_events("pointermove", start, end)),
        "page_mousemoves": len(timeline.page_events("mousemove", start, end + 1000)),
        "matched": len(delays),
        "first_quarter_p50_ms": summary(delays[:quarter])["p50"],
        "last_quarter_p50_ms": summary(delays[-quarter:])["p50"],
    }


def mouse_drag(timeline: Timeline, mark: Mapping[str, Any]) -> dict[str, Any]:
    start, end = mark["start"], mark["end"]
    press = _first(timeline.viewer_events("mousedown", start, end))
    release = _first(timeline.viewer_events("mouseup", start, end))
    down = _first(timeline.page_events("mousedown", start, end + 3000))
    up = _first(
        timeline.page_events("mouseup", down["t"] if down else start, end + 3000)
    )
    dragged = [
        m
        for m in timeline.page_events("mousemove", start, end + 3000)
        if m.get("buttons") == 1
    ]
    pairs = move_delays(
        timeline, press["t"] if press else start, release["t"] if release else end
    )
    return {
        "press_delay_ms": _span(press, down),
        "release_delay_ms": _span(release, up),
        "move_delay_ms": summary(delay for _, delay in pairs),
        "page_moves_with_button": len(dragged),
        "phases": {
            "down": down is not None,
            "moves": bool(dragged),
            "up": up is not None,
        },
        "page_travel_px": round(dragged[-1]["x"] - dragged[0]["x"], 1)
        if len(dragged) > 1
        else 0,
    }


def typing(
    timeline: Timeline, marks: Sequence[Mapping[str, Any]], touch: bool
) -> dict[str, Any]:
    to_photon: list[float | None] = []
    to_page: list[float | None] = []
    records = []
    for mark in marks:
        kind = "beforeinput" if touch else "keydown"
        event = _first(
            [
                e
                for e in timeline.viewer_events(kind, mark["start"], mark["end"])
                if touch or e.get("key") == mark["char"]
            ]
        )
        if event is None:
            records.append({"char": mark["char"], "seen": False})
            to_photon.append(None)
            continue
        length = mark["length"]
        page = _first(
            [
                e
                for e in timeline.page_events(
                    "input", event["t"] - 5, event["t"] + 30_000
                )
                if e.get("length", 0) >= length
            ]
        )
        photon = timeline.first_frame(
            event["t"],
            lambda frame, length=length: text_reached(frame, length),
            event["t"] + 30_000,
        )
        to_page.append(_span(event, page))
        to_photon.append(photon.shown - event["t"] if photon else None)
        records.append(
            {
                "char": mark["char"],
                "seen": True,
                "to_page_ms": to_page[-1],
                "to_photon_ms": to_photon[-1],
            }
        )
    final = _first(list(reversed([e for e in timeline.page if e.get("k") == "input"])))
    return {
        "key_to_photon_ms": summary(to_photon),
        "key_to_page_input_ms": summary(to_page),
        "keys": len(marks),
        "reached_photon": sum(value is not None for value in to_photon),
        "final_length": final.get("length") if final else None,
        "records": records,
    }


def sharpness(timeline: Timeline, marks: Sequence[Mapping[str, Any]]) -> dict[str, Any]:
    still_delays: list[float | None] = []
    bytes_: list[float] = []
    tap_delays_in_flight: list[float] = []
    tap_delays_clear: list[float] = []
    for mark in marks:
        gesture = [
            s
            for s in timeline.sent(mark["start"], mark["lift"] + 5)
            if s["message"].get("type") in {"pan", "wheel"}
        ]
        end_send = gesture[-1] if gesture else None
        if end_send is None:
            continue
        draw = _first(
            [
                d
                for d in timeline.still_draws
                if d["t"] >= end_send["t"] and d["t"] <= mark["end"] + 10_000
            ]
        )
        still_delays.append(draw["t"] - end_send["t"] if draw else None)
        header = _first(
            list(
                reversed(
                    [
                        s
                        for s in timeline.stills
                        if s.get("k") == "header" and draw and s["t"] <= draw["t"]
                    ]
                )
            )
        )
        if header is not None and header.get("bytes"):
            bytes_.append(float(header["bytes"]))
        tap = _first(
            [
                s
                for s in timeline.sent(mark["lift"], mark["end"])
                if s["message"].get("type") in {"tap", "down"}
            ]
        )
        if tap is None:
            continue
        reached = _first(
            timeline.page_events("mousemove", tap["t"] - 1, mark["end"] + 10_000)
        ) or _first(
            timeline.page_events("mousedown", tap["t"] - 1, mark["end"] + 10_000)
        )
        if reached is None:
            continue
        delay = reached["t"] - tap["t"]
        if in_flight(timeline, tap["t"]):
            tap_delays_in_flight.append(delay)
        else:
            tap_delays_clear.append(delay)
    return {
        "pan_end_to_still_drawn_ms": summary(still_delays),
        "still_bytes": summary(bytes_),
        "stills_missing": sum(value is None for value in still_delays),
        "tap_transit_while_still_in_flight_ms": summary(tap_delays_in_flight),
        "tap_transit_otherwise_ms": summary(tap_delays_clear),
    }


def in_flight(timeline: Timeline, at: float) -> bool:
    current: dict[str, Any] | None = None
    received = 0
    for entry in timeline.stills:
        if entry["t"] > at:
            return current is not None and received < current.get("bytes", 0)
        if entry.get("k") == "header":
            current, received = entry, 0
        elif current is not None:
            received += int(entry.get("n", 0))
    return current is not None and received < current.get("bytes", 0)


def precision(
    layout: Mapping[str, Any],
    viewer_per_page: float,
    tap_records: Sequence[Mapping[str, Any]],
    seed: int,
    sigma_px: float = FINGER_SIGMA_PX,
    taps_per_target: int = MONTE_CARLO_TAPS,
) -> dict[str, Any]:
    targets = targets_of(layout)
    rng = random.Random(seed)
    bias: dict[str, tuple[float, float]] = {}
    for name in targets:
        errors = [
            (r["mapping_dx"], r["mapping_dy"])
            for r in tap_records
            if r.get("target") == name and "mapping_dx" in r
        ]
        if errors:
            bias[name] = (
                sum(e[0] for e in errors) / len(errors),
                sum(e[1] for e in errors) / len(errors),
            )
    out: dict[str, Any] = {
        "viewer_css_px_per_page_px": round(viewer_per_page, 4),
        "text_16px_on_viewer_css_px": round(TEXT_PX * viewer_per_page, 2),
        "text_16px_on_viewer_mm": round(TEXT_PX * viewer_per_page * CSS_PX_MM, 3),
        "finger_sigma_viewer_css_px": sigma_px,
        "taps_per_target": taps_per_target,
        "targets": {},
    }
    for name, target in sorted(targets.items(), key=lambda item: item[1].ident):
        dx, dy = bias.get(name, (0.0, 0.0))
        hits = wrong = 0
        cx, cy = target.centre
        for _ in range(taps_per_target):
            x = cx + dx + rng.gauss(0, sigma_px) / viewer_per_page
            y = cy + dy + rng.gauss(0, sigma_px) / viewer_per_page
            if target.contains(x, y):
                hits += 1
            elif any(
                other.contains(x, y) for other in targets.values() if other.name != name
            ):
                wrong += 1
        out["targets"][name] = {
            "page_px": [round(target.width, 1), round(target.height, 1)],
            "viewer_css_px": [
                round(target.width * viewer_per_page, 2),
                round(target.height * viewer_per_page, 2),
            ],
            "viewer_mm": [
                round(target.width * viewer_per_page * CSS_PX_MM, 2),
                round(target.height * viewer_per_page * CSS_PX_MM, 2),
            ],
            "mapping_bias_page_px": [round(dx, 2), round(dy, 2)]
            if name in bias
            else None,
            "hit_rate": round(hits / taps_per_target, 3),
            "wrong_target_rate": round(wrong / taps_per_target, 3),
        }
    return out


def strip_validation(timeline: Timeline, start: float, end: float) -> dict[str, Any]:
    painted_clock = {
        entry.get("clock") for entry in timeline.page if entry.get("k") == "paint"
    }
    painted_scroll = {
        entry.get("scroll") for entry in timeline.page if entry.get("k") == "paint"
    }
    frames = timeline.frames_between(start, end)
    clocks = [frame.clock for frame in frames if frame.clock is not None]
    scrolls = [frame.scroll for frame in frames if frame.scroll is not None]
    return {
        "frames": len(frames),
        "clock_decoded": len(clocks),
        "clock_in_page_paint_log": sum(clock in painted_clock for clock in clocks),
        "scroll_decoded": len(scrolls),
        "scroll_in_page_paint_log": sum(scroll in painted_scroll for scroll in scrolls),
    }
