from __future__ import annotations

import json
import os
import sqlite3
import sys
import zoneinfo
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any
from unittest import mock

from betake import profile_lock
from betake.firefox_releases import ReleaseLine
from betake.installation import FIREFOX_PROFILE_AUTHORITY_NAME, FIREFOX_PROFILE_NAME
from betake.machine_identity import Area, Size
from betake.machine_measure import MeasuredDisplay, MeasuredMachine
from betake.machine_setup import MachineSetup
from betake.profile_lock import ProfileLock
from betake.protected_fs import ensure_private_directory
from betake.protocol import ProtocolError
from betake.security_hold import watch_state_path
from betake.security_watch import FetchError, run_watch
from betake.tailnet_node import (
    TAILNET_STATE_FILE,
    TAILNET_STATE_NAME,
    UnsafeStateError,
    check_state_directory,
)
from tests import artifact_store_steps, journal_scripts

REPOSITORY = Path(__file__).resolve().parents[1]
ZONES = REPOSITORY / "fixtures" / "machine" / "zoneinfo"
EPOCH = datetime(1970, 1, 1, tzinfo=UTC)


def moment(micros: int) -> datetime:
    return EPOCH + timedelta(microseconds=micros)


def journal(data_dir: Path, request: dict[str, Any]) -> dict[str, object]:
    results = journal_scripts.run(request["steps"], data_dir)
    database = data_dir / journal_scripts.DATABASE
    connection = sqlite3.connect(f"file:{database}?immutable=1", uri=True)
    try:
        (schema_version,) = connection.execute(
            "SELECT schema_version FROM journal_metadata"
        ).fetchone()
        (user_version,) = connection.execute("PRAGMA user_version").fetchone()
    finally:
        connection.close()
    return {
        "results": results,
        "versions": {"schema_version": schema_version, "user_version": user_version},
    }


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


def machine_identity(data_dir: Path, request: dict[str, Any]) -> dict[str, object]:
    zoneinfo.reset_tzpath([str(ZONES)])
    zoneinfo.ZoneInfo.clear_cache()
    machine = measured(request["measured"])
    setup = MachineSetup(data_dir, measure=lambda: machine, repository=REPOSITORY)
    previous = setup.stored()
    setup.apply()
    return {
        "previous": None if previous is None else previous.record(),
        "stored": setup.path.read_text(encoding="utf-8"),
    }


def security_watch(data_dir: Path, request: dict[str, Any]) -> dict[str, object]:
    responses: dict[str, str] = request["responses"]

    def fetch(url: str) -> bytes:
        name = responses.get(url)
        if name is None:
            raise FetchError(url, 404)
        return (REPOSITORY / "fixtures" / name).read_bytes()

    run_watch(
        data_dir,
        ReleaseLine(request["line"]),
        fetch,
        now=lambda: moment(request["at"]),
    )
    return {"stored": watch_state_path(data_dir).read_text(encoding="utf-8")}


def profile_authority(
    data_dir: Path, runtime_dir: Path, request: dict[str, Any]
) -> dict[str, object]:
    authority_path = runtime_dir / FIREFOX_PROFILE_AUTHORITY_NAME
    lock = ProfileLock(data_dir / FIREFOX_PROFILE_NAME, authority_path)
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


def tailnet(data_dir: Path, request: dict[str, Any]) -> dict[str, object]:
    state_dir = data_dir / TAILNET_STATE_NAME
    if request["action"] == "prepare":
        ensure_private_directory(data_dir)
        ensure_private_directory(state_dir)
        state_file = state_dir / TAILNET_STATE_FILE
        state_file.write_bytes(b"{}")
        state_file.chmod(0o600)
    else:
        ensure_private_directory(data_dir)
    try:
        checked = str(check_state_directory(state_dir))
    except UnsafeStateError as error:
        checked = f"unsafe: {error}"
    return {"checked": checked}


def artifacts(data_dir: Path, request: dict[str, Any]) -> list[object]:
    return artifact_store_steps.run(
        request["store"], data_dir / request["directory"], request["steps"]
    )


def perform(request: dict[str, Any]) -> object:
    data_dir = Path(request["data_dir"])
    match request["kind"]:
        case "journal":
            return journal(data_dir, request)
        case "machine-identity":
            return machine_identity(data_dir, request)
        case "security-watch":
            return security_watch(data_dir, request)
        case "profile-authority":
            return profile_authority(data_dir, Path(request["runtime_dir"]), request)
        case "tailnet":
            return tailnet(data_dir, request)
        case "artifacts":
            return artifacts(data_dir, request)
        case kind:
            raise ValueError(f"unknown file kind {kind!r}")


if __name__ == "__main__":
    print(json.dumps(perform(json.load(sys.stdin))))
