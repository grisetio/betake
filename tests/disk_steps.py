from __future__ import annotations

import json
import os
import sys
import zoneinfo
from dataclasses import dataclass
from pathlib import Path
from typing import Any
from unittest import mock

from betake import profile_lock
from betake.machine_identity import Area, Size, identity_path
from betake.machine_measure import MeasuredDisplay, MeasuredMachine
from betake.machine_setup import MachineSetup
from betake.profile_lock import ProfileLock
from betake.protocol import ProtocolError

REPOSITORY = Path(__file__).resolve().parents[1]
ZONES = REPOSITORY / "fixtures" / "machine" / "zoneinfo"


@dataclass(frozen=True)
class Installation:
    data_dir: Path
    runtime_dir: Path

    @classmethod
    def from_environment(cls, environ: dict[str, str]) -> Installation:
        return cls(
            Path(environ["BETAKE_DATA_DIR"]), Path(environ["BETAKE_RUNTIME_DIR"])
        )

    @property
    def machine_identity_path(self) -> Path:
        return identity_path(self.data_dir)

    @property
    def firefox_profile_dir(self) -> Path:
        return self.data_dir / "firefox-profile"

    @property
    def firefox_profile_authority_path(self) -> Path:
        return self.runtime_dir / "firefox-profile-authority.json"


def measured_display(display: dict[str, Any] | None) -> MeasuredDisplay | None:
    if display is None:
        return None
    screen, available = display["screen"], display["available"]
    return MeasuredDisplay(
        screen=Size(screen["width"], screen["height"]),
        available=Area(
            available["left"], available["top"], available["width"], available["height"]
        ),
        pixel_ratio=display["pixel_ratio"],
        colour_depth=display["colour_depth"],
        hdr=display["hdr"],
        refresh_rate=display["refresh_rate"],
    )


def measured(spec: dict[str, Any]) -> MeasuredMachine:
    return MeasuredMachine(
        display=measured_display(spec["display"]),
        fonts=tuple(spec["fonts"]),
        logical_cores=spec["logical_cores"],
        time_zone=spec["time_zone"],
        languages=tuple(spec["languages"]),
    )


def machine_identity(paths: Installation, request: dict[str, Any]) -> dict[str, object]:
    zoneinfo.reset_tzpath([str(ZONES)])
    zoneinfo.ZoneInfo.clear_cache()
    machine = measured(request["measured"])
    setup = MachineSetup(paths.data_dir, measure=lambda: machine, repository=REPOSITORY)
    if setup.path != paths.machine_identity_path:
        raise AssertionError(f"machine setup stores {setup.path}")
    previous = setup.stored()
    setup.apply()
    return {
        "previous": None if previous is None else previous.record(),
        "stored": paths.machine_identity_path.read_text(encoding="utf-8"),
    }


def profile_authority(
    paths: Installation, request: dict[str, Any]
) -> dict[str, object]:
    authority_path = paths.firefox_profile_authority_path
    lock = ProfileLock(paths.firefox_profile_dir, authority_path)
    gone = request.get("gone_pid")
    real_start = profile_lock._process_start

    def start_of(pid: int) -> str | None:
        return "a process that replaced the owner" if pid == gone else real_start(pid)

    with mock.patch.object(profile_lock, "_process_start", side_effect=start_of):
        try:
            lock.claim()
        except ProtocolError as error:
            outcome = f"refused: {error.code}"
        else:
            outcome = "claimed"
    return {
        "outcome": outcome,
        "pid": os.getpid(),
        "stored": authority_path.read_text(encoding="utf-8"),
    }


def perform(request: dict[str, Any]) -> object:
    paths = Installation.from_environment(request["environment"])
    match request["kind"]:
        case "machine-identity":
            return machine_identity(paths, request)
        case "profile-authority":
            return profile_authority(paths, request)
        case kind:
            raise ValueError(f"unknown file kind {kind!r}")


if __name__ == "__main__":
    request = json.loads(sys.stdin.readline())
    print(json.dumps(perform(request)), flush=True)
    if request.get("hold"):
        sys.stdin.read()
