from __future__ import annotations

import contextlib
import dataclasses
import json
import os
import platform
import shutil
import statistics
import subprocess
import tempfile
import time
from collections.abc import Callable, Iterator, Mapping, Sequence
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

from benchmark.binaries import Binaries, binaries
from benchmark.broker import IsolatedBroker
from benchmark.efficiency.harness import (
    Commands,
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
from benchmark.engine.builds import (
    BENCHMARK_IDENTITY,
    BROWSER_DIR_ENVS,
    EXECUTABLE_IN_APP,
    REFRESH_RATE,
    BenchmarkError,
    Build,
    Engine,
    identity_record,
    launch_identity,
)
from benchmark.engine.device import (
    DEVICE_PAGE,
    IDENTITY_RECORD,
    IDENTITY_REFRESH_RATE,
    device_page,
    device_sample,
    identity_failures,
)
from benchmark.engine.extract import (
    TellRuns,
    Tells,
    cadence_metrics,
    tells,
)
from benchmark.engine.firefox_launch import (
    LAUNCH_TIMEOUT_SECONDS,
    LOG_TAIL_CHARS,
    QUIET_SERVICE_PREFS,
    FixtureServer,
    RunningBrowser,
    kill_browsers_launched_under,
    launch_environment,
    launch_prefs,
    loopback_only_prefs,
    pref_line,
    release_tree_acls,
    run_browser,
    stop_process_group,
)
from benchmark.engine.host import (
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
from benchmark.engine.metrics import DEFAULT_QUIET_LIMIT_SECONDS, Metric
from benchmark.engine.plan import mouse_plan
from benchmark.engine.scoring import (
    BASELINE,
    CANDIDATE,
    REFERENCE,
    RESULTS_SCHEMA,
)
from benchmark.engine.stream import receiver_seconds, streamed
from benchmark.isolation import RELEASE_LINE_ENV
from tests.outside_requests import outside_requests

if TYPE_CHECKING:
    from tests.live_gate import EngineResult

TAB_COUNTS: Final = (1, 20)
TABS_POLL_SECONDS: Final = 0.1
PROBE_ENGINES: Final = frozenset({Engine.FIREFOX_PATCHED})
DRIVEN_ENGINES: Final = frozenset({Engine.FIREFOX_PATCHED})
CADENCE_PAGE: Final = "cadence.html"
CADENCE_REPORT: Final = "cadence"
CADENCE_RELEASE_REPORT: Final = "driver"
LATE_IDLE_AFTER_SECONDS: Final = 60.0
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
LIVE_PATTERN: Final = "test_live_*.py"
ORIGIN_PLACEHOLDER: Final = "ORIGIN"


DRIVER_METRICS: Final = frozenset({Metric.STREAM, Metric.COMMANDS, Metric.TELLS})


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


def tree_reader(*launched_from: Path) -> Callable[[], TreeUsage]:
    reader = MacUsageReader()

    def tree() -> TreeUsage:
        records = process_records()
        pids = {
            pid
            for directory in launched_from
            for pid in browser_pids(records, os.getpid(), directory)
        }
        return reader.read_tree(sorted(pids))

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
                    str(app / EXECUTABLE_IN_APP),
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
        binaries: Binaries | None = None,
    ) -> None:
        self.builds = builds
        self.binaries = binaries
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
                    self.stream(build, round_index)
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
        found = cadence_metrics(result.reports["cadence"], REFRESH_RATE)
        for metric, value in found.items():
            self.recorder.add(build.role, round_index, metric, value, measured)

    def stream(self, build: Build, round_index: int) -> None:
        measured = self.conditions()
        with FixtureServer() as server, self.driven_broker(build) as broker:
            found = streamed(
                build,
                broker_commands(broker),
                server,
                tree_reader(broker.data_dir, build.app),
                receiver_seconds(broker.pid),
            )
        for metric, value in found.items():
            self.recorder.add(build.role, round_index, metric, value, measured)

    def driven_broker(
        self,
        build: Build,
        machine_identity: Mapping[str, object] = BENCHMARK_IDENTITY,
    ) -> IsolatedBroker:
        if self.binaries is None:
            raise BenchmarkError("the run named no betake binaries")
        return IsolatedBroker(
            browser_dir=build.browser_dir,
            addon_path=None,
            binaries=self.binaries,
            machine_identity=machine_identity,
            disable_addons=True,
            refuse_nonlocal_connections=True,
            firefox_prefs={
                **QUIET_SERVICE_PREFS,
                **loopback_only_prefs(outside_requests().port),
            },
            release_line=build.release_line,
        )

    def commands(self, build: Build, round_index: int, site: LoopbackSite) -> None:
        measured = self.conditions()
        with self.driven_broker(build) as broker:
            timings = _measure_commands(broker_commands(broker), site, COMMAND_SETTINGS)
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
            for role in (REFERENCE, CANDIDATE, BASELINE)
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
                REFRESH_RATE,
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
        with FixtureServer() as server:
            with self.driven_broker(build) as broker:
                commands = broker_commands(broker)
                commands.run(0, "open", f"{server.base_url}/{TELLS_PAGE}")
                static = server.wait_for(
                    TELLS_STATIC_REPORT, TELLS_REPORT_TIMEOUT_SECONDS
                )
                _, observed = commands.run(0, "read")
                content = str(observed.get("content", ""))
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
        with (
            FixtureServer(pages={DEVICE_PAGE: device_page()}) as server,
            self.driven_broker(build, IDENTITY_RECORD) as broker,
        ):
            sample = device_sample(broker_commands(broker), server)
        return identity_failures(sample, IDENTITY_REFRESH_RATE)

    def gate(self) -> None:
        build = self.builds[CANDIDATE]
        self.log("gate suite: candidate")
        result = gate_engine(
            build.engine.value,
            LIVE_PATTERN,
            gate_environment(build),
        )
        self.recorder.results["gate"] = {
            "engine": build.engine.value,
            "passed": result.passed_gate,
            "summary": result.summary(),
            "problems": [entry.test for entry in result.problems],
        }
        self.recorder.save()


def gate_environment(build: Build) -> dict[str, str]:
    environment = {
        **os.environ,
        BROWSER_DIR_ENVS[build.engine]: str(build.browser_dir),
    }
    environment.pop(RELEASE_LINE_ENV, None)
    if build.release_line is not None:
        environment[RELEASE_LINE_ENV] = build.release_line.value
    return environment


def gate_engine(engine: str, pattern: str, environ: Mapping[str, str]) -> EngineResult:
    from tests.live_gate import gate_engine as live_gate

    return live_gate(engine, pattern, environ)


def driven(build: Build) -> bool:
    return build.engine in DRIVEN_ENGINES


def broker_commands(broker: IsolatedBroker) -> Commands:
    return Commands(broker.cli, broker.agent_environment(), broker.data_dir)


def needs_binaries(builds: Mapping[str, Build], metrics: Sequence[Metric]) -> bool:
    return bool(DRIVER_METRICS & set(metrics)) and any(
        driven(build) for role, build in builds.items() if role != REFERENCE
    )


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
        binaries=binaries() if needs_binaries(builds, metrics) else None,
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
