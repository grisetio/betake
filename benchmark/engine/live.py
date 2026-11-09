from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import io
import json
import os
import platform
import random
import resource
import shutil
import statistics
import subprocess
import tempfile
import time
from collections.abc import Callable, Iterator, Mapping, Sequence
from dataclasses import dataclass
from enum import StrEnum
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

from PIL import Image

from benchmark.efficiency.harness import (
    Commands,
    RunningBroker,
    _measure_commands,
    ref_for,
)
from benchmark.efficiency.metrics import MIB, HarnessSettings
from benchmark.efficiency.pages import LoopbackSite
from benchmark.efficiency.usage import (
    MacUsageReader,
    TreeUsage,
    browser_pids,
    cpu_percent,
    process_records,
)
from benchmark.engine.extract import (
    TellRuns,
    Tells,
    cadence_metrics,
    click_latencies,
    frames_per_second,
    page_frame_rate,
    tells,
)
from benchmark.engine.plan import mouse_plan
from benchmark.engine.scoring import (
    BASELINE,
    CAMOUFOX,
    CANDIDATE,
    REFERENCE,
    RESULTS_SCHEMA,
    percentile,
)
from live_web.broker import Broker
from live_web.camoufox_driver import create_or_load_identity, read_browser_build
from live_web.driver import (
    DriverFrame,
    DriverPoint,
    PointerButton,
    PointerMove,
    PointerPress,
)
from live_web.firefox_driver import (
    DRIVER_PREFS,
    GPU_PROCESS_PREF,
    PATCH_GATES,
    PATCH_MANIFEST_IN_APP,
    find_app,
    read_release,
)
from live_web.firefox_identity import firefox_presentation
from live_web.private_browsing import camoufox_browsing, firefox_browsing
from tests.firefox_build_support import (
    LAUNCH_TIMEOUT_SECONDS,
    LOG_TAIL_CHARS,
    FixtureServer,
    RunningBrowser,
    launch_environment,
    launch_prefs,
    pref_line,
    run_browser,
    stop_process_group,
)
from tests.firefox_lines import (
    IDLE_WINDOW_SECONDS,
    LOAD_SETTLE_SECONDS,
    MEMORY_AFTER_SECONDS,
    MEMORY_INTERVAL_SECONDS,
    MEMORY_SAMPLES,
    READY_PAGE,
    READY_REPORT,
    conditions,
    interleaved,
)
from tests.live_engines import (
    BROWSER_DIR_ENVS,
    FIREFOX_BUILDS,
    LIVE_PATTERN,
    BrowsingSettings,
    Engine,
    camoufox_config,
    firefox_config,
    kill_browsers_launched_under,
    release_tree_acls,
)
from tests.live_gate import gate_engine
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

if TYPE_CHECKING:
    from live_web.driver import SemanticDriver

BENCHMARK_IDENTITY: Final = dataclasses.replace(SYNTHETIC_IDENTITY, refresh_rate=120)
TAB_COUNTS: Final = (1, 20)
TABS_POLL_SECONDS: Final = 0.1
PROBE_ENGINES: Final = frozenset({Engine.FIREFOX_PATCHED})
DRIVEN_ENGINES: Final = frozenset({Engine.FIREFOX_PATCHED, Engine.CAMOUFOX})
CADENCE_PAGE: Final = "cadence.html"
CADENCE_REPORT: Final = "cadence"
CADENCE_RELEASE_REPORT: Final = "driver"
LATE_IDLE_AFTER_SECONDS: Final = 60.0
STREAM_PAGE: Final = "stream.html"
STREAM_SETTLE_SECONDS: Final = 10.0
STREAM_IDLE_SECONDS: Final = 6.0
STREAM_WARM_SECONDS: Final = 1.0
STREAM_SECONDS: Final = 10.0
STREAM_CLICKS: Final = 20
STREAM_PROBE_CSS: Final = 40.0
STREAM_PAD: Final = DriverPoint(550, 400)
STREAM_CLICK_HOLD_SECONDS: Final = 0.03
STREAM_CLICK_GAP_SECONDS: Final = (0.3, 0.5)
STREAM_TAIL_SECONDS: Final = 1.5
LIT_LEVEL: Final = 128
COMMAND_SETTINGS: Final = HarnessSettings(
    command_iterations=10, command_warmup_rounds=1
)
TELLS_PAGE: Final = "tells.html"
DETECT_PAGE: Final = "detect.html"
TELLS_STATIC_REPORT: Final = "default-static"
TELLS_DYNAMIC_REPORT: Final = "default-dynamic"
DETECT_REPORT: Final = "detect"
TELLS_REPORT_TIMEOUT_SECONDS: Final = 180.0
TELLS_DYNAMIC_AFTER_SECONDS: Final = 8.0
TELLS_SETTLE_SECONDS: Final = 2.5
TYPED_TELLS_TEXT: Final = "tells"
SCROLL_PIXELS: Final = "600"
IDENTITY_TESTS: Final = "test_camoufox_machine_identity.py"
ORIGIN_PLACEHOLDER: Final = "ORIGIN"
DEFAULT_QUIET_LIMIT_SECONDS: Final = 600.0
EME_PREF: Final = "media.eme.enabled"


