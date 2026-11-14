from __future__ import annotations

import contextlib
import json
import os
import shutil
import signal
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import IO, Final

from benchmark.broker import remove_root
from benchmark.viewbench.fixture_server import FixtureServer
from benchmark.viewbench.profiles import DEFAULT_SEED, NetworkProfile

REPOSITORY_ROOT: Final = Path(__file__).resolve().parents[2]
SCRATCH: Final = REPOSITORY_ROOT / ".work" / "viewbench"
ENGINE_ENV_FILE: Final = Path(
    os.environ.get("BETAKE_VIEWBENCH_ENGINE_ENV")
    or REPOSITORY_ROOT / ".work" / "webrtc-handoff" / "view-test.env"
)
ENGINE_KEYS: Final = (
    "BETAKE_BROKER_ENGINE",
    "BETAKE_FIREFOX_RELEASE_LINE",
    "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
    "BETAKE_ADDON_PATHS",
)
DATA_ROOT: Final = Path(
    os.environ.get("BETAKE_VIEWBENCH_DATA_ROOT")
    or Path.home() / "Library" / "Caches" / "betake-viewbench"
)
DATA_DIR: Final = DATA_ROOT / "data"
STATE_DIR: Final = Path(
    os.environ.get("BETAKE_VIEWBENCH_STATE_DIR") or SCRATCH / "state"
)
SHAPE_SIGNALLING: Final = os.environ.get("BETAKE_VIEWBENCH_SHAPE_SIGNALLING") == "1"
HELPER_TAGS: Final = "ts_omit_peerapiserver,ts_omit_portmapper,viewbench"
BROKER_START_SECONDS: Final = 60.0
HANDOFF_LINK_SECONDS: Final = 120.0
HELPER_READY_SECONDS: Final = 30.0
STOP_SECONDS: Final = 20.0
HANDOFF_TIMEOUT: Final = "60m"


class StackError(Exception):
    pass


def remove_tree(path: Path) -> bool:
    if not path.exists() and not path.is_symlink():
        return False
    if path.is_dir() and not path.is_symlink():
        for root, directories, _ in os.walk(path):
            for name in directories:
                child = Path(root) / name
                if not child.is_symlink():
                    child.chmod(0o700)
        path.chmod(0o700)
        remove_root(path)
    else:
        path.unlink()
    return True


def private_dir(path: Path) -> Path:
    path.mkdir(parents=True, exist_ok=True, mode=0o700)
    path.chmod(0o700)
    return path


def engine_environment(path: Path = ENGINE_ENV_FILE) -> dict[str, str]:
    found: dict[str, str] = {}
    for line in path.read_text().splitlines():
        name, separator, value = line.removeprefix("export ").partition("=")
        if separator and name.strip() in ENGINE_KEYS:
            found[name.strip()] = value.strip().strip("'\"")
    missing = [key for key in ENGINE_KEYS if key not in found]
    if missing:
        raise StackError(f"{path} lacks {', '.join(missing)}")
    return found


def build_helper(output: Path) -> Path:
    private_dir(output.parent)
    subprocess.run(
        [
            "go",
            "build",
            f"-tags={HELPER_TAGS}",
            "-o",
            str(output),
            "./cmd/viewbench-helper",
        ],
        cwd=REPOSITORY_ROOT / "tailnet",
        check=True,
        timeout=900,
    )
    return output


@dataclass
class Serving:
    host: str
    https_port: int
    udp_port: int
    raw: dict[str, object]


