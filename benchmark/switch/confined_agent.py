from __future__ import annotations

import os
import shutil
import tempfile
import time
from collections.abc import Callable, Iterable, Iterator, Sequence
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import Final

from benchmark.broker import REPOSITORY, IsolatedBroker
from benchmark.claude_stream import parse_claude_events
from benchmark.pi_stream import PiRun, parse_events
from benchmark.runner import claude_command, install_project_skill, pi_command
from benchmark.switch.api_proxy import API_ENDPOINTS, AllowlistProxy
from benchmark.switch.arms import Arm
from benchmark.switch.broker_filter import BrokerFilter, FilterPolicy
from benchmark.switch.confine import (
    Confined,
    JournalWatcher,
    OffList,
    committed_loads,
    run_confined,
)
from benchmark.switch.harness import Harness
from benchmark.switch.ledger import PUBLIC_ROOT
from benchmark.switch.public import Load
from benchmark.switch.reaper import reap
from benchmark.switch.sandbox import (
    SYSTEM_EXECUTABLES,
    Confinement,
    SandboxMark,
    agent_environment,
    agent_home,
    executable_chain,
    forbidden_paths,
    install_readable,
    sandbox_mark,
)

FILTER_SOCKET: Final = "filter.sock"
HANDOFF_FILE: Final = "handoff.json"
LOAD_FILE: Final = "loads.jsonl"
SCRATCH_PREFIX: Final = "lw381-agent-"
AGENT_HOME: Final = "home"
SYSTEM_SEARCH_PATH: Final = (Path("/usr/bin"), Path("/bin"))
CREDENTIAL_MARGIN_SECONDS: Final = 600.0


def harness_command(harness: Harness, prompt: str) -> list[str]:
    if harness.name == "claude":
        return claude_command(harness.model, prompt, harness.executable)
    return pi_command(harness.model, harness.skill_dir, prompt, harness.executable)


def harness_parser(harness: Harness) -> Callable[[Iterable[str]], PiRun]:
    return parse_claude_events if harness.name == "claude" else parse_events


def _located(name: str, search_path: Sequence[Path]) -> Path | None:
    found = shutil.which(name, path=os.pathsep.join(str(path) for path in search_path))
    return None if found is None else Path(found)


def agent_search_path(harness: Harness, inherited_path: str) -> list[Path]:
    node = _located("node", [Path(item) for item in inherited_path.split(os.pathsep)])
    found = [harness.executable_dir, *([] if node is None else [node.parent])]
    return list(dict.fromkeys([*found, *SYSTEM_SEARCH_PATH]))


def agent_executables(harness: Harness, search_path: Sequence[Path]) -> frozenset[Path]:
    harness_executable = _located(harness.executable, search_path) or Path(
        harness.executable
    )
    executables = set(SYSTEM_EXECUTABLES)
    for executable in (
        harness_executable,
        harness.executable_dir / "live-web",
        _located("node", search_path),
    ):
        if executable is not None:
            executables |= executable_chain(executable, search_path)
    return frozenset(executables)


def agent_readable(executable_dir: Path, skill_dir: Path) -> tuple[Path, ...]:
    return (REPOSITORY / "src", executable_dir.parent, skill_dir)


def agent_confinement(
    harness: Harness,
    search_path: Sequence[Path],
    writable: Sequence[Path],
    filter_socket: Path,
    proxy_port: int,
    ledger_root: Path = PUBLIC_ROOT,
    mark: SandboxMark | None = None,
) -> Confinement:
    executables = agent_executables(harness, search_path)
    return Confinement(
        executables,
        (
            *agent_readable(harness.executable_dir, harness.skill_dir),
            *install_readable(executables),
        ),
        tuple(writable),
        (filter_socket,),
        proxy_port,
        forbidden_paths(Path.home(), ledger_root),
        (REPOSITORY,),
        mark,
    )


@dataclass
class ConfinedAgent:
    harness: Harness
    broker: IsolatedBroker
    gate: BrokerFilter
    proxy: AllowlistProxy
    confinement: Confinement
    environment: dict[str, str]
    outside: OffList
    cap: int | None
    load_file: Path
    mark: SandboxMark

    @property
    def data_dir(self) -> Path:
        return Path(self.broker.variables["LIVE_WEB_DATA_DIR"])

    @property
    def agent_paths(self) -> tuple[Path, ...]:
        return (self.broker.work_dir, Path(self.environment["HOME"]))

    def run(self, prompt: str) -> tuple[Confined, JournalWatcher]:
        watcher = JournalWatcher(
            self.data_dir, self.outside, self.cap, load_file=self.load_file
        )
        confined = run_confined(
            self.confinement.command(harness_command(self.harness, prompt)),
            self.environment,
            self.broker.work_dir,
            self.harness.timeout_seconds,
            harness_parser(self.harness),
            watcher,
            self.agent_paths,
            lambda: self.broker.pid,
            self.broker.root,
            (self.mark,),
        )
        return confined, watcher

    def settle(self) -> list[Load]:
        self.broker.stop()
        return committed_loads(self.load_file)


@contextmanager
def confined_agent(
    harness: Harness,
    arm: Arm,
    code: Path,
    policy: FilterPolicy,
    outside: OffList,
    cap: int | None,
    strict: bool,
    ledger_root: Path = PUBLIC_ROOT,
) -> Iterator[ConfinedAgent]:
    with ExitStack() as stack:
        scratch = Path(
            stack.enter_context(tempfile.TemporaryDirectory(prefix=SCRATCH_PREFIX))
        )
        mark = stack.enter_context(sandbox_mark())
        stack.callback(reap, [], [], marks=[mark])
        broker = stack.enter_context(
            IsolatedBroker(
                browser_dir=arm.browser_dir,
                addon_path=arm.addon_value,
                executable_dir=harness.executable_dir,
                engine=arm.engine,
                machine_identity=arm.machine_identity,
                phishing_list=arm.phishing_list,
                broker_command=arm.broker_command(
                    scratch / HANDOFF_FILE,
                    strict=strict,
                    sites=sorted(policy.sites),
                    code=code,
                    load_file=scratch / LOAD_FILE,
                ),
            )
        )
        proxy = stack.enter_context(AllowlistProxy(API_ENDPOINTS[harness.name]))
        gate = stack.enter_context(
            BrokerFilter(
                broker.root / FILTER_SOCKET,
                Path(broker.variables["LIVE_WEB_SOCKET_PATH"]),
                policy,
            )
        )
        home = agent_home(
            broker.root / AGENT_HOME,
            harness.name,
            harness.model,
            Path.home(),
            os.environ,
            time.time() + harness.timeout_seconds + CREDENTIAL_MARGIN_SECONDS,
        )
        if harness.name == "claude":
            install_project_skill(harness.skill_dir, broker.work_dir)
        search_path = agent_search_path(harness, os.environ.get("PATH", ""))
        yield ConfinedAgent(
            harness,
            broker,
            gate,
            proxy,
            agent_confinement(
                harness,
                search_path,
                (broker.work_dir, home.path),
                gate.listen,
                proxy.port,
                ledger_root,
                mark,
            ),
            agent_environment(home, gate.listen, search_path, proxy.port),
            outside,
            cap,
            scratch / LOAD_FILE,
            mark,
        )
