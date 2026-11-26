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
from betake.installation import InstallationPaths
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
    UnsafeStateError,
    check_state_directory,
)
from tests import artifact_store_steps, journal_scripts

REPOSITORY = Path(__file__).resolve().parents[1]
ZONES = REPOSITORY / "fixtures" / "machine" / "zoneinfo"
EPOCH = datetime(1970, 1, 1, tzinfo=UTC)


def moment(micros: int) -> datetime:
    return EPOCH + timedelta(microseconds=micros)


class InstalledJournal(journal_scripts.Runner):
    def __init__(self, directory: Path) -> None:
        super().__init__(directory.parent)
        self.directory = directory

    def path(self, name: str) -> Path:
        return self.directory / Path(name).relative_to(journal_scripts.DIRECTORY)


def journal(paths: InstallationPaths, request: dict[str, Any]) -> dict[str, object]:
    runner = InstalledJournal(paths.journal_dir)
    results = [runner.run(step) for step in request["steps"]]
    if runner.journal is not None:
        raise AssertionError("a journal step must end with its journal closed")
    database = runner.path(journal_scripts.DATABASE)
    connection = sqlite3.connect(f"{database.as_uri()}?immutable=1", uri=True)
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


def machine_identity(
    paths: InstallationPaths, request: dict[str, Any]
) -> dict[str, object]:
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


def security_watch(
    paths: InstallationPaths, request: dict[str, Any]
) -> dict[str, object]:
    responses: dict[str, str] = request["responses"]

    def fetch(url: str) -> bytes:
        name = responses.get(url)
        if name is None:
            raise FetchError(url, 404)
        return (REPOSITORY / "fixtures" / name).read_bytes()

    run_watch(
        paths.data_dir,
        ReleaseLine(request["line"]),
        fetch,
        now=lambda: moment(request["at"]),
    )
    return {"stored": watch_state_path(paths.data_dir).read_text(encoding="utf-8")}


def profile_authority(
    paths: InstallationPaths, request: dict[str, Any]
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


def tailnet(paths: InstallationPaths, request: dict[str, Any]) -> dict[str, object]:
    settings = paths.tailnet
    if settings is None:
        raise AssertionError("the installation names no tailnet helper")
    state_dir = settings.state_dir
    ensure_private_directory(paths.data_dir)
    if request["action"] == "prepare":
        ensure_private_directory(state_dir)
        state_file = state_dir / TAILNET_STATE_FILE
        state_file.write_bytes(b"{}")
        state_file.chmod(0o600)
    try:
        checked = str(check_state_directory(state_dir))
    except UnsafeStateError as error:
        checked = f"unsafe: {error}"
    return {"checked": checked, "configured": settings.configured}


def artifacts(paths: InstallationPaths, request: dict[str, Any]) -> list[object]:
    stores = {
        "captures": paths.capture_dir,
        "looks": paths.look_dir,
        "downloads": paths.download_dir,
    }
    store = request["store"]
    return artifact_store_steps.run(store, stores[store], request["steps"])


def perform(request: dict[str, Any]) -> object:
    paths = InstallationPaths.from_environment(request["environment"])
    match request["kind"]:
        case "journal":
            return journal(paths, request)
        case "machine-identity":
            return machine_identity(paths, request)
        case "security-watch":
            return security_watch(paths, request)
        case "profile-authority":
            return profile_authority(paths, request)
        case "tailnet":
            return tailnet(paths, request)
        case "artifacts":
            return artifacts(paths, request)
        case kind:
            raise ValueError(f"unknown file kind {kind!r}")


if __name__ == "__main__":
    request = json.loads(sys.stdin.readline())
    print(json.dumps(perform(request)), flush=True)
    if request.get("hold"):
        sys.stdin.read()
