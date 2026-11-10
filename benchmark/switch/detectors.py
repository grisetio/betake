from __future__ import annotations

import hashlib
import json
import random
import re
import secrets
import subprocess
import sys
import time
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import Final, cast

from benchmark.broker import IsolatedBroker
from benchmark.switch.arms import BASELINE, CANDIDATE, Arm
from benchmark.switch.decision import Finding
from benchmark.switch.detector_fixtures import DONE, FRAMES, DetectorServer
from benchmark.switch.plan import pair_order
from benchmark.switch.safety import results_outside_tree
from benchmark.switch.store import RunStore
from live_web.installation import BrokerEngine

DETECTORS_FILE: Final = "detectors.jsonl"
BUNDLE_MANIFEST: Final = "manifest.json"
ESBUILD: Final = ("nix", "shell", "nixpkgs#esbuild", "-c", "esbuild")
MIT_GRANT: Final = "Permission is hereby granted, free of charge"
SERVER_HALF: Final = (
    "import json, sys, botscent\n"
    "print(json.dumps(botscent.inspect(json.load(sys.stdin))))\n"
)
SIGNAL_NAME: Final = re.compile(r"[A-Za-z0-9_.:/@-]{1,96}")
SHADOW_PREFIX: Final = "shadow:"
THINK_SECONDS: Final = (2.0, 6.0)
THROTTLED_BELOW_HZ: Final = 50.0
REMOTE_LITERAL: Final = re.compile(
    r"(?:(?:https?|wss?)://|(?:stuns?|turns?):)([A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+)"
)


class BuildError(RuntimeError):
    pass


class ReportError(ValueError):
    pass


@dataclass(frozen=True)
class Pin:
    name: str
    repository: str
    commit: str
    licence: str
    entry: str
    global_name: str | None = None
    defines: Mapping[str, str] = field(default_factory=dict)
    bundled: bool = True

    @property
    def bundle(self) -> str:
        return f"{self.name}.js"


PINS: Final = (
    Pin(
        "botscent",
        "https://github.com/nalinbhardwaj/botscent",
        "8c1fb53bfe0558332c2d8ce18cfe4aa16f2061ec",
        "MIT",
        "src/script.ts",
    ),
    Pin(
        "double-agent",
        "https://github.com/doubleagent-so/agent-detector",
        "a523214c3b6740a96c312dd011f8b2310589879a",
        "MIT",
        "src/index.ts",
        "DoubleAgentLib",
    ),
    Pin(
        "botd",
        "https://github.com/fingerprintjs/BotD",
        "193c471ac70530afcebe5b09664c09f611d19218",
        "MIT",
        "src/index.ts",
        "BotdLib",
    ),
    Pin(
        "fpscanner",
        "https://github.com/antoinevastel/fpscanner",
        "4255cfd8a23fef5ea714147518d8c6ae1e5426d3",
        "MIT",
        "src/index.ts",
        "FpScannerLib",
        {"__FP_ENCRYPTION_KEY__": '"loopback-only"'},
    ),
    Pin(
        "creepjs",
        "https://github.com/abrahamjuliot/creepjs",
        "10aa6724cd33a1015db1574211890518cd04f0cc",
        "MIT",
        "docs/creep.js",
        bundled=False,
    ),
)
SERVER_HALF_PIN: Final = "botscent"
SERVER_HALF_SOURCE: Final = "python"
SERVER_DETECTOR: Final = "botscent-server"
PAGE_DETECTORS: Final = tuple(pin.name for pin in PINS)
DETECTORS: Final = (*PAGE_DETECTORS, SERVER_DETECTOR)


def _run(command: Sequence[str], cwd: Path | None = None) -> str:
    completed = subprocess.run(
        list(command), cwd=cwd, capture_output=True, text=True, check=False
    )
    if completed.returncode != 0:
        raise BuildError(
            f"{' '.join(command[:4])} exited {completed.returncode}: "
            + completed.stderr.strip()[-2000:]
        )
    return completed.stdout