class Stack:
    def __init__(
        self, network: NetworkProfile, run_dir: Path, seed: int = DEFAULT_SEED
    ) -> None:
        self.network = network
        self.run_dir = private_dir(run_dir)
        self.seed = seed
        self.state = private_dir(STATE_DIR)
        self.control = private_dir(self.state / "control")
        self.data = private_dir(DATA_DIR)
        self.runtime = private_dir(self.state / "runtime")
        self.socket = self.runtime / "broker.sock"
        self.link_file = self.control / "link"
        self.helper = SCRATCH / "bin" / "viewbench-helper"
        self.fixture = FixtureServer()
        self._broker: subprocess.Popen[bytes] | None = None
        self._handoff: subprocess.Popen[bytes] | None = None
        self._logs: list[IO[bytes]] = []
        self.serving: Serving | None = None
        self.tab_id: str | None = None

    def environment(self) -> dict[str, str]:
        environ = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith(("BETAKE_", "TS_", "TSNET_"))
        }
        environ.update(engine_environment())
        environ.update(
            {
                "BETAKE_DATA_DIR": str(self.data),
                "BETAKE_RUNTIME_DIR": str(self.runtime),
                "BETAKE_SOCKET_PATH": str(self.socket),
                "BETAKE_TAILNET_HELPER": str(self.helper),
                "VIEWBENCH_CONTROL_DIR": str(self.control),
                "VIEWBENCH_NETWORK": json.dumps(self.network.helper_json(self.seed)),
                "VIEWBENCH_LINK_FILE": str(self.link_file),
                "VIEWBENCH_SHAPE_TCP": "1" if SHAPE_SIGNALLING else "",
            }
        )
        return environ

    def _log(self, name: str) -> IO[bytes]:
        handle = (self.run_dir / name).open("ab")
        os.chmod(handle.name, 0o600)
        self._logs.append(handle)
        return handle

    def _clear_control(self) -> None:
        for child in self.control.iterdir():
            child.unlink()

    def start(self) -> None:
        if not self.helper.is_file():
            raise StackError(f"build the helper first: {self.helper}")
        tailnet_state = private_dir(self.data / "tailnet")
        (tailnet_state / "tailscaled.state").touch(mode=0o600)
        self._clear_control()
        with contextlib.suppress(FileNotFoundError):
            self.socket.unlink()
        self.fixture.start()
        log = self._log("broker.log")
        self._broker = subprocess.Popen(
            [sys.executable, "-m", "benchmark.viewbench.broker_main"],
            cwd=REPOSITORY_ROOT,
            env=self.environment(),
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=log,
            start_new_session=True,
        )
        deadline = time.monotonic() + BROKER_START_SECONDS
        while not self.socket.exists():
            if self._broker.poll() is not None:
                raise StackError("the broker exited during start; see broker.log")
            if time.monotonic() > deadline:
                raise StackError("the broker socket did not appear")
            time.sleep(0.2)

    def cli(self, *arguments: str, timeout: float = 120.0) -> dict[str, object]:
        completed = subprocess.run(
            [str(Path(sys.executable).parent / "betake"), *arguments, "--json"],
            cwd=REPOSITORY_ROOT,
            env=self.environment(),
            capture_output=True,
            timeout=timeout,
            check=False,
        )
        if completed.returncode != 0:
            raise StackError(
                f"betake {arguments[0]} failed ({completed.returncode}): "
                f"{completed.stdout.decode(errors='replace')[-600:]} "
                f"{completed.stderr.decode(errors='replace')[-600:]}"
            )
        result = json.loads(completed.stdout or b"{}")
        return result if isinstance(result, dict) else {}

    def open_fixture(self) -> None:
        opened = self.cli(
            "tab", "new", self.fixture.url, "--timeout", "3m", timeout=200
        )
        result = opened.get("result")
        tab = result.get("tab_id") if isinstance(result, dict) else None
        self.tab_id = str(tab) if tab is not None else None
        deadline = time.monotonic() + 30
        while self.fixture.log.latest("layout") is None:
            if time.monotonic() > deadline:
                raise StackError("the fixture page never reported its layout")
            time.sleep(0.2)

    def hand_off(self) -> str:
        with contextlib.suppress(FileNotFoundError):
            self.link_file.unlink()
        arguments = [
            str(Path(sys.executable).parent / "betake"),
            "handoff",
            "viewbench: measure the view",
            "--timeout",
            HANDOFF_TIMEOUT,
            "--json",
        ]
        if self.tab_id is not None:
            arguments += ["--tab", self.tab_id]
        self._handoff = subprocess.Popen(
            arguments,
            cwd=REPOSITORY_ROOT,
            env=self.environment(),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )
        deadline = time.monotonic() + HANDOFF_LINK_SECONDS
        while not self.link_file.exists():
            if self._handoff.poll() is not None:
                _, error = self._handoff.communicate()
                raise StackError(
                    "the handoff ended before a link: "
                    + error.decode(errors="replace")[-600:]
                )
            if time.monotonic() > deadline:
                raise StackError("no handoff link was written")
            time.sleep(0.1)
        if self.link_file.stat().st_mode & 0o077:
            raise StackError("the link file is readable by others")
        link = self.link_file.read_text().strip()
        self.serving = self._read_serving()
        return link

    def _read_serving(self) -> Serving:
        path = self.control / "serving.json"
        deadline = time.monotonic() + HELPER_READY_SECONDS
        while not path.exists():
            if time.monotonic() > deadline:
                raise StackError("the loopback helper did not report its ports")
            time.sleep(0.1)
        raw = json.loads(path.read_text())
        return Serving(
            str(raw["host"]), int(raw["https_port"]), int(raw["udp_port"]), raw
        )

    def handoff_open(self) -> bool:
        return self._handoff is not None and self._handoff.poll() is None

    def handoff_result(self, wait: float) -> dict[str, object] | None:
        if self._handoff is None:
            return None
        try:
            output, _ = self._handoff.communicate(timeout=wait)
        except subprocess.TimeoutExpired:
            return None
        text = output.decode(errors="replace")
        if "/h/" in text:
            return {"redacted": True}
        with contextlib.suppress(ValueError):
            parsed = json.loads(text)
            if isinstance(parsed, dict):
                return parsed
        return {"raw": text[-400:]}

    def control_request(self, **request: object) -> dict[str, object]:
        import socket

        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
            connection.settimeout(5)
            connection.connect(str(self.control / "control.sock"))
            connection.sendall(json.dumps(request).encode() + b"\n")
            reply = b""
            while not reply.endswith(b"\n"):
                chunk = connection.recv(65536)
                if not chunk:
                    break
                reply += chunk
        parsed = json.loads(reply)
        return parsed if isinstance(parsed, dict) else {}

    def collect(self) -> None:
        for name in (
            "shaper.jsonl",
            "requests.jsonl",
            "broker-messages.jsonl",
            "datagrams.jsonl",
            "helper.log",
            "serving.json",
        ):
            source = self.control / name
            if source.exists():
                shutil.copyfile(source, self.run_dir / name)
                (self.run_dir / name).chmod(0o600)

    def stop(self) -> None:
        if self._handoff is not None and self._handoff.poll() is None:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(self._handoff.pid, signal.SIGTERM)
            with contextlib.suppress(subprocess.TimeoutExpired):
                self._handoff.wait(STOP_SECONDS)
        broker = self._broker
        if broker is not None:
            if broker.poll() is None:
                broker.send_signal(signal.SIGTERM)
                with contextlib.suppress(subprocess.TimeoutExpired):
                    broker.wait(STOP_SECONDS)
            with contextlib.suppress(ProcessLookupError, PermissionError):
                os.killpg(broker.pid, signal.SIGKILL)
            broker.wait()
        self.collect()
        with contextlib.suppress(FileNotFoundError):
            self.link_file.unlink()
        with contextlib.suppress(Exception):
            self.fixture.stop()
        for handle in self._logs:
            handle.close()