class Metric(StrEnum):
    COLD_START = "cold_start"
    TABS = "tabs"
    ANIMATION = "animation"
    CADENCE = "cadence"
    STREAM = "stream"
    COMMANDS = "commands"
    TELLS = "tells"


DRIVER_METRICS: Final = frozenset({Metric.STREAM, Metric.COMMANDS, Metric.TELLS})


class BenchmarkError(RuntimeError):
    pass


@dataclass(frozen=True)
class Build:
    role: str
    browser_dir: Path
    engine: Engine

    @property
    def app(self) -> Path:
        if self.engine is Engine.CAMOUFOX:
            apps = sorted(self.browser_dir.glob("*.app"))
            if len(apps) != 1:
                raise BenchmarkError(f"expected one app in {self.browser_dir}")
            return apps[0]
        return find_app(self.browser_dir)

    def record(self) -> dict[str, object]:
        record: dict[str, object] = {
            "dir": str(self.browser_dir),
            "app": str(self.app),
            "engine": self.engine.value,
        }
        if self.engine is Engine.CAMOUFOX:
            record["version"] = read_browser_build(self.browser_dir)
            return record
        release = read_release(self.app)
        record |= {"version": release.version, "build_id": release.build_id}
        manifest = self.app / PATCH_MANIFEST_IN_APP
        record["patches"] = (
            json.loads(manifest.read_text(encoding="utf-8"))
            if manifest.is_file()
            else None
        )
        return record


def identify(role: str, browser_dir: Path) -> Build:
    browser_dir = browser_dir.resolve()
    if any(browser_dir.glob("*.app/Contents/MacOS/camoufox")):
        return Build(role, browser_dir, Engine.CAMOUFOX)
    app = find_app(browser_dir)
    patched = (app / PATCH_MANIFEST_IN_APP).is_file()
    return Build(
        role,
        browser_dir,
        Engine.FIREFOX_PATCHED if patched else Engine.FIREFOX_SIGNED,
    )


def identity_record() -> dict[str, object]:
    return BENCHMARK_IDENTITY.record()


def launch_identity() -> tuple[dict[str, str], dict[str, object | None]]:
    presentation = firefox_presentation(BENCHMARK_IDENTITY)
    variables = {
        **PATCH_GATES,
        **presentation.patch_gates,
        **presentation.environment,
    }
    return variables, {
        **presentation.prefs,
        EME_PREF: DRIVER_PREFS[EME_PREF],
        GPU_PROCESS_PREF: DRIVER_PREFS[GPU_PROCESS_PREF],
    }


def host_record() -> dict[str, object]:
    return {
        "node": platform.node(),
        "machine": platform.machine(),
        "system": platform.system(),
        "release": platform.release(),
        "mac_version": platform.mac_ver()[0],
        "cpus": os.cpu_count(),
    }


def measured_conditions(quiet_limit: float) -> dict[str, object]:
    found = conditions(quiet_limit)
    found["load_average"] = [round(value, 2) for value in os.getloadavg()]
    return found


