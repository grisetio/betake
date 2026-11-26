from __future__ import annotations

import json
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
from typing import Final

from benchmark.binaries import CLI_NAME, Binaries
from benchmark.isolation import (
    DISABLE_ADDONS_ENV,
    FIREFOX_PREFS_ENV,
    MACHINE_IDENTITY_ENV,
    REFUSE_NONLOCAL_CONNECTIONS_ENV,
    RELEASE_LINE_ENV,
    SESSION_ENV,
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
REPOSITORY = Path(__file__).resolve().parent.parent
WARMUP_SESSION = "benchmark-warmup"
LAUNCH_DIRECTORY: Final = "launch"
IDENTITY_FILE: Final = "machine-identity.json"
PREFS_FILE: Final = "firefox-prefs.json"
EXECUTABLE_DIRECTORY: Final = "bin"
PRIVATE_DIRECTORY_MODE: Final = 0o700
PRIVATE_FILE_MODE: Final = 0o600
PRIVATE_FILE_FLAGS: Final = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW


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


def write_private_json(path: Path, record: object) -> Path:
    path.parent.mkdir(mode=PRIVATE_DIRECTORY_MODE, exist_ok=True)
    path.parent.chmod(PRIVATE_DIRECTORY_MODE)
    descriptor = os.open(path, PRIVATE_FILE_FLAGS, PRIVATE_FILE_MODE)
    try:
        os.write(
            descriptor, (json.dumps(record, indent=2, sort_keys=True) + "\n").encode()
        )
        os.fchmod(descriptor, PRIVATE_FILE_MODE)
    finally:
        os.close(descriptor)
    return path


class IsolatedBroker:
    def __init__(
        self,
        *,
        browser_dir: Path,
        addon_path: str | None,
        binaries: Binaries,
        machine_identity: Mapping[str, object],
        inherited: Mapping[str, str] | None = None,
        phishing_list: Path | None = None,
        disable_addons: bool = False,
        refuse_nonlocal_connections: bool = False,
        firefox_prefs: Mapping[str, object] | None = None,
        release_line: str | None = None,
    ) -> None:
        self._binaries = binaries
        self._inherited = dict(os.environ if inherited is None else inherited)
        self.root = Path(tempfile.mkdtemp(prefix=ROOT_PREFIX)).resolve()
        self.variables = isolated_variables(
            self.root, browser_dir, addon_path, phishing_list
        )
        self._executable_dir = self.root / EXECUTABLE_DIRECTORY
        self._process: subprocess.Popen[bytes] | None = None
        try:
            refuse_managed_paths(
                {"root": self.root, **guarded_paths(self.variables)},
            )
            launch = self.root / LAUNCH_DIRECTORY
            self.variables[MACHINE_IDENTITY_ENV] = str(
                write_private_json(launch / IDENTITY_FILE, machine_identity)
            )
            if firefox_prefs is not None:
                self.variables[FIREFOX_PREFS_ENV] = str(
                    write_private_json(launch / PREFS_FILE, firefox_prefs)
                )
            if disable_addons:
                self.variables[DISABLE_ADDONS_ENV] = "1"
            if refuse_nonlocal_connections:
                self.variables[REFUSE_NONLOCAL_CONNECTIONS_ENV] = "1"
            if release_line is not None:
                self.variables[RELEASE_LINE_ENV] = release_line
            self._executable_dir.mkdir()
            (self._executable_dir / CLI_NAME).symlink_to(binaries.cli)
        except Exception:
            remove_root(self.root)
            raise
        (self.root / "work").mkdir()

    @property
    def pid(self) -> int | None:
        return None if self._process is None else self._process.pid

    @property
    def work_dir(self) -> Path:
        return self.root / "work"

    @property
    def cli(self) -> Path:
        return self._binaries.cli

    @property
    def data_dir(self) -> Path:
        return Path(self.variables["BETAKE_DATA_DIR"])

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
                [str(self._binaries.broker)],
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
            [str(self._binaries.cli), "tab", "list"],
            env={**environment, SESSION_ENV: WARMUP_SESSION},
            capture_output=True,
            text=True,
            timeout=SETUP_TIMEOUT_SECONDS,
            check=False,
        )
        if warmup.returncode != 0:
            raise BrokerStartError(f"browser warm-up exited {warmup.returncode}")

    def _wait_until_listening(self) -> None:
        assert self._process is not None
        socket_path = self.variables["BETAKE_SOCKET_PATH"]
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
