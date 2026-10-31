from __future__ import annotations

import argparse
import importlib
import importlib.util
import json
import os
import signal
import socket
import subprocess
import sys
import tempfile
import time
import traceback
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from types import ModuleType
from typing import Any

import benchmark
from benchmark.timer_settings import display
from benchmark.timer_settings.bidi import BiDi, native_mouse_script
from benchmark.timer_settings.launch import (
    SETTINGS,
    Context,
    Launched,
    Setting,
    command,
    firefox_arguments,
    remove_tree,
)
from benchmark.timer_settings.timing import callback_timing

CPU_WINDOW_S = 10.0
SETTLE_S = 5.0
PROBE_COUNT = 200
STATE_POLL_S = 30.0
MEASUREMENT_PREFS: dict[str, object] = {"privacy.reduceTimerPrecision": False}


@dataclass(frozen=True)
class Config:
    context: Context
    setting: Setting

    @property
    def label(self) -> str:
        return f"{self.context}:{self.setting.label}"

    @property
    def probes_timers(self) -> bool:
        return not (
            self.setting.prefs or self.setting.app_nap_disabled or self.setting.env
        )


def parse_config(text: str) -> Config:
    context, _, setting = text.partition(":")
    if setting not in SETTINGS:
        raise argparse.ArgumentTypeError(f"unknown setting in {text}")
    if context == "shell":
        if SETTINGS[setting].legacy_timers:
            raise argparse.ArgumentTypeError(f"{text}: LegacyTimers needs a job")
        return Config("shell", SETTINGS[setting])
    if context == "interactive":
        return Config("interactive", SETTINGS[setting])
    raise argparse.ArgumentTypeError(f"unknown context in {text}")