class Recorder:
    def __init__(self, out: Path, results: dict[str, Any]) -> None:
        self.out = out
        self.results = results

    def add(
        self,
        role: str,
        round_index: int,
        metric: str,
        value: float,
        measured: Mapping[str, object],
    ) -> None:
        self.results["records"].append(
            {
                "role": role,
                "round": round_index,
                "metric": metric,
                "value": round(value, 4),
                "conditions": {
                    "at": measured["at"],
                    "load_average": measured["load_average"],
                    "displays_asleep": measured["displays_asleep"],
                    "waited_seconds": measured["waited_seconds"],
                },
            }
        )

    def save(self) -> None:
        self.out.parent.mkdir(parents=True, exist_ok=True)
        partial = self.out.with_name(f".{self.out.name}.partial")
        partial.write_text(json.dumps(self.results, indent=1, default=str) + "\n")
        partial.replace(self.out)


@contextlib.contextmanager
def scratch(prefix: str) -> Iterator[Path]:
    root = Path(tempfile.mkdtemp(prefix=prefix)).resolve()
    try:
        yield root
    finally:
        kill_browsers_launched_under(root)
        release_tree_acls(root)
        shutil.rmtree(root, ignore_errors=True)


def tree_reader(app: Path) -> Callable[[], TreeUsage]:
    reader = MacUsageReader()

    def tree() -> TreeUsage:
        return reader.read_tree(browser_pids(process_records(), os.getpid(), app))

    return tree


def tab_sampler(app: Path, late: bool) -> Callable[[], dict[str, float]]:
    tree = tree_reader(app)

    def sample() -> dict[str, float]:
        loaded = time.monotonic()

        def wait_until(offset: float) -> None:
            time.sleep(max(0.0, loaded + offset - time.monotonic()))

        def cpu_from(offset: float) -> float:
            wait_until(offset)
            before = tree()
            started = time.monotonic()
            wait_until(offset + IDLE_WINDOW_SECONDS)
            return cpu_percent(
                before.cpu_seconds_by_pid(),
                tree().cpu_seconds_by_pid(),
                time.monotonic() - started,
            )

        wait_until(LOAD_SETTLE_SECONDS)
        cpu_before = tree()
        cpu_started = time.monotonic()
        readings: list[TreeUsage] = []
        for index in range(MEMORY_SAMPLES):
            wait_until(MEMORY_AFTER_SECONDS + index * MEMORY_INTERVAL_SECONDS)
            readings.append(tree())
        wait_until(LOAD_SETTLE_SECONDS + IDLE_WINDOW_SECONDS)
        observed: dict[str, float] = {
            "memory_mib": statistics.median(r.phys_footprint_bytes for r in readings)
            / MIB,
            "processes": len(readings[-1].processes),
            "cpu_idle": cpu_percent(
                cpu_before.cpu_seconds_by_pid(),
                tree().cpu_seconds_by_pid(),
                time.monotonic() - cpu_started,
            ),
        }
        if late:
            observed["cpu_idle_late"] = cpu_from(LATE_IDLE_AFTER_SECONDS)
        return observed

    return sample


def wait_served(site: LoopbackSite, paths: Sequence[str], since: int) -> None:
    deadline = time.monotonic() + LAUNCH_TIMEOUT_SECONDS
    while not set(paths) <= set(site.served[since:]):
        if time.monotonic() > deadline:
            missing = sorted(set(paths) - set(site.served[since:]))
            raise TimeoutError(f"{len(missing)} of {len(paths)} tabs never loaded")
        time.sleep(TABS_POLL_SECONDS)


