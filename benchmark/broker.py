from __future__ import annotations

import json
import os
import shutil
import signal
import socket
import subprocess
import tempfile
import time
from collections.abc import Mapping, Sequence
from pathlib import Path
from types import TracebackType

from benchmark.isolation import (
    guarded_paths,
    isolated_variables,
    process_environment,
    refuse_managed_paths,
)
from live_web.installation import BrokerEngine
from live_web.machine_identity import MachineIdentity, identity_path
from live_web.protected_fs import ensure_private_directory, write_once

SETUP_TIMEOUT_SECONDS = 120
READY_TIMEOUT_SECONDS = 30
STOP_TIMEOUT_SECONDS = 20
START_ATTEMPTS = 2
ROOT_PREFIX = "lwb-"
REPOSITORY = Path(__file__).resolve().parent.parent
WARMUP_SESSION = "benchmark-warmup"


MACOS_CHMOD = Path("/bin/chmod")


class BrokerStartError(RuntimeError):
    pass


def remove_root(root: Path) -> None:
    if not root.exists():
        return
    if MACOS_CHMOD.is_file():
        subprocess.run(
            [str(MACOS_CHMOD), "-R", "-N", str(root)],
            capture_output=True,
            check=False,
        )
    shutil.rmtree(root)


class IsolatedBroker:
    def __init__(
        self,
        *,
        browser_dir: Path,
        addon_path: str | None,
        executable_dir: Path,
        inherited: Mapping[str, str] | None = None,
        engine: BrokerEngine = BrokerEngine.CAMOUFOX,
        machine_identity: MachineIdentity | None = None,
        broker_command: Sequence[str] | None = None,
        phishing_list: Path | None = None,
    ) -> None:
        self.engine = engine
        self._broker_command = None if broker_command is None else tuple(broker_command)
        self._browser_dir = browser_dir
        self._addon_path = addon_path
        self._executable_dir = executable_dir
        self._inherited = dict(os.environ if inherited is None else inherited)
        self.root = Path(tempfile.mkdtemp(prefix=ROOT_PREFIX)).resolve()
        self.variables = isolated_variables(
            self.root, browser_dir, addon_path, engine, phishing_list
        )
        self._process: subprocess.Popen[bytes] | None = None
        try:
            refuse_managed_paths(
                {"root": self.root, **guarded_paths(self.variables)},
            )
            if engine is BrokerEngine.FIREFOX_PATCHED and machine_identity is None:
                raise BrokerStartError(
                    "the patched build needs a machine identity to present"
                )
            if machine_identity is not None:
                self._import_identity(machine_identity)
        except Exception:
            remove_root(self.root)
            raise
        (self.root / "work").mkdir()

    def _import_identity(self, identity: MachineIdentity) -> None:
        data_dir = Path(self.variables["LIVE_WEB_DATA_DIR"])
        target = identity_path(data_dir)
        ensure_private_directory(data_dir)
        ensure_private_directory(target.parent)
        payload = json.dumps(identity.record(), indent=2, sort_keys=True) + "\n"
        write_once(target, payload.encode())

    @property
    def pid(self) -> int | None:
        return None if self._process is None else self._process.pid

    @property
    def work_dir(self) -> Path:
        return self.root / "work"

    def agent_environment(self) -> dict[str, str]:
        return process_environment(
            self._inherited, self.variables, self._executable_dir
        )

    def start(self) -> None:
        failures: list[str] = []
        for _attempt in range(START_ATTEMPTS):
            try:
                self._start_once()
                return
            except BrokerStartError as error:
                failures.append(str(error))
                self._stop_process()
        raise BrokerStartError("; ".join(failures))

    def _start_once(self) -> None:
        environment = self.agent_environment()
        log = open(self.root / "broker.log", "ab")
        try:
            self._process = subprocess.Popen(
                list(
                    self._broker_command
                    or (str(self._executable_dir / "live-web-broker"),)
                ),
                env=environment,
                cwd=REPOSITORY,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=log,
                start_new_session=True,
            )
        finally:
            log.close()
        self._wait_until_listening()
        warmup = subprocess.run(
            [str(self._executable_dir / "live-web"), "tab", "list"],
            env={**environment, "LIVE_WEB_SESSION": WARMUP_SESSION},
            capture_output=True,
            text=True,
            timeout=SETUP_TIMEOUT_SECONDS,
            check=False,
        )
        if warmup.returncode != 0:
            raise BrokerStartError(f"browser warm-up exited {warmup.returncode}")

    def _wait_until_listening(self) -> None:
        assert self._process is not None
        socket_path = self.variables["LIVE_WEB_SOCKET_PATH"]
        deadline = time.monotonic() + READY_TIMEOUT_SECONDS
        while time.monotonic() < deadline:
            code = self._process.poll()
            if code is not None:
                raise BrokerStartError(f"broker exited {code}")
            probe = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            try:
                probe.connect(socket_path)
                return
            except OSError:
                time.sleep(0.2)
            finally:
                probe.close()
        raise BrokerStartError("broker did not listen in time")

    def _stop_process(self) -> None:
        process, self._process = self._process, None
        if process is None:
            return
        if process.poll() is None:
            try:
                os.killpg(process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                process.wait(STOP_TIMEOUT_SECONDS)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                process.wait()

    def stop(self) -> None:
        self._stop_process()

    def close(self) -> None:
        self._stop_process()
        subprocess.run(
            ["pkill", "-f", str(self.root)],
            capture_output=True,
            check=False,
        )
        remove_root(self.root)

    def __enter__(self) -> IsolatedBroker:
        try:
            self.start()
        except BaseException:
            self.close()
            raise
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self.close()
