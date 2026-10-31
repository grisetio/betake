from __future__ import annotations

import contextlib
import os
import plistlib
import re
import shutil
import signal
import subprocess
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Literal

Context = Literal["shell", "interactive"]
JOB_PREFIX = "io.github.grisetio.live-web.e17"
PID_LINE = re.compile(r"^\s*pid = (\d+)\s*$", re.MULTILINE)


@dataclass(frozen=True)
class Setting:
    label: str
    wrapper: tuple[str, ...] = ()
    hold: bool = False
    app_nap_disabled: bool = False
    prefs: dict[str, object] = field(default_factory=dict)
    env: dict[str, str] = field(default_factory=dict)
    legacy_timers: bool = False


TASKPOLICY_TIER0 = ("/usr/sbin/taskpolicy", "-l", "0", "-t", "0")
TASKPOLICY_APP = ("/usr/sbin/taskpolicy", "-a")
FRAME_RATE_120: dict[str, object] = {"layout.frame_rate": 120}

SETTINGS = {
    setting.label: setting
    for setting in (
        Setting("base"),
        Setting("tier0", wrapper=TASKPOLICY_TIER0),
        Setting("app-policy", wrapper=TASKPOLICY_APP),
        Setting("app-policy-tier0", wrapper=(*TASKPOLICY_APP, *TASKPOLICY_TIER0[1:])),
        Setting("nap-off", app_nap_disabled=True),
        Setting("activity", hold=True),
        Setting("fr120", prefs=FRAME_RATE_120),
        Setting("tier0-fr120", wrapper=TASKPOLICY_TIER0, prefs=FRAME_RATE_120),
        Setting("app-policy-fr120", wrapper=TASKPOLICY_APP, prefs=FRAME_RATE_120),
        Setting("nap-off-fr120", app_nap_disabled=True, prefs=FRAME_RATE_120),
        Setting("activity-fr120", hold=True, prefs=FRAME_RATE_120),
        Setting(
            "all-fr120",
            wrapper=TASKPOLICY_APP,
            hold=True,
            app_nap_disabled=True,
            prefs=FRAME_RATE_120,
        ),
        Setting("all", wrapper=TASKPOLICY_APP, hold=True, app_nap_disabled=True),
        Setting("strict-vsync", env={"MOZ_HEADLESS_REFRESH_RATE": "120"}),
        Setting("legacy", legacy_timers=True),
        Setting("legacy-fr120", legacy_timers=True, prefs=FRAME_RATE_120),
        Setting(
            "legacy-app-policy-fr120",
            wrapper=TASKPOLICY_APP,
            legacy_timers=True,
            prefs=FRAME_RATE_120,
        ),
    )
}


def command(setting: Setting, argv: list[str], probe: Path) -> list[str]:
    prefix = list(setting.wrapper)
    if setting.hold:
        prefix += [str(probe), "hold", "--"]
    return [*prefix, *argv]


APP_NAP_ARGUMENTS = ("-NSAppSleepDisabled", "YES")


def firefox_arguments(setting: Setting, executable: Path, rest: list[str]) -> list[str]:
    extra = list(APP_NAP_ARGUMENTS) if setting.app_nap_disabled else []
    return [str(executable), *extra, *rest]


def remove_tree(path: Path) -> None:
    if path.exists():
        subprocess.run(
            ["/bin/chmod", "-RN", str(path)], capture_output=True, check=False
        )
        shutil.rmtree(path, ignore_errors=True)


def job_label(name: str) -> str:
    return f"{JOB_PREFIX}.{re.sub(r'[^A-Za-z0-9.-]', '-', name)}"


def job_plist(
    label: str,
    argv: list[str],
    env: dict[str, str],
    log: Path,
    working: Path,
    legacy_timers: bool = False,
) -> dict[str, object]:
    return {
        **({"LegacyTimers": True} if legacy_timers else {}),
        "Label": label,
        "ProgramArguments": argv,
        "EnvironmentVariables": env,
        "ProcessType": "Interactive",
        "RunAtLoad": True,
        "KeepAlive": False,
        "AbandonProcessGroup": False,
        "StandardOutPath": str(log),
        "StandardErrorPath": str(log),
        "WorkingDirectory": str(working),
    }


def parse_pid(printed: str) -> int | None:
    match = PID_LINE.search(printed)
    return int(match.group(1)) if match else None


def job_running(printed: str) -> bool:
    return bool(re.search(r"^\s*state = running\s*$", printed, re.MULTILINE))


def job_finished(printed: str) -> bool:
    exited = re.search(
        r"^\s*last exit code = (?!\(never exited\))", printed, re.MULTILINE
    )
    return bool(exited) and not job_running(printed)


def signal_group(group: int, signum: signal.Signals) -> None:
    with contextlib.suppress(ProcessLookupError, PermissionError):
        os.killpg(group, signum)


def group_alive(group: int) -> bool:
    try:
        os.killpg(group, 0)
    except (ProcessLookupError, PermissionError):
        return False
    return True


class Launched:
    def __init__(
        self,
        context: Context,
        argv: list[str],
        env: dict[str, str],
        log: Path,
        working: Path,
        name: str,
        legacy_timers: bool = False,
    ) -> None:
        self.context = context
        self._process: subprocess.Popen[bytes] | None = None
        self._label = job_label(name)
        self._plist = working / f"{self._label}.plist"
        self._domain = f"gui/{os.getuid()}"
        if context == "shell":
            with open(log, "wb") as out:
                self._process = subprocess.Popen(
                    argv,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=out,
                    stderr=subprocess.STDOUT,
                    start_new_session=True,
                    cwd=working,
                )
            return
        self._plist.write_bytes(
            plistlib.dumps(
                job_plist(self._label, argv, env, log, working, legacy_timers)
            )
        )
        subprocess.run(
            ["/bin/launchctl", "bootstrap", self._domain, str(self._plist)], check=True
        )

    def _print(self) -> str:
        return subprocess.run(
            ["/bin/launchctl", "print", f"{self._domain}/{self._label}"],
            capture_output=True,
            text=True,
            check=False,
        ).stdout

    def pid(self, timeout: float = 30.0) -> int:
        if self._process is not None:
            return self._process.pid
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            found = parse_pid(self._print())
            if found:
                return found
            time.sleep(0.1)
        raise TimeoutError(f"{self._label} has no pid")

    def running(self) -> bool:
        if self._process is not None:
            return self._process.poll() is None
        return not job_finished(self._print())

    def wait(self, timeout: float) -> None:
        deadline = time.monotonic() + timeout
        while self.running():
            if time.monotonic() > deadline:
                raise TimeoutError(f"{self._label} still running")
            time.sleep(0.5)

    def stop(self, timeout: float = 15.0) -> None:
        if self._process is not None:
            group = self._process.pid
            signal_group(group, signal.SIGTERM)
            deadline = time.monotonic() + timeout
            while (
                self._process.poll() is None or group_alive(group)
            ) and time.monotonic() < deadline:
                time.sleep(0.2)
            signal_group(group, signal.SIGKILL)
            self._process.wait(5)
            return
        subprocess.run(
            ["/bin/launchctl", "bootout", f"{self._domain}/{self._label}"],
            capture_output=True,
            check=False,
        )
        deadline = time.monotonic() + timeout
        while self._print() and time.monotonic() < deadline:
            time.sleep(0.2)
        self._plist.unlink(missing_ok=True)