def load_file(path: Path, name: str) -> ModuleType:
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise ImportError(path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


class Tools:
    def __init__(self, e16: Path | None, e6: Path) -> None:
        if e16 is not None and str(e16 / "benchmark") not in benchmark.__path__:
            benchmark.__path__.append(str(e16 / "benchmark"))
        self.analysis = importlib.import_module("benchmark.frame_cadence.analysis")
        self.engines = importlib.import_module("benchmark.frame_cadence.engines")
        self.plan = importlib.import_module("benchmark.frame_cadence.plan")
        self.server = importlib.import_module("benchmark.frame_cadence.server")
        self.honest = load_file(
            e6 / "prototypes/honest-firefox/honest.py", "e17_e6_honest"
        )


@dataclass
class Env:
    tools: Tools
    firefox: Path
    probe: Path
    site: Any
    work: Path


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def firefox_prefs(tools: Tools, setting: Setting) -> dict[str, object]:
    _, identity = tools.engines.firefox_identity(2)
    terms = {
        **tools.engines.FIREFOX_ACCEPTED_TERMS,
        "termsofuse.acceptedDate": str(int(time.time() * 1000)),
    }
    return {
        **tools.honest.LOOPBACK_ONLY_PREFS,
        **tools.honest.QUIET_STARTUP_PREFS,
        **identity,
        **tools.engines.FIREFOX_FAKE_MEDIA,
        **terms,
        **MEASUREMENT_PREFS,
        **setting.prefs,
    }


def launch_env(tools: Tools, home: Path, setting: Setting) -> dict[str, str]:
    identity, _ = tools.engines.firefox_identity(2)
    return {
        "PATH": "/usr/bin:/bin:/usr/sbin",
        "HOME": os.environ["HOME"],
        "TMPDIR": os.environ.get("TMPDIR", "/tmp"),
        "CFFIXED_USER_HOME": str(home),
        "MOZ_CRASHREPORTER_DISABLE": "1",
        "MOZ_REMOTE_ALLOW_SYSTEM_ACCESS": "1",
        **identity,
        **setting.env,
    }


class FirefoxRun:
    def __init__(self, env: Env, config: Config, root: Path, run: str) -> None:
        profile = root / "profile"
        profile.mkdir(parents=True)
        prefs = firefox_prefs(env.tools, config.setting)
        (profile / "user.js").write_text(
            "\n".join(env.tools.honest.pref_line(k, v) for k, v in prefs.items()) + "\n"
        )
        home = root / "home"
        home.mkdir()
        port = free_port()
        executable = env.firefox / "Contents" / "MacOS" / "firefox"
        argv = firefox_arguments(
            config.setting,
            executable,
            [
                "-no-remote",
                "-profile",
                str(profile),
                "-headless",
                "--remote-debugging-port",
                str(port),
                "about:blank",
            ],
        )
        self.launched = Launched(
            config.context,
            command(config.setting, argv, env.probe),
            launch_env(env.tools, home, config.setting),
            root / "log.txt",
            root,
            run,
            config.setting.legacy_timers,
        )
        self.root_pid = self.launched.pid()
        self.bidi = BiDi(port)
        self.bidi.command("session.new", {"capabilities": {}})
        tree = self.bidi.command("browsingContext.getTree", {})
        self.tabs = [c["url"] for c in tree["contexts"]]
        self.context_id = tree["contexts"][0]["context"]
        chrome = self.bidi.command("browsingContext.getTree", {"moz:scope": "chrome"})
        self.chrome_id = chrome["contexts"][0]["context"]
        self._honest = env.tools.honest

    def pids(self) -> list[int]:
        return self._honest.process_tree(self.root_pid)

    def navigate(self, url: str) -> None:
        self.bidi.command(
            "browsingContext.navigate",
            {"context": self.context_id, "url": url, "wait": "none"},
        )

    def close(self) -> None:
        try:
            self.bidi.close()
        finally:
            self.launched.stop()


def cpu_percent(
    honest: ModuleType, pids_of: Callable[[], list[int]], seconds: float
) -> float:
    before = honest.usage(pids_of())
    started = time.monotonic()
    time.sleep(seconds)
    after = honest.usage(pids_of())
    return 100 * (after.cpu_seconds - before.cpu_seconds) / (time.monotonic() - started)


def with_firefox(
    env: Env, config: Config, run: str, body: Callable[[FirefoxRun], dict[str, Any]]
) -> dict[str, Any]:
    root = Path(tempfile.mkdtemp(prefix="ff-", dir=env.work))
    session: FirefoxRun | None = None
    try:
        session = FirefoxRun(env, config, root, run)
        return body(session)
    finally:
        if session is not None:
            session.close()
        remove_tree(root)


def cadence(env: Env, config: Config, run: str) -> dict[str, Any]:
    tools = env.tools

    def body(session: FirefoxRun) -> dict[str, Any]:
        result: dict[str, Any] = {
            "load_start": os.getloadavg()[0],
            "tabs": session.tabs,
        }
        session.navigate(env.site.url(run))
        env.site.wait_mark(run, "timers-end", 90)
        time.sleep(0.5)
        steps = tools.plan.mouse_plan()
        started = time.monotonic()
        result["sender"] = session.bidi.command(
            "script.evaluate",
            {
                "expression": native_mouse_script(steps),
                "target": {"context": session.chrome_id},
                "awaitPromise": True,
            },
            timeout=90,
        )
        result["sender"]["plan_wall_ms"] = (time.monotonic() - started) * 1000
        time.sleep(1.5)
        report = env.site.report(run)
        result["report"] = report
        result["summary"] = tools.analysis.summarise(report)
        result["summary"]["callback"] = callback_timing(report)
        return result

    return with_firefox(env, config, run, body)


def cpu(env: Env, config: Config, run: str) -> dict[str, Any]:
    tools = env.tools

    def body(session: FirefoxRun) -> dict[str, Any]:
        result: dict[str, Any] = {"load_start": os.getloadavg()[0]}
        session.navigate(env.site.url(f"{run}-static", "static"))
        time.sleep(SETTLE_S)
        result["idle_cpu"] = cpu_percent(tools.honest, session.pids, CPU_WINDOW_S)
        session.navigate(env.site.url(f"{run}-animate", "animate"))
        time.sleep(3)
        result["animate_cpu"] = cpu_percent(tools.honest, session.pids, CPU_WINDOW_S)
        frames = env.site.report(f"{run}-animate").get("frames", [])
        result["animate_report"] = tools.analysis.interval_stats(
            [row[0] for row in frames][10:]
        )
        result["processes"] = len(session.pids())
        return result

    return with_firefox(env, config, run, body)


def probe(env: Env, config: Config, run: str) -> dict[str, Any]:
    root = Path(tempfile.mkdtemp(prefix="probe-", dir=env.work))
    try:
        argv = [str(env.probe), "probe", "--method", "all", "--count", str(PROBE_COUNT)]
        log = root / "out.json"
        launched = Launched(
            config.context,
            command(config.setting, argv, env.probe),
            {"PATH": "/usr/bin:/bin:/usr/sbin", "HOME": os.environ["HOME"]},
            log,
            root,
            run,
            config.setting.legacy_timers,
        )
        try:
            launched.wait(600)
        finally:
            launched.stop()
        return {"load_start": os.getloadavg()[0], "probe": json.loads(log.read_text())}
    finally:
        remove_tree(root)


SCENARIOS: dict[str, Callable[[Env, Config, str], dict[str, Any]]] = {
    "probe": probe,
    "cadence": cadence,
    "cpu": cpu,
}


def state_matches(evidence: display.DisplayEvidence, expect: str) -> bool:
    return evidence.asleep if expect == "asleep" else evidence.awake


def wait_for_state(expect: str) -> dict[str, Any]:
    announced = False
    while True:
        evidence = display.evidence()
        if state_matches(evidence, expect):
            return evidence.as_record()
        if not announced:
            print(
                json.dumps({"waiting_for": expect, "display": evidence.as_record()}),
                flush=True,
            )
            announced = True
        time.sleep(STATE_POLL_S)


def stray_browsers(firefox: Path) -> list[int]:
    found = subprocess.run(
        ["/usr/bin/pgrep", "-f", str(firefox)],
        capture_output=True,
        text=True,
        check=False,
    ).stdout
    return [int(pid) for pid in found.split()]


def wait_for_quiet(max_load: float | None) -> None:
    announced = False
    while max_load is not None and (load := os.getloadavg()[0]) > max_load:
        if not announced:
            print(json.dumps({"waiting_for_load": max_load, "load": load}), flush=True)
            announced = True
        time.sleep(STATE_POLL_S)


def scenarios_for(config: Config, wanted: Sequence[str]) -> list[str]:
    return [s for s in wanted if s != "probe" or config.probes_timers]


def exit_on_term(signum: int, frame: object) -> None:
    raise SystemExit(128 + signum)


def main(argv: Sequence[str] | None = None) -> int:
    signal.signal(signal.SIGTERM, exit_on_term)
    parser = argparse.ArgumentParser(prog="python -m benchmark.timer_settings.batch")
    parser.add_argument(
        "--e16", type=Path, help="checkout holding benchmark/frame_cadence"
    )
    parser.add_argument(
        "--e6",
        type=Path,
        required=True,
        help="checkout holding prototypes/honest-firefox",
    )
    parser.add_argument(
        "--firefox", type=Path, required=True, help="official Firefox app bundle"
    )
    parser.add_argument("--probe", type=Path, required=True, help="compiled timerprobe")
    parser.add_argument("--config", type=parse_config, action="append", required=True)
    parser.add_argument("--scenario", action="append", choices=tuple(SCENARIOS))
    parser.add_argument("--expect", choices=("asleep", "awake"), required=True)
    parser.add_argument(
        "--tag", default="", help="prefix for result labels, such as a build name"
    )
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument(
        "--max-load",
        type=float,
        help="wait until the one-minute load average is at most this before each run",
    )
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    work = arguments.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    arguments.out.mkdir(parents=True, exist_ok=True)
    tools = Tools(arguments.e16, arguments.e6)
    configs: list[Config] = arguments.config
    wanted = arguments.scenario or ["probe", "cadence", "cpu"]
    with tools.server.CadenceSite() as site:
        env = Env(
            tools, arguments.firefox.resolve(), arguments.probe.resolve(), site, work
        )
        for round_index in range(1, arguments.rounds + 1):
            order = configs if round_index % 2 else list(reversed(configs))
            for config in order:
                for scenario in scenarios_for(config, wanted):
                    slug = f"{arguments.tag}{config.label}".replace(":", "-").replace(
                        "/", "-"
                    )
                    run = f"{slug}-{scenario}-r{round_index}-{int(time.time())}"
                    wait_for_quiet(arguments.max_load)
                    record: dict[str, Any] = {
                        "label": f"{arguments.tag}{config.label}",
                        "firefox": str(env.firefox),
                        "context": config.context,
                        "setting": config.setting.label,
                        "scenario": scenario,
                        "round": round_index,
                        "expect": arguments.expect,
                        "display_start": wait_for_state(arguments.expect),
                        "strays": stray_browsers(env.firefox),
                        "started": time.time(),
                    }
                    try:
                        record.update(SCENARIOS[scenario](env, config, run))
                    except (
                        RuntimeError,
                        TimeoutError,
                        OSError,
                        ValueError,
                        KeyError,
                    ) as error:
                        record["error"] = repr(error)
                        record["trace"] = traceback.format_exc()
                    record["load_end"] = os.getloadavg()[0]
                    end = display.evidence()
                    record["display_end"] = end.as_record()
                    record["valid"] = (
                        state_matches(end, arguments.expect)
                        and display.unchanged(
                            record["display_start"], record["display_end"]
                        )
                        and not record["strays"]
                    )
                    (arguments.out / f"{run}.json").write_text(
                        json.dumps(record) + "\n"
                    )
                    print(json.dumps(brief(record)), flush=True)
    return 0


def brief(record: dict[str, Any]) -> dict[str, Any]:
    summary = record.get("summary", {})
    waits = record.get("probe", {}).get("waits", {})
    return {
        "label": record["label"],
        "scenario": record["scenario"],
        "round": record["round"],
        "valid": record["valid"],
        "error": record.get("error"),
        "raf_p50": summary.get("idle_raf", {}).get("median"),
        "moves": summary.get("input", {}).get("pointermove"),
        "kqueue_p50": waits.get("kqueue", {}).get("median"),
        "idle_cpu": record.get("idle_cpu"),
        "animate_cpu": record.get("animate_cpu"),
    }


if __name__ == "__main__":
    raise SystemExit(main())