def checkout(pin: Pin, sources: Path) -> Path:
    source = sources / pin.name
    if not (source / ".git").is_dir():
        source.mkdir(parents=True, exist_ok=True)
        _run(["git", "init", "-q", str(source)])
        _run(
            [
                "git",
                "-C",
                str(source),
                "fetch",
                "-q",
                "--depth",
                "1",
                pin.repository,
                pin.commit,
            ]
        )
        _run(["git", "-C", str(source), "checkout", "-q", "--detach", "FETCH_HEAD"])
    head = _run(["git", "-C", str(source), "rev-parse", "HEAD"]).strip()
    if head != pin.commit:
        raise BuildError(f"{pin.name} is at {head}, not {pin.commit}")
    licence = (source / "LICENSE").read_text(encoding="utf-8")
    if pin.licence != "MIT" or MIT_GRANT not in licence:
        raise BuildError(f"{pin.name} does not carry the {pin.licence} licence")
    return source


def esbuild_command(pin: Pin, outfile: Path) -> list[str]:
    command = [
        *ESBUILD,
        pin.entry,
        *(("--bundle", "--format=iife") if pin.bundled else ()),
        "--platform=browser",
        "--log-level=error",
        f"--outfile={outfile}",
    ]
    if pin.global_name:
        command.append(f"--global-name={pin.global_name}")
    command.extend(f"--define:{name}={value}" for name, value in pin.defines.items())
    return command


def remote_hosts(text: str) -> list[str]:
    return sorted(
        {host.lower() for host in REMOTE_LITERAL.findall(text)}
        - {"127.0.0.1", "localhost"}
    )


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def build(out: Path) -> dict[str, object]:
    root = results_outside_tree(out)
    sources, bundles = root / "src", root / "bundles"
    bundles.mkdir(parents=True, exist_ok=True)
    entries = []
    for pin in PINS:
        source = checkout(pin, sources)
        outfile = bundles / pin.bundle
        _run(esbuild_command(pin, outfile), cwd=source)
        entries.append(
            {
                "name": pin.name,
                "repository": pin.repository,
                "commit": pin.commit,
                "licence": pin.licence,
                "entry": pin.entry,
                "bundled": pin.bundled,
                "bundle": pin.bundle,
                "sha256": sha256(outfile),
                "remote_hosts": remote_hosts(outfile.read_text(encoding="utf-8")),
            }
        )
    python = build_server_half(sources / SERVER_HALF_PIN / SERVER_HALF_SOURCE, root)
    manifest: dict[str, object] = {
        "esbuild": _run([*ESBUILD, "--version"]).strip(),
        "bundles": entries,
        "server_half": {
            "pin": SERVER_HALF_PIN,
            "python": str(python.relative_to(root)),
        },
    }
    (root / BUNDLE_MANIFEST).write_text(json.dumps(manifest, indent=1) + "\n")
    return manifest


def build_server_half(source: Path, root: Path) -> Path:
    venv = root / "botscent-server"
    python = venv / "bin" / "python"
    if not python.is_file():
        _run(["uv", "venv", "-q", "--python", sys.executable, str(venv)])
    _run(["uv", "pip", "install", "-q", "--python", str(python), str(source)])
    return python


@dataclass(frozen=True)
class Bundles:
    root: Path
    files: Mapping[str, Path]
    server_python: Path
    manifest: Mapping[str, object]


def load_bundles(directory: Path) -> Bundles:
    root = directory.expanduser().resolve()
    manifest = json.loads((root / BUNDLE_MANIFEST).read_text(encoding="utf-8"))
    entries = {
        str(entry["name"]): entry
        for entry in cast("list[dict[str, object]]", manifest["bundles"])
    }
    files = {}
    for pin in PINS:
        entry = entries.get(pin.name)
        if entry is None or entry["commit"] != pin.commit:
            raise BuildError(f"{root} was built from another {pin.name} pin; rebuild")
        path = root / "bundles" / pin.bundle
        if sha256(path) != entry["sha256"]:
            raise BuildError(f"{path} no longer matches its recorded SHA-256")
        files[pin.name] = path
    server = cast("Mapping[str, str]", manifest["server_half"])
    return Bundles(root, files, root / server["python"], manifest)