def opened_tabs(
    app: Path,
    site: LoopbackSite,
    urls: Sequence[str],
    variables: Mapping[str, str],
    prefs: Mapping[str, object | None],
    sample: Callable[[], dict[str, float]],
) -> dict[str, float]:
    with scratch("lwe-tabs-") as root:
        profile = root / "profile"
        profile.mkdir()
        (profile / "user.js").write_text(
            "\n".join(
                pref_line(name, value)
                for name, value in launch_prefs(
                    site.base_url, site.base_url, None, False, {}, prefs
                ).items()
            )
            + "\n"
        )
        log_path = root / "browser.log"
        since = len(site.served)
        with log_path.open("wb") as log:
            process = subprocess.Popen(
                [
                    str(app / "Contents" / "MacOS" / "firefox"),
                    "-headless",
                    "-no-remote",
                    "-profile",
                    str(profile),
                    *urls,
                ],
                env=launch_environment(root, variables),
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
            try:
                wait_served(
                    site, [url.removeprefix(site.base_url) for url in urls], since
                )
                return sample()
            except TimeoutError as timeout:
                log_tail = log_path.read_text(errors="replace")[-LOG_TAIL_CHARS:]
                raise BenchmarkError(f"{timeout}; log tail:\n{log_tail}") from timeout
            finally:
                stop_process_group(process)


async def click_pad(driver: SemanticDriver, tab: str) -> None:
    await driver.forward_input(tab, PointerMove(STREAM_PAD))
    await driver.forward_input(tab, PointerPress(STREAM_PAD, PointerButton.LEFT, True))
    await asyncio.sleep(STREAM_CLICK_HOLD_SECONDS)
    await driver.forward_input(tab, PointerPress(STREAM_PAD, PointerButton.LEFT, False))


def released_cadence(running: RunningBrowser) -> object:
    with running.server.condition:
        running.server.reports[CADENCE_RELEASE_REPORT].append({})
        running.server.condition.notify_all()
    return running.server.wait_for(CADENCE_REPORT, LAUNCH_TIMEOUT_SECONDS)


def animation_sampler(app: Path) -> Callable[[RunningBrowser], dict[str, object]]:
    tree = tree_reader(app)

    def sample(_running: RunningBrowser) -> dict[str, object]:
        time.sleep(LOAD_SETTLE_SECONDS)
        before = tree()
        started = time.monotonic()
        time.sleep(IDLE_WINDOW_SECONDS)
        return {
            "cpu": cpu_percent(
                before.cpu_seconds_by_pid(),
                tree().cpu_seconds_by_pid(),
                time.monotonic() - started,
            )
        }

    return sample


def driver_for(build: Build, root: Path) -> SemanticDriver:
    settings = BrowsingSettings(
        profile_dir=root / "profile",
        profile_authority_path=root / "profile-authority.json",
        ignore_https_errors=False,
        disable_addons=True,
        idle_stop_seconds=0,
    )
    if build.engine is Engine.CAMOUFOX:
        create_or_load_identity(settings.profile_dir / "identity.json")
        return camoufox_browsing(
            camoufox_config(build.browser_dir, settings), idle_stop_seconds=0
        )
    config = firefox_config(FIREFOX_BUILDS[build.engine], build.browser_dir, settings)
    if build.engine is Engine.FIREFOX_PATCHED:
        config = dataclasses.replace(config, machine_identity=BENCHMARK_IDENTITY)
    return firefox_browsing(config, idle_stop_seconds=0)


def without_origin(value: Any, origin: str) -> Any:
    return json.loads(json.dumps(value).replace(origin, ORIGIN_PLACEHOLDER))


def document_headers(server: FixtureServer, page: str) -> dict[str, str]:
    with server.condition:
        for path, headers in server.requests:
            if path.split("?", 1)[0] == f"/{page}":
                return dict(headers)
    return {}


def latest_report(server: FixtureServer, name: str) -> Any:
    with server.condition:
        reports = server.reports[name]
        return reports[-1] if reports else None


def self_cpu_seconds() -> float:
    own = resource.getrusage(resource.RUSAGE_SELF)
    return own.ru_utime + own.ru_stime


def frame_is_lit(frame: DriverFrame, viewport: tuple[float, float]) -> bool:
    image = Image.open(io.BytesIO(frame.jpeg))
    image.draft("L", (max(1, image.width // 8), max(1, image.height // 8)))
    grey = image.convert("L")
    x = min(grey.width - 1, int(STREAM_PROBE_CSS / viewport[0] * grey.width))
    y = min(grey.height - 1, int(STREAM_PROBE_CSS / viewport[1] * grey.height))
    level = grey.getpixel((x, y))
    return isinstance(level, int | float) and level > LIT_LEVEL


class Runner:
    def __init__(
        self,
        builds: Mapping[str, Build],
        recorder: Recorder,
        *,
        rounds: int,
        tell_runs: int,
        metrics: Sequence[Metric],
        quiet_limit: float,
        log: Callable[[str], None],
    ) -> None:
        self.builds = builds
        self.recorder = recorder
        self.rounds = rounds
        self.tell_runs = tell_runs
        self.metrics = metrics
        self.quiet_limit = quiet_limit
        self.log = log
        self.variables, self.prefs = launch_identity()

    def conditions(self) -> dict[str, object]:
        return measured_conditions(self.quiet_limit)

    def efficiency(self, work: Path) -> None:
        compared = [role for role in (CANDIDATE, BASELINE) if role in self.builds]
        for build in (self.builds[role] for role in compared):
            if Metric.COLD_START in self.metrics:
                self.reused_profile(build, work)
        with LoopbackSite() as site:
            for round_index, role in interleaved(compared, self.rounds):
                build = self.builds[role]
                self.log(f"round {round_index + 1}/{self.rounds}: {role}")
                if Metric.COLD_START in self.metrics:
                    self.cold_start(build, round_index, work)
                if Metric.TABS in self.metrics:
                    for tabs in TAB_COUNTS:
                        self.tabs(build, round_index, site, tabs)
                if Metric.ANIMATION in self.metrics:
                    self.animation(build, round_index)
                if Metric.CADENCE in self.metrics:
                    self.cadence(build, round_index)
                if Metric.STREAM in self.metrics and driven(build):
                    asyncio.run(self.stream(build, round_index))
                if Metric.COMMANDS in self.metrics and driven(build):
                    self.commands(build, round_index, site)
                self.recorder.save()

    def reused_profile(self, build: Build, work: Path) -> None:
        profile = work / f"reused-{build.role}"
        profile.mkdir(parents=True)
        run_browser(
            build.app,
            variables=self.variables,
            page=READY_PAGE,
            wait_for=READY_REPORT,
            steps=None,
            prefs=self.prefs,
            profile=profile,
        )

    def cold_start(self, build: Build, round_index: int, work: Path) -> None:
        for metric, profile in (
            ("cold_start_fresh", None),
            ("cold_start_reused", work / f"reused-{build.role}"),
        ):
            measured = self.conditions()
            result = run_browser(
                build.app,
                variables=self.variables,
                page=READY_PAGE,
                wait_for=READY_REPORT,
                steps=None,
                prefs=self.prefs,
                profile=profile,
            )
            self.recorder.add(
                build.role, round_index, metric, result.ready_seconds, measured
            )

    def tabs(
        self, build: Build, round_index: int, site: LoopbackSite, tabs: int
    ) -> None:
        measured = self.conditions()
        observed = opened_tabs(
            build.app,
            site,
            [site.tab_url(tab) for tab in range(tabs)],
            self.variables,
            self.prefs,
            tab_sampler(build.app, late=tabs == 1),
        )
        add = self.recorder.add
        add(build.role, round_index, f"memory_{tabs}", observed["memory_mib"], measured)
        add(
            build.role,
            round_index,
            f"processes_{tabs}",
            observed["processes"],
            measured,
        )
        add(build.role, round_index, f"cpu_idle_{tabs}", observed["cpu_idle"], measured)
        if "cpu_idle_late" in observed:
            add(
                build.role,
                round_index,
                f"cpu_idle_{tabs}_late",
                observed["cpu_idle_late"],
                measured,
            )

    def animation(self, build: Build, round_index: int) -> None:
        measured = self.conditions()
        result = run_browser(
            build.app,
            variables=self.variables,
            page="cadence.html?animate",
            wait_for="animate",
            steps=None,
            prefs=self.prefs,
            during=animation_sampler(build.app),
        )
        observed = result.observed
        assert isinstance(observed, dict)
        self.recorder.add(
            build.role, round_index, "cpu_anim_1", observed["cpu"], measured
        )

    def cadence(self, build: Build, round_index: int) -> None:
        measured = self.conditions()
        probed = build.engine in PROBE_ENGINES
        result = run_browser(
            build.app,
            variables=self.variables,
            page=CADENCE_PAGE,
            wait_for=CADENCE_REPORT if probed else READY_REPORT,
            steps=mouse_plan() if probed else None,
            prefs=self.prefs,
            during=None if probed else released_cadence,
        )
        driver = result.reports.get(CADENCE_RELEASE_REPORT) or {}
        if "error" in driver:
            raise BenchmarkError(f"the probe failed: {driver['error']}")
        found = cadence_metrics(
            result.reports["cadence"], BENCHMARK_IDENTITY.refresh_rate
        )
        for metric, value in found.items():
            self.recorder.add(build.role, round_index, metric, value, measured)

    async def stream(self, build: Build, round_index: int) -> None:
        measured = await asyncio.to_thread(self.conditions)
        with scratch("lwe-stream-") as root, FixtureServer() as server:
            found = await self.streamed(build, root, server)
        for metric, value in found.items():
            self.recorder.add(build.role, round_index, metric, value, measured)

    async def streamed(
        self, build: Build, root: Path, server: FixtureServer
    ) -> dict[str, float]:
        driver = driver_for(build, root)
        tree = tree_reader(build.app)
        frames: list[tuple[float, bool, int]] = []
        quiet: list[tuple[float, bool, int]] = []
        downs: list[tuple[Any, ...]] = []
        counts: list[tuple[float, float]] = []
        idle_window = stream_window = (0.0, 0.0)
        await driver.start()
        try:
            tab = (await driver.create_tab(f"{server.base_url}/{STREAM_PAGE}")).tab_id
            size = await asyncio.to_thread(
                server.wait_for, "ready", LAUNCH_TIMEOUT_SECONDS
            )
            viewport = (float(size[0]), float(size[1]))
            await click_pad(driver, tab)
            await asyncio.sleep(STREAM_SETTLE_SECONDS)
            with server.condition:
                server.reports["down"].clear()
            before = await asyncio.to_thread(tree)
            started = time.monotonic()
            idle_window = (time.time() * 1000, idle_window[1])
            await asyncio.sleep(STREAM_IDLE_SECONDS)
            idle_window = (idle_window[0], time.time() * 1000)
            idle = cpu_percent(
                before.cpu_seconds_by_pid(),
                (await asyncio.to_thread(tree)).cpu_seconds_by_pid(),
                time.monotonic() - started,
            )

            def on_frame(frame: DriverFrame) -> None:
                frames.append(
                    (time.time() * 1000, frame_is_lit(frame, viewport), len(frame.jpeg))
                )

            async with driver.stream_tab(tab, on_frame):
                await asyncio.sleep(STREAM_WARM_SECONDS)
                frames.clear()
                before = await asyncio.to_thread(tree)
                own_before = self_cpu_seconds()
                started = time.monotonic()
                stream_window = (time.time() * 1000, stream_window[1])
                await asyncio.sleep(STREAM_SECONDS)
                stream_window = (stream_window[0], time.time() * 1000)
                elapsed = time.monotonic() - started
                streaming = cpu_percent(
                    before.cpu_seconds_by_pid(),
                    (await asyncio.to_thread(tree)).cpu_seconds_by_pid(),
                    elapsed,
                )
                receiver = 100 * (self_cpu_seconds() - own_before) / elapsed
                quiet = list(frames)
                for _ in range(STREAM_CLICKS):
                    await click_pad(driver, tab)
                    await asyncio.sleep(random.uniform(*STREAM_CLICK_GAP_SECONDS))
                await asyncio.sleep(STREAM_TAIL_SECONDS)
            with server.condition:
                downs = [tuple(down) for down in server.reports["down"]]
                counts = [(float(at), float(n)) for at, n in server.reports["frames"]]
        finally:
            await driver.stop()
        trusted = [
            (float(at), bool(lit)) for at, is_trusted, lit in downs if is_trusted
        ]
        clicks = click_latencies(trusted, [(at, lit) for at, lit, _ in frames])
        if not clicks.latencies_ms or not quiet:
            raise BenchmarkError(f"{build.role} streamed no frame showing a click")
        rates = {
            "stream_page_fps_idle": page_frame_rate(counts, *idle_window),
            "stream_page_fps_streaming": page_frame_rate(counts, *stream_window),
        }
        return {
            **{name: rate for name, rate in rates.items() if rate is not None},
            "stream_fps": frames_per_second([at for at, _, _ in quiet]),
            "stream_down_to_frame_p50": percentile(clicks.latencies_ms, 0.5),
            "stream_down_to_frame_p95": percentile(clicks.latencies_ms, 0.95),
            "stream_cpu_idle": idle,
            "stream_cpu_streaming": streaming,
            "stream_cost": streaming - idle,
            "stream_receiver_cpu": receiver,
            "stream_frame_kb": statistics.median(size for _, _, size in quiet) / 1000,
            "stream_unseen_clicks": float(clicks.unseen + STREAM_CLICKS - len(trusted)),
        }

    def commands(self, build: Build, round_index: int, site: LoopbackSite) -> None:
        measured = self.conditions()
        with scratch("lwe-") as root:
            broker = Broker(root / "broker.sock", driver=driver_for(build, root))
            with RunningBroker(broker):
                timings = _measure_commands(
                    Commands(root / "broker.sock"), site, COMMAND_SETTINGS
                )
        for name, timing in timings.items():
            for statistic in ("median", "p95"):
                value = timing[statistic]
                assert isinstance(value, float)
                self.recorder.add(
                    build.role,
                    round_index,
                    f"command_{name}_{statistic}",
                    value,
                    measured,
                )

    def tells(self) -> None:
        if REFERENCE not in self.builds:
            raise BenchmarkError("tells need a reference build")
        roles = [
            role
            for role in (REFERENCE, CANDIDATE, BASELINE, CAMOUFOX)
            if role in self.builds and (role == REFERENCE or driven(self.builds[role]))
        ]
        runs = {role: TellRuns() for role in roles}
        for round_index, role in interleaved(roles, self.tell_runs):
            self.log(f"tells {round_index + 1}/{self.tell_runs}: {role}")
            build = self.builds[role]
            if role == REFERENCE:
                self.undriven_tells(build, runs[role])
            else:
                self.driven_tells(build, runs[role])
        measured: dict[str, Any] = {}
        for role in roles:
            if role == REFERENCE:
                continue
            failures = self.consistency(self.builds[role])
            found: Tells = tells(
                runs[role],
                runs[REFERENCE],
                BENCHMARK_IDENTITY.refresh_rate,
                failures,
            )
            measured[role] = found.record()
        measured["runs"] = {
            role: dataclasses.asdict(found) for role, found in runs.items()
        }
        self.recorder.results["tells"] = measured
        self.recorder.save()

    def undriven_tells(self, build: Build, runs: TellRuns) -> None:
        def collect(running: RunningBrowser) -> dict[str, object]:
            time.sleep(TELLS_DYNAMIC_AFTER_SECONDS)
            return {
                "dynamic": latest_report(running.server, TELLS_DYNAMIC_REPORT),
                "headers": document_headers(running.server, TELLS_PAGE),
            }

        measured = self.conditions()
        result = run_browser(
            build.app,
            variables=self.variables,
            page=TELLS_PAGE,
            wait_for=TELLS_STATIC_REPORT,
            steps=None,
            prefs=self.prefs,
            during=collect,
        )
        observed = result.observed
        assert isinstance(observed, dict)
        runs.static.append(
            without_origin(result.reports[TELLS_STATIC_REPORT], result.origin)
        )
        runs.dynamic.append(without_origin(observed["dynamic"], result.origin))
        runs.headers.append(observed["headers"])
        detect = run_browser(
            build.app,
            variables=self.variables,
            page=DETECT_PAGE,
            wait_for=DETECT_REPORT,
            steps=None,
            prefs=self.prefs,
        )
        runs.detect.append(without_origin(detect.reports[DETECT_REPORT], detect.origin))
        self.record_tells_conditions(build, measured, detect.ready_seconds)

    def record_tells_conditions(
        self, build: Build, measured: Mapping[str, object], detect_seconds: float
    ) -> None:
        self.recorder.results.setdefault("tells_conditions", []).append(
            {"role": build.role, "detect_seconds": detect_seconds, **measured}
        )

    def driven_tells(self, build: Build, runs: TellRuns) -> None:
        measured = self.conditions()
        with scratch("lwe-") as root, FixtureServer() as server:
            socket_path = root / "broker.sock"
            with RunningBroker(Broker(socket_path, driver=driver_for(build, root))):
                commands = Commands(socket_path)
                commands.run(0, "open", f"{server.base_url}/{TELLS_PAGE}")
                static = server.wait_for(
                    TELLS_STATIC_REPORT, TELLS_REPORT_TIMEOUT_SECONDS
                )
                _, observed = commands.run(0, "read")
                content = str(observed.result.get("content", ""))
                commands.run(0, "click", ref_for(content, "Target"))
                commands.run(0, "type", ref_for(content, "Field"), TYPED_TELLS_TEXT)
                commands.run(0, "scroll", "down", SCROLL_PIXELS)
                time.sleep(TELLS_SETTLE_SECONDS)
                dynamic = latest_report(server, TELLS_DYNAMIC_REPORT)
                headers = document_headers(server, TELLS_PAGE)
                opened = time.monotonic()
                commands.run(0, "open", f"{server.base_url}/{DETECT_PAGE}")
                detect = server.wait_for(DETECT_REPORT, TELLS_REPORT_TIMEOUT_SECONDS)
                detect_seconds = time.monotonic() - opened
            origin = server.base_url
        runs.static.append(without_origin(static, origin))
        runs.dynamic.append(without_origin(dynamic, origin))
        runs.headers.append(headers)
        runs.detect.append(without_origin(detect, origin))
        self.record_tells_conditions(build, measured, detect_seconds)

    def consistency(self, build: Build) -> list[str]:
        self.log(f"identity consistency: {build.role}")
        result = gate_engine(
            build.engine.value,
            IDENTITY_TESTS,
            {**os.environ, BROWSER_DIR_ENVS[build.engine]: str(build.browser_dir)},
        )
        if not result.outcomes:
            raise BenchmarkError(
                f"the identity tests reported nothing for {build.role}"
                f" (exit {result.exit_code})"
            )
        return [
            entry.test
            for entry in result.outcomes
            if entry.outcome in {"failed", "error"}
        ]

    def gate(self) -> None:
        build = self.builds[CANDIDATE]
        self.log("gate suite: candidate")
        result = gate_engine(
            build.engine.value,
            LIVE_PATTERN,
            {**os.environ, BROWSER_DIR_ENVS[build.engine]: str(build.browser_dir)},
        )
        self.recorder.results["gate"] = {
            "engine": build.engine.value,
            "passed": result.passed_gate,
            "summary": result.summary(),
            "problems": [entry.test for entry in result.problems],
        }
        self.recorder.save()


def driven(build: Build) -> bool:
    return build.engine in DRIVEN_ENGINES


def undriven_metrics(
    builds: Mapping[str, Build], metrics: Sequence[Metric]
) -> dict[str, list[str]]:
    return {
        role: [metric.value for metric in metrics if metric in DRIVER_METRICS]
        for role, build in builds.items()
        if role != REFERENCE and not driven(build)
    }


def new_results(
    builds: Mapping[str, Build], argv: Sequence[str], quiet_limit: float
) -> dict[str, Any]:
    return {
        "schema": RESULTS_SCHEMA,
        "command": list(argv),
        "identity": identity_record(),
        "host": host_record(),
        "builds": {role: build.record() for role, build in builds.items()},
        "started": measured_conditions(quiet_limit),
        "records": [],
        "tells": {},
        "gate": None,
    }


def run(
    builds: Mapping[str, Build],
    out: Path,
    argv: Sequence[str],
    *,
    rounds: int,
    tell_runs: int,
    metrics: Sequence[Metric],
    gate: bool,
    quiet_limit: float = DEFAULT_QUIET_LIMIT_SECONDS,
    log: Callable[[str], None] = print,
) -> dict[str, Any]:
    recorder = Recorder(out, new_results(builds, argv, quiet_limit))
    recorder.results["undriven"] = undriven_metrics(builds, metrics)
    recorder.save()
    runner = Runner(
        builds,
        recorder,
        rounds=rounds,
        tell_runs=tell_runs,
        metrics=metrics,
        quiet_limit=quiet_limit,
        log=log,
    )
    with scratch("lwe-engine-") as work:
        runner.efficiency(work)
    if Metric.TELLS in metrics:
        runner.tells()
    if gate:
        runner.gate()
    recorder.results["finished"] = measured_conditions(quiet_limit)
    recorder.save()
    return recorder.results
