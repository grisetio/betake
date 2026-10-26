from __future__ import annotations

import os
import shutil
import signal
import socket
import subprocess
import tempfile
import time
from collections.abc import Mapping
from pathlib import Path
from types import TracebackType

from benchmark.isolation import (
    guarded_paths,
    isolated_variables,
    process_environment,
    refuse_managed_paths,
)

SETUP_TIMEOUT_SECONDS = 120
READY_TIMEOUT_SECONDS = 30
STOP_TIMEOUT_SECONDS = 20
START_ATTEMPTS = 2
ROOT_PREFIX = "lwb-"


class BrokerStartError(RuntimeError):
    pass


class IsolatedBroker:
    def __init__(
        self,
        *,
        browser_dir: Path,
        addon_path: str | None,
        executable_dir: Path,
        inherited: Mapping[str, str] | None = None,
    ) -> None:
        self._browser_dir = browser_dir
        self._addon_path = addon_path
        self._executable_dir = executable_dir
        self._inherited = dict(os.environ if inherited is None else inherited)
        self.root = Path(tempfile.mkdtemp(prefix=ROOT_PREFIX)).resolve()
        self.variables = isolated_variables(self.root, browser_dir, addon_path)
        self._process: subprocess.Popen[bytes] | None = None
        try:
            refuse_managed_paths(
                {"root": self.root, **guarded_paths(self.variables)},
            )
        except Exception:
            shutil.rmtree(self.root, ignore_errors=True)
            raise
        (self.root / "work").mkdir()

    @property
    def work_dir(self) -> Path:
        return self.root / "work"

    def agent_environment(self) -> dict[str, str]:
        return process_environment(
            self._inherited, self.variables, self._executable_dir, broker=False
        )

    def _broker_environment(self) -> dict[str, str]:
        return process_environment(
            self._inherited, self.variables, self._executable_dir, broker=True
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
        environment = self._broker_environment()
        setup = subprocess.run(
            [str(self._executable_dir / "live-web"), "admin", "setup"],
            env=environment,
            capture_output=True,
            text=True,
            timeout=SETUP_TIMEOUT_SECONDS,
            check=False,
        )
        if setup.returncode != 0:
            raise BrokerStartError(f"setup exited {setup.returncode}")
        log = open(self.root / "broker.log", "ab")
        try:
            self._process = subprocess.Popen(
                [str(self._executable_dir / "live-web-broker")],
                env=environment,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=log,
                start_new_session=True,
            )
        finally:
            log.close()
        self._wait_until_listening()
        browser = subprocess.run(
            [str(self._executable_dir / "live-web"), "admin", "browser", "start"],
            env=environment,
            capture_output=True,
            text=True,
            timeout=SETUP_TIMEOUT_SECONDS,
            check=False,
        )
        if browser.returncode != 0:
            raise BrokerStartError(f"browser start exited {browser.returncode}")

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

    def close(self) -> None:
        self._stop_process()
        subprocess.run(
            ["pkill", "-f", str(self.root)],
            capture_output=True,
            check=False,
        )
        shutil.rmtree(self.root, ignore_errors=True)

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
