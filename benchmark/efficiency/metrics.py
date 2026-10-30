from __future__ import annotations

import math
import statistics
from collections.abc import Mapping, Sequence
from dataclasses import asdict, dataclass

REPORT_SCHEMA = 1
MIB = 1024 * 1024
GIB = 1024 * MIB
TAB_COUNTS = (1, 5, 10, 20)
TIMED_COMMANDS = ("open", "observe", "click", "type", "fill", "get_attribute")
P95 = 0.95


@dataclass(frozen=True)
class Metric:
    name: str
    unit: str
    subject: str
    starts: str
    ends: str
    aggregate: str


BROWSER_PROCESSES = (
    "every process descended from the harness whose executable lies under the "
    "resolved browser directory: the main browser process and all its content, "
    "GPU, socket, RDD and utility processes; the automation driver is excluded"
)

METRICS: tuple[Metric, ...] = (
    Metric(
        name="cold_start_fresh_profile_ms",
        unit="ms",
        subject="one agent command that must start the browser, on a profile no "
        "browser has opened, with the identity already stored",
        starts="the open request for the first page of the set is sent to a "
        "running broker whose browser is stopped",
        ends="the broker's terminal result for that request is received",
        aggregate="one sample",
    ),
    Metric(
        name="cold_start_ms",
        unit="ms",
        subject="the same command on a profile an earlier browser has opened "
        "and closed, after the broker restarted",
        starts="as cold_start_fresh_profile_ms",
        ends="as cold_start_fresh_profile_ms",
        aggregate="median of cold_start_samples",
    ),
    Metric(
        name="phys_footprint_mib",
        unit="MiB",
        subject=BROWSER_PROCESSES,
        starts="settle_seconds after the last tab of the count finished opening",
        ends="memory_samples readings memory_interval_seconds apart",
        aggregate="median over readings of the sum over processes of "
        "proc_pid_rusage ri_phys_footprint",
    ),
    Metric(
        name="rss_mib",
        unit="MiB",
        subject=BROWSER_PROCESSES,
        starts="as phys_footprint_mib",
        ends="as phys_footprint_mib",
        aggregate="median over readings of the sum over processes of "
        "proc_pid_rusage ri_resident_size; shared pages count once per process",
    ),
    Metric(
        name="idle_cpu_percent",
        unit="percent of one core",
        subject=BROWSER_PROCESSES,
        starts="after the memory readings of a tab count, with no command in flight",
        ends="idle_seconds later",
        aggregate="user plus system CPU time consumed over the window divided by "
        "the window, times 100; a process present at only one end counts from "
        "zero or to its last reading",
    ),
    Metric(
        name="tabs_per_gib",
        unit="tabs per GiB",
        subject="phys_footprint_mib against open tab count",
        starts=f"tab counts {', '.join(str(count) for count in TAB_COUNTS)}",
        ends="the largest tab count",
        aggregate="1 GiB divided by the least-squares slope of footprint over "
        "tab count: the tabs that each further GiB holds",
    ),
    Metric(
        name="tabs_per_gib_total",
        unit="tabs per GiB",
        subject="phys_footprint_mib at the largest tab count",
        starts="as tabs_per_gib",
        ends="as tabs_per_gib",
        aggregate="the largest tab count divided by its footprint in GiB, the "
        "browser's fixed cost included",
    ),
    Metric(
        name="command_ms",
        unit="ms",
        subject="each of "
        + ", ".join(TIMED_COMMANDS)
        + " on the form page in one tab, issued in-process through the CLI's own "
        "parser and client: open navigates to a URL the tab has not loaded, "
        "observe is read, get_attribute reads a link's href",
        starts="the client connects to the broker socket",
        ends="the broker's terminal result is received; CLI process start-up "
        "and rendering are excluded",
        aggregate="median and nearest-rank p95 over command_iterations rounds, "
        "after command_warmup_rounds uncounted rounds",
    ),
)


@dataclass(frozen=True)
class HarnessSettings:
    cold_start_samples: int = 3
    settle_seconds: float = 10.0
    memory_samples: int = 3
    memory_interval_seconds: float = 2.0
    idle_seconds: float = 20.0
    command_iterations: int = 30
    command_warmup_rounds: int = 1
    tab_counts: tuple[int, ...] = TAB_COUNTS
    addons: bool = False


def definitions() -> dict[str, dict[str, str]]:
    return {
        metric.name: {key: value for key, value in asdict(metric).items()}
        for metric in METRICS
    }


def nearest_rank(samples: Sequence[float], quantile: float) -> float:
    if not samples:
        raise ValueError("no samples")
    ordered = sorted(samples)
    rank = max(1, math.ceil(quantile * len(ordered)))
    return ordered[rank - 1]


def summarize(samples: Sequence[float]) -> dict[str, object]:
    return {
        "samples": [round(sample, 1) for sample in samples],
        "median": round(statistics.median(samples), 1),
        "p95": round(nearest_rank(samples, P95), 1),
    }


def tabs_per_gib(footprint_mib_by_tabs: Mapping[int, float]) -> float | None:
    counts = sorted(footprint_mib_by_tabs)
    if len(counts) < 2:
        return None
    mean_tabs = statistics.fmean(counts)
    mean_mib = statistics.fmean(footprint_mib_by_tabs[count] for count in counts)
    covariance = sum(
        (count - mean_tabs) * (footprint_mib_by_tabs[count] - mean_mib)
        for count in counts
    )
    variance = sum((count - mean_tabs) ** 2 for count in counts)
    slope_mib = covariance / variance
    if slope_mib <= 0:
        return None
    return round(GIB / (slope_mib * MIB), 1)


def tabs_per_gib_total(footprint_mib_by_tabs: Mapping[int, float]) -> float | None:
    if not footprint_mib_by_tabs:
        return None
    largest = max(footprint_mib_by_tabs)
    return round(largest / (footprint_mib_by_tabs[largest] * MIB / GIB), 1)