def server_verdict(python: Path, headers: Mapping[str, str]) -> object:
    completed = subprocess.run(
        [str(python), "-I", "-c", SERVER_HALF],
        input=json.dumps(dict(headers)),
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    if completed.returncode != 0:
        raise ReportError(f"the Botscent server half exited {completed.returncode}")
    return json.loads(completed.stdout)


class Verdict(StrEnum):
    AGENT = "agent"
    HUMAN = "human"


class Status(StrEnum):
    REPORTED = "reported"
    FAILED = "failed"
    MISSING = "missing"


@dataclass(frozen=True)
class DetectorResult:
    status: Status
    verdict: Verdict | None = None
    score: float | None = None
    signals: tuple[str, ...] = ()
    error: str | None = None

    def record(self) -> dict[str, object]:
        record: dict[str, object] = {"status": self.status.value}
        if self.status is Status.REPORTED:
            record |= {
                "verdict": None if self.verdict is None else self.verdict.value,
                "score": self.score,
                "signals": list(self.signals),
            }
        if self.error is not None:
            record["error"] = self.error
        return record


MISSING: Final = DetectorResult(Status.MISSING)


def _mapping(value: object, what: str) -> Mapping[str, object]:
    if not isinstance(value, dict):
        raise ReportError(f"{what} is not an object")
    return cast("Mapping[str, object]", value)


def _names(values: Iterable[object]) -> tuple[str, ...]:
    return tuple(
        sorted(
            {
                value
                for value in values
                if isinstance(value, str) and SIGNAL_NAME.fullmatch(value)
            }
        )
    )


def _flagged(value: object, what: str) -> list[str]:
    return [name for name, on in _mapping(value, what).items() if on is True]


def _number(value: object, what: str) -> float:
    if isinstance(value, bool) or not isinstance(value, int | float):
        raise ReportError(f"{what} is not a number")
    return float(value)


def parse_botscent(report: object) -> DetectorResult:
    body = _mapping(report, "the Botscent verdict")
    kind = body.get("type")
    if kind not in ("agent", "human"):
        raise ReportError("the Botscent verdict has no type")
    reasons = body.get("reasons", [])
    if not isinstance(reasons, list):
        raise ReportError("the Botscent reasons are not a list")
    name = body.get("agent_name")
    named = [f"agent_name:{name}"] if isinstance(name, str) else []
    return DetectorResult(
        Status.REPORTED,
        Verdict(kind),
        1.0 if kind == "agent" else 0.0,
        _names([*cast("list[object]", reasons), *named]),
    )


def parse_double_agent(report: object) -> DetectorResult:
    body = _mapping(report, "the Double Agent verdict")
    kind = body.get("class")
    if kind not in ("human", "bot", "agent"):
        raise ReportError("the Double Agent verdict has no class")
    probability = _mapping(body.get("probability"), "the Double Agent probability")
    human = _number(probability.get("human"), "the human probability")
    signals = body.get("signals", [])
    if not isinstance(signals, list):
        raise ReportError("the Double Agent signals are not a list")
    names: list[object] = []
    for signal in cast("list[object]", signals):
        item = _mapping(signal, "a Double Agent signal")
        llr = _number(item.get("llr"), "a signal's log-likelihood ratio")
        code = item.get("code")
        if not isinstance(code, str):
            continue
        if llr > 0:
            names.append(code)
        elif llr == 0:
            names.append(SHADOW_PREFIX + code)
    if body.get("evidence") == "insufficient":
        names.append("evidence.insufficient_automation")
    return DetectorResult(
        Status.REPORTED,
        Verdict.HUMAN if kind == "human" else Verdict.AGENT,
        round(1.0 - human, 3),
        _names(names),
    )


def parse_botd(report: object) -> DetectorResult:
    body = _mapping(report, "the BotD result")
    bot = body.get("bot")
    if not isinstance(bot, bool):
        raise ReportError("the BotD result has no bot flag")
    names: list[object] = list(_flagged(body.get("detections", {}), "detections"))
    if bot and isinstance(body.get("botKind"), str):
        names.append(f"kind:{body['botKind']}")
    return DetectorResult(
        Status.REPORTED,
        Verdict.AGENT if bot else Verdict.HUMAN,
        1.0 if bot else 0.0,
        _names(names),
    )


def parse_fpscanner(report: object) -> DetectorResult:
    body = _mapping(report, "the fpscanner result")
    detected = _flagged(body.get("detected"), "the fpscanner detections")
    return DetectorResult(
        Status.REPORTED,
        Verdict.AGENT if detected else Verdict.HUMAN,
        float(len(detected)),
        _names(detected),
    )


def parse_creepjs(report: object) -> DetectorResult:
    body = _mapping(report, "the CreepJS result")
    headless = _number(body.get("headlessRating"), "the headless rating")
    stealth = _number(body.get("stealthRating"), "the stealth rating")
    like = _number(body.get("likeHeadlessRating"), "the like-headless rating")
    names: list[object] = []
    for group in ("headless", "likeHeadless", "stealth", "lies"):
        values = body.get(group, [])
        if not isinstance(values, list):
            raise ReportError(f"the CreepJS {group} list is not a list")
        names.extend(
            f"{group}.{value}"
            for value in cast("list[object]", values)
            if isinstance(value, str)
        )
    return DetectorResult(
        Status.REPORTED,
        Verdict.AGENT if headless > 0 or stealth > 0 else Verdict.HUMAN,
        round(like / 100, 3),
        _names(names),
    )


PARSERS: Final[Mapping[str, Callable[[object], DetectorResult]]] = {
    "botscent": parse_botscent,
    "double-agent": parse_double_agent,
    "botd": parse_botd,
    "fpscanner": parse_fpscanner,
    "creepjs": parse_creepjs,
    SERVER_DETECTOR: parse_botscent,
}


def parse_report(detector: str, report: object) -> DetectorResult:
    if isinstance(report, dict) and "error" in report:
        error = cast("Mapping[str, object]", report)["error"]
        name = (
            error if isinstance(error, str) and SIGNAL_NAME.fullmatch(error) else None
        )
        return DetectorResult(Status.FAILED, error=name or "unnamed")
    try:
        return PARSERS[detector](report)
    except ReportError as error:
        return DetectorResult(Status.FAILED, error=type(error).__name__)


def frame_rate(report: object) -> float | None:
    if not isinstance(report, dict):
        return None
    value = cast("Mapping[str, object]", report).get("raf_hz")
    if isinstance(value, bool) or not isinstance(value, int | float):
        return None
    return round(float(value), 1)


@dataclass(frozen=True)
class Tally:
    runs: int = 0
    agent: int = 0
    signals: frozenset[str] = frozenset()


def tallies(
    records: Iterable[Mapping[str, object]],
) -> dict[str, dict[str, Tally]]:
    found: dict[str, dict[str, Tally]] = {}
    for record in records:
        engine = str(record["engine"])
        detectors = cast("Mapping[str, Mapping[str, object]]", record["detectors"])
        for name, result in detectors.items():
            if result.get("status") != Status.REPORTED.value:
                continue
            current = found.setdefault(name, {}).get(engine, Tally())
            signals = cast("list[str]", result.get("signals", []))
            found[name][engine] = Tally(
                current.runs + 1,
                current.agent + (result.get("verdict") == Verdict.AGENT.value),
                current.signals
                | {
                    signal for signal in signals if not signal.startswith(SHADOW_PREFIX)
                },
            )
    return found


def compare(
    records: Iterable[Mapping[str, object]],
    baseline: BrokerEngine = BASELINE,
    candidate: BrokerEngine = CANDIDATE,
) -> list[Finding]:
    findings = []
    for name, by_engine in sorted(tallies(records).items()):
        base = by_engine.get(baseline.value)
        cand = by_engine.get(candidate.value)
        if base is None or cand is None:
            continue
        worse_verdicts = cand.agent * base.runs > base.agent * cand.runs
        only = sorted(cand.signals - base.signals)
        if not worse_verdicts and not only:
            continue
        parts = [
            (
                f"{name} judged {cand.agent} of {cand.runs} {candidate.value} runs "
                f"an agent against {base.agent} of {base.runs} {baseline.value} runs"
            )
        ]
        if only:
            parts.append(f"signals only on {candidate.value}: {', '.join(only)}")
        findings.append(Finding(f"detector:{name}", "; ".join(parts)))
    return findings


def detector_findings(
    records: Iterable[Mapping[str, object]],
    baseline: BrokerEngine = BASELINE,
    candidate: BrokerEngine = CANDIDATE,
) -> list[Finding]:
    listed = list(records)
    found = tallies(listed)
    engines = (baseline.value, candidate.value)
    unreported = [
        Finding(
            f"detector:{name}:unreported",
            f"{name} reported on neither engine"
            if name not in found
            else f"{name} never reported on "
            + " or ".join(engine for engine in engines if engine not in found[name]),
        )
        for name in DETECTORS
        if not set(engines) <= set(found.get(name, {}))
    ]
    return [*unreported, *compare(listed, baseline, candidate)]


def think_times(seed: int, count: int) -> tuple[float, ...]:
    draw = random.Random(seed)
    low, high = THINK_SECONDS
    return tuple(round(draw.uniform(low, high), 2) for _ in range(count))


@dataclass(frozen=True)
class Step:
    verb: str
    ok: bool
    code: str | None = None

    def record(self) -> dict[str, object]:
        return {"verb": self.verb, "ok": self.ok, "code": self.code}


CliRunner = Callable[[Sequence[str]], "subprocess.CompletedProcess[str]"]

FIELD_TEXT: Final = {
    "Full name": "Ada Lovelace",
    "Email": "ada@example.test",
    "Notes": "Leave the parcel at the door",
}
SHIPPING_CHOICE: Final = "Express"
SCROLL_PIXELS: Final = "350"


class Scenario:
    def __init__(
        self,
        cli: CliRunner,
        pauses: Iterator[float],
        sleep: Callable[[float], None],
    ) -> None:
        self._cli = cli
        self._pauses = pauses
        self._sleep = sleep
        self.steps: list[Step] = []

    def act(self, *arguments: str) -> Mapping[str, object] | None:
        if self.steps:
            self._sleep(next(self._pauses))
        completed = self._cli([*arguments, "--json"])
        try:
            payload = _mapping(json.loads(completed.stdout), "the CLI output")
        except (ValueError, ReportError):
            self.steps.append(Step(arguments[0], False, f"exit-{completed.returncode}"))
            return None
        if payload.get("status") != "succeeded":
            error = payload.get("error")
            code = (
                cast("Mapping[str, object]", error).get("code")
                if isinstance(error, dict)
                else None
            )
            reason = (
                code
                if isinstance(code, str) and SIGNAL_NAME.fullmatch(code)
                else "failed"
            )
            self.steps.append(Step(arguments[0], False, reason))
            return None
        self.steps.append(Step(arguments[0], True))
        result = payload.get("result")
        return cast("Mapping[str, object]", result) if isinstance(result, dict) else {}

    def skip(self, verb: str) -> None:
        self.steps.append(Step(verb, False, "no-ref"))


def read_refs(content: str, labels: Iterable[str]) -> dict[str, str]:
    found = {}
    for label in labels:
        match = re.search(rf"{re.escape(label)}\s+\[(@e\d+)[^\]]*\]", content)
        if match:
            found[label] = match.group(1)
    return found


def looked(result: Mapping[str, object] | None) -> dict[str, tuple[str, list[int]]]:
    if result is None:
        return {}
    refs = result.get("refs", [])
    found = {}
    for item in cast(
        "list[Mapping[str, object]]", refs if isinstance(refs, list) else []
    ):
        name, ref, box = item.get("name"), item.get("ref"), item.get("box")
        if isinstance(name, str) and isinstance(ref, str) and isinstance(box, list):
            found[name] = (ref, [int(value) for value in cast("list[int]", box)])
    return found


READ_LABELS: Final = (
    "Size M",
    "Gift wrap",
    *FIELD_TEXT,
    "Shipping",
    "Help",
    "Place order",
)


def run_scenario(
    url: str,
    cli: CliRunner,
    pauses: Iterator[float],
    sleep: Callable[[float], None],
) -> list[Step]:
    scenario = Scenario(cli, pauses, sleep)
    scenario.act("open", url)
    read = scenario.act("read")
    content = read.get("content", "") if read else ""
    refs = read_refs(content if isinstance(content, str) else "", READ_LABELS)

    def on(verb: str, label: str, *rest: str) -> None:
        if label in refs:
            scenario.act(verb, refs[label], *rest)
        else:
            scenario.skip(verb)

    on("click", "Size M")
    on("check", "Gift wrap")
    on("fill", "Full name", FIELD_TEXT["Full name"])
    on("type", "Email", FIELD_TEXT["Email"])
    on("select", "Shipping", SHIPPING_CHOICE)
    on("type", "Notes", FIELD_TEXT["Notes"])
    on("hover", "Help")
    scenario.act("scroll", "down", SCROLL_PIXELS)
    seen = looked(scenario.act("look"))
    if "Seat map" in seen:
        _ref, (x, y, width, height) = seen["Seat map"]
        scenario.act("click", "--at", f"{x + width // 3},{y + height // 2}")
    else:
        scenario.skip("click")
    if "Tile C" in seen and "Tile A" in seen:
        scenario.act("drag", seen["Tile C"][0], seen["Tile A"][0])
    else:
        scenario.skip("drag")
    if "Tile B" in seen:
        scenario.act("drag", seen["Tile B"][0], "--by", "160,0")
    else:
        scenario.skip("drag")
    scenario.act("scroll", "up", SCROLL_PIXELS)
    on("press", "Full name", "Tab")
    on("click", "Place order")
    return scenario.steps


REPORT_TIMEOUT_SECONDS: Final = 120.0
CLI_TIMEOUT_SECONDS: Final = 120.0
SESSION: Final = "detectors"
PAUSES_PER_RUN: Final = 64


def unit_order(runs: int) -> list[tuple[int, BrokerEngine]]:
    return [
        (trial, engine)
        for trial in range(1, runs + 1)
        for engine in pair_order(0, trial)
    ]


def run_record(
    engine: BrokerEngine,
    trial: int,
    seed: int,
    steps: Sequence[Step],
    reports: Mapping[str, object],
    server_half: DetectorResult,
    wall_seconds: float,
) -> dict[str, object]:
    results = {
        name: parse_report(name, reports[name]) if name in reports else MISSING
        for name in PAGE_DETECTORS
    }
    results[SERVER_DETECTOR] = server_half
    rate = frame_rate(reports.get(FRAMES))
    return {
        "engine": engine.value,
        "trial": trial,
        "seed": seed,
        "steps": [step.record() for step in steps],
        "completed": DONE in reports,
        "raf_hz": rate,
        "throttled": None if rate is None else rate < THROTTLED_BELOW_HZ,
        "detectors": {name: result.record() for name, result in results.items()},
        "wall_seconds": round(wall_seconds, 1),
        "finished_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
    }


def judge_server_half(
    python: Path, headers: Mapping[str, str] | None
) -> DetectorResult:
    if headers is None:
        return MISSING
    try:
        return parse_report(SERVER_DETECTOR, server_verdict(python, headers))
    except (ReportError, ValueError, subprocess.TimeoutExpired) as error:
        return DetectorResult(Status.FAILED, error=type(error).__name__)


def run_once(
    arm: Arm,
    trial: int,
    seed: int,
    server: DetectorServer,
    bundles: Bundles,
    executable_dir: Path,
) -> dict[str, object]:
    run = secrets.token_hex(8)
    server.expect(run)
    began = time.monotonic()
    try:
        with IsolatedBroker(
            browser_dir=arm.browser_dir,
            addon_path=arm.addon_value,
            executable_dir=executable_dir,
            engine=arm.engine,
            machine_identity=arm.machine_identity,
            phishing_list=arm.phishing_list,
        ) as broker:
            environment = {**broker.agent_environment(), "LIVE_WEB_SESSION": SESSION}

            def cli(arguments: Sequence[str]) -> subprocess.CompletedProcess[str]:
                try:
                    return subprocess.run(
                        [str(executable_dir / "live-web"), *arguments],
                        env=environment,
                        cwd=broker.work_dir,
                        capture_output=True,
                        text=True,
                        timeout=CLI_TIMEOUT_SECONDS,
                        check=False,
                    )
                except subprocess.TimeoutExpired:
                    return subprocess.CompletedProcess(list(arguments), -1, "", "")

            steps = run_scenario(
                f"{server.base_url}/order?run={run}",
                cli,
                iter(think_times(seed, PAUSES_PER_RUN)),
                time.sleep,
            )
            reports = server.wait(run, PAGE_DETECTORS, REPORT_TIMEOUT_SECONDS)
        server_half = judge_server_half(bundles.server_python, server.headers(run))
        return run_record(
            arm.engine,
            trial,
            seed,
            steps,
            reports,
            server_half,
            time.monotonic() - began,
        )
    finally:
        server.forget(run)


def write_run_manifest(
    store: RunStore, arms: Mapping[BrokerEngine, Arm], bundles: Bundles
) -> None:
    manifest = store.manifest()
    arms_record = {engine.value: arm.record() for engine, arm in arms.items()}
    if manifest.get("arms") not in (None, arms_record):
        raise SystemExit("this run directory recorded other builds; start a new one")
    pins = {
        "bundles": bundles.manifest["bundles"],
        "esbuild": bundles.manifest["esbuild"],
    }
    if manifest.get("detector_bundles") not in (None, pins):
        raise SystemExit("this run directory recorded other detector bundles")
    store.write_manifest({**manifest, "arms": arms_record, "detector_bundles": pins})


def run_detectors(
    arms: Mapping[BrokerEngine, Arm],
    bundles: Bundles,
    store: RunStore,
    runs: int,
    seed: int,
    executable_dir: Path,
    progress: Callable[[str], None] = lambda _message: None,
) -> int:
    write_run_manifest(store, arms, bundles)
    done = {
        (str(record["engine"]), int(cast("int", record["trial"])))
        for record in store.records(DETECTORS_FILE)
    }
    ran = 0
    with DetectorServer(bundles.files) as server:
        for trial, engine in unit_order(runs):
            if (engine.value, trial) in done:
                continue
            progress(f"detectors trial {trial} {engine.value}")
            record = run_once(
                arms[engine], trial, seed + trial, server, bundles, executable_dir
            )
            store.append(DETECTORS_FILE, record)
            verdicts = cast("Mapping[str, Mapping[str, object]]", record["detectors"])
            progress(
                "  "
                + " ".join(
                    f"{name}={result.get('verdict', result.get('status'))}"
                    for name, result in verdicts.items()
                )
                + f" raf={record['raf_hz']}"
            )
            ran += 1
    return ran
