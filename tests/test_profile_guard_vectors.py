from __future__ import annotations

import functools
import json
import os
import re
import socket
import stat
import subprocess
import sys
import tempfile
import unittest
from collections.abc import Iterator, Mapping
from contextlib import contextmanager
from pathlib import Path
from unittest import mock

from betake import profile_lock
from betake.profile_lock import ProfileLock
from betake.protocol import ProtocolError
from betake.protocol.errors import PROFILE_IN_USE

VECTORS_PATH = (
    Path(__file__).resolve().parents[1]
    / "fixtures"
    / "profile-guard"
    / "authority.json"
)
WRITE_VARIABLE = "BETAKE_WRITE_PROFILE_GUARD_VECTORS"
ROOT = "@ROOT@"
PROFILE = "@PROFILE@"
HOSTNAME = "@HOSTNAME@"
DEAD_PID = "@DEAD_PID@"
LIVE_PID = "@LIVE_PID@"
LIVE_START = "@LIVE_START@"
PLAIN_PATH = re.compile(r"[A-Za-z0-9/_.-]+")
BEYOND_C_INT = 2**31

PARENT_LOCK_HOLDER = (
    "import fcntl, os, sys\n"
    "descriptor = os.open(sys.argv[1], os.O_RDWR | os.O_CREAT, 0o600)\n"
    "fcntl.lockf(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)\n"
    "print('ready', flush=True)\n"
    "sys.stdin.read()\n"
)

ENCODED_RECORDS: tuple[tuple[str, str, str, int, str], ...] = (
    ("plain", "profile", "host.example", 4242, "darwin:Fri Nov 20 20:04:51 2026"),
    ("non-ascii", "prøfil-日本-😀", "hôte-日本", 1, "linux:123456"),
    (
        "escapes",
        'q"uote\\back slash\ttab\nline\x7f\x01',
        'h"\\\b\f\r',
        2**31 - 1,
        'start "quoted" \\ é',
    ),
)


def record(**changes: object) -> str:
    fields: dict[str, object] = {
        "version": 1,
        "kind": "betake-profile-authority",
        "profile": PROFILE,
        "hostname": HOSTNAME,
        "pid": DEAD_PID,
        "process_start": "unused-start",
    }
    fields.update(changes)
    return (
        "{" + ",".join(f'"{name}":{value_text(fields[name])}' for name in fields) + "}"
    )


def value_text(value: object) -> str:
    if isinstance(value, Raw):
        return value.text
    if value in (DEAD_PID, LIVE_PID):
        return str(value)
    return json.dumps(value)


class Raw:
    def __init__(self, text: str) -> None:
        self.text = text


def file(content: str, mode: int = 0o600) -> dict[str, object]:
    return {"kind": "file", "mode": f"{mode:o}", "content": content}


EXISTING_AUTHORITIES: tuple[tuple[str, dict[str, object] | None], ...] = (
    ("absent", None),
    ("dead-owner", file(record())),
    ("live-owner", file(record(pid=LIVE_PID, process_start=LIVE_START))),
    ("live-pid-with-another-start", file(record(pid=LIVE_PID))),
    ("unknown-field-beside-a-dead-owner", file(record(extra=[1, {"a": None}]))),
    (
        "repeated-field-keeps-the-last",
        file(record(profile="/elsewhere")[:-1] + f',"profile":"{PROFILE}"}}'),
    ),
    ("whitespace-around-a-dead-owner", file(" \n" + record() + "\r\n\t")),
    ("malformed-json", file("{not json")),
    ("empty-file", file("")),
    ("trailing-data", file(record() + "x")),
    ("byte-order-mark", file("\ufeff" + record())),
    ("not-an-object", file("[" + record() + "]")),
    ("foreign-profile", file(record(profile=f"{ROOT}/elsewhere"))),
    ("profile-not-resolved", file(record(profile=f"{PROFILE}/"))),
    ("foreign-hostname", file(record(hostname="other-host.invalid"))),
    ("readable-by-others", file(record(), 0o644)),
    ("read-only", file(record(), 0o400)),
    ("symbolic-link-to-a-dead-owner", {"kind": "symlink", "content": record()}),
    ("directory", {"kind": "directory"}),
    ("version-two", file(record(version=2))),
    ("version-as-text", file(record(version="1"))),
    ("version-missing", file(record().replace('"version":1,', ""))),
    ("version-as-a-float", file(record(version=1.0))),
    ("version-as-true", file(record(version=True))),
    ("another-kind", file(record(kind="betake-profile"))),
    ("pid-zero", file(record(pid=0))),
    ("pid-negative", file(record(pid=-7))),
    ("pid-as-a-float", file(record(pid=Raw(f"{DEAD_PID}.0")))),
    ("pid-as-text", file(record(pid=Raw(f'"{DEAD_PID}"')))),
    ("pid-as-true", file(record(pid=True))),
    ("pid-beyond-the-c-int", file(record(pid=BEYOND_C_INT))),
    ("empty-process-start", file(record(process_start=""))),
    ("process-start-as-a-number", file(record(process_start=7))),
    ("invalid-utf8", {"kind": "file", "mode": "600", "content_hex": "7b22ff227d"}),
)


def link(target: str) -> dict[str, object]:
    return {"kind": "symlink", "target": target}


PLAIN_FILE: Mapping[str, object] = {"kind": "file"}
HELD_FILE: Mapping[str, object] = {"kind": "file", "locked_by_another_process": True}
DIRECTORY: Mapping[str, object] = {"kind": "directory"}
FOREIGN_ADDRESS = "203.0.113.7"

NATIVE_LOCKS: tuple[
    tuple[str, Mapping[str, object] | None, Mapping[str, object] | None], ...
] = (
    ("no-lock-files", None, None),
    ("free-parent-lock", PLAIN_FILE, None),
    ("parent-lock-held-by-another-process", HELD_FILE, None),
    ("parent-lock-is-a-directory", DIRECTORY, None),
    ("parent-link-to-a-dead-process", link(f"127.0.0.1:+{DEAD_PID}"), None),
    ("parent-link-to-a-live-process", link(f"127.0.0.1:+{LIVE_PID}"), None),
    ("parent-link-without-the-mark", link(f"127.0.0.1:{DEAD_PID}"), None),
    ("parent-link-over-ipv6", link(f"::1:+{DEAD_PID}"), None),
    ("parent-link-to-another-host", link(f"{FOREIGN_ADDRESS}:+{DEAD_PID}"), None),
    ("parent-link-to-a-host-name", link(f"localhost:+{DEAD_PID}"), None),
    ("parent-link-without-a-pid", link("127.0.0.1"), None),
    ("parent-link-with-an-empty-pid", link("127.0.0.1:+"), None),
    ("parent-link-with-pid-zero", link("127.0.0.1:+0"), None),
    ("parent-link-with-a-negative-pid", link("127.0.0.1:-7"), None),
    ("parent-link-with-a-padded-pid", link(f"127.0.0.1:+ {DEAD_PID} "), None),
    ("parent-link-beyond-the-c-int", link(f"127.0.0.1:{BEYOND_C_INT}"), None),
    ("dangling-parent-link-to-a-path", link("elsewhere/.parentlock"), None),
    ("legacy-link-to-a-live-obsolete-process", None, link(f"127.0.0.1:+{LIVE_PID}")),
    (
        "legacy-link-while-the-parent-lock-is-held",
        HELD_FILE,
        link(f"127.0.0.1:+{DEAD_PID}"),
    ),
    ("legacy-link-to-a-live-process", PLAIN_FILE, link(f"127.0.0.1:{LIVE_PID}")),
    ("legacy-link-to-a-dead-process", PLAIN_FILE, link(f"127.0.0.1:{DEAD_PID}")),
    ("legacy-link-to-another-host", None, link(f"{FOREIGN_ADDRESS}:+{DEAD_PID}")),
    ("legacy-link-with-grouped-digits", None, link("127.0.0.1:+1_0")),
    ("legacy-link-with-doubled-separators", None, link("127.0.0.1:+1__0")),
    ("legacy-link-beyond-the-c-int", None, link(f"127.0.0.1:+{BEYOND_C_INT}")),
    ("legacy-lock-is-a-file", None, PLAIN_FILE),
    ("legacy-lock-is-a-directory", PLAIN_FILE, DIRECTORY),
)


@functools.cache
def reaped_child_pid() -> int:
    child = subprocess.Popen([sys.executable, "-c", "pass"])
    child.wait(5)
    return child.pid


@functools.cache
def own_process_start() -> str:
    start = profile_lock._process_start(os.getpid())
    if start is None:
        raise RuntimeError("this process has no readable start time")
    return start


class Workspace:
    def __init__(self, root: Path) -> None:
        self.root = root.resolve()
        if PLAIN_PATH.fullmatch(str(self.root)) is None:
            raise RuntimeError(f"temporary root is not a plain path: {self.root}")
        self.profile_dir = self.root / "profile"
        self.profile_dir.mkdir(mode=0o700)
        runtime_dir = self.root / "runtime"
        runtime_dir.mkdir(mode=0o700)
        self.authority_path = runtime_dir / "profile-authority.json"
        self.values = {
            PROFILE: str(self.profile_dir),
            ROOT: str(self.root),
            HOSTNAME: socket.gethostname(),
            DEAD_PID: str(reaped_child_pid()),
            LIVE_PID: str(os.getpid()),
            LIVE_START: own_process_start(),
        }

    def filled(self, template: str) -> str:
        for placeholder, value in self.values.items():
            template = template.replace(placeholder, value)
        return template


@contextmanager
def workspace() -> Iterator[Workspace]:
    with tempfile.TemporaryDirectory() as directory:
        yield Workspace(Path(directory))


def snapshot(path: Path) -> tuple[object, ...]:
    metadata = path.lstat()
    identity = (metadata.st_dev, metadata.st_ino, stat.S_IMODE(metadata.st_mode))
    if stat.S_ISLNK(metadata.st_mode):
        return (*identity, os.readlink(path), path.read_bytes())
    if stat.S_ISDIR(metadata.st_mode):
        return (*identity, sorted(os.listdir(path)))
    return (*identity, path.read_bytes())


def install_authority(space: Workspace, entry: Mapping[str, object]) -> None:
    path = space.authority_path
    kind = entry["kind"]
    if kind == "directory":
        path.mkdir(mode=0o700)
        return
    if "content_hex" in entry:
        payload = bytes.fromhex(str(entry["content_hex"]))
    else:
        payload = space.filled(str(entry["content"])).encode()
    if kind == "symlink":
        target = path.with_name("record-copy.json")
        target.write_bytes(payload)
        target.chmod(0o600)
        path.symlink_to(target)
        return
    path.write_bytes(payload)
    path.chmod(int(str(entry["mode"]), 8))


def existing_authority(entry: Mapping[str, object] | None) -> dict[str, object]:
    with workspace() as space:
        if entry is not None:
            install_authority(space, entry)
        before = None if entry is None else snapshot(space.authority_path)
        lock = ProfileLock(space.profile_dir, space.authority_path)
        result: dict[str, object] = {"entry": entry}
        try:
            lock.acquire()
        except ProtocolError as error:
            if error.code != PROFILE_IN_USE:
                raise
            result["outcome"] = "refused"
        except OverflowError as error:
            result["outcome"] = "refused"
            result["python_raises"] = type(error).__name__
        else:
            document = json.loads(space.authority_path.read_bytes())
            if document["pid"] != os.getpid() or not lock.held:
                raise RuntimeError("the claim did not write its own record")
            result["outcome"] = "claimed"
            return result
        if before != snapshot(space.authority_path):
            raise RuntimeError("a refused claim changed the authority file")
        return result


@contextmanager
def held_by_another_process(path: Path) -> Iterator[None]:
    holder = subprocess.Popen(
        [sys.executable, "-c", PARENT_LOCK_HOLDER, str(path)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        assert holder.stdout is not None
        if holder.stdout.readline() != "ready\n":
            raise RuntimeError("the lock holder did not start")
        yield
    finally:
        holder.communicate("", timeout=5)


@contextmanager
def installed_lock(
    space: Workspace, name: str, entry: Mapping[str, object] | None
) -> Iterator[None]:
    path = space.profile_dir / name
    if entry is None:
        yield
    elif entry["kind"] == "directory":
        path.mkdir(mode=0o700)
        yield
    elif entry["kind"] == "symlink":
        path.symlink_to(space.filled(str(entry["target"])))
        yield
    elif entry.get("locked_by_another_process"):
        with held_by_another_process(path):
            yield
    else:
        path.write_bytes(b"")
        path.chmod(0o600)
        yield


def native_lock(
    parent_lock: Mapping[str, object] | None, legacy_lock: Mapping[str, object] | None
) -> dict[str, object]:
    result: dict[str, object] = {"parent_lock": parent_lock, "legacy_lock": legacy_lock}
    with (
        workspace() as space,
        installed_lock(space, ".parentlock", parent_lock),
        installed_lock(space, "lock", legacy_lock),
    ):
        try:
            result["safe"] = profile_lock._native_lock_is_safe(space.profile_dir)
        except OverflowError as error:
            result["safe"] = False
            result["python_raises"] = type(error).__name__
    return result


def encoded_record(
    profile_name: str, hostname: str, pid: int, process_start: str
) -> dict[str, object]:
    with workspace() as space:
        lock = ProfileLock(space.root / profile_name, space.authority_path)
        with (
            mock.patch.object(socket, "gethostname", return_value=hostname),
            mock.patch.object(os, "getpid", return_value=pid),
            mock.patch.object(
                profile_lock, "_process_start", return_value=process_start
            ),
        ):
            lock.claim()
        payload = space.authority_path.read_bytes().decode("ascii")
        return {
            "profile_name": profile_name,
            "hostname": hostname,
            "pid": pid,
            "process_start": process_start,
            "payload": payload.replace(str(space.root), ROOT),
        }


@functools.cache
def existing_authorities() -> tuple[dict[str, object], ...]:
    return tuple(
        {"name": name, **existing_authority(entry)}
        for name, entry in EXISTING_AUTHORITIES
    )


@functools.cache
def native_locks() -> tuple[dict[str, object], ...]:
    return tuple(
        {"name": name, **native_lock(parent_lock, legacy_lock)}
        for name, parent_lock, legacy_lock in NATIVE_LOCKS
    )


@functools.cache
def rendered() -> str:
    vectors = {
        "refusal": {"code": PROFILE_IN_USE, "detail": profile_lock._LOCK_DETAIL},
        "parent_lock_holder": PARENT_LOCK_HOLDER,
        "encoded_records": [
            {"name": name, **encoded_record(profile_name, hostname, pid, start)}
            for name, profile_name, hostname, pid, start in ENCODED_RECORDS
        ],
        "existing_authorities": existing_authorities(),
        "native_locks": native_locks(),
    }
    return json.dumps(vectors, indent=2) + "\n"


class ProfileGuardVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_the_python_profile_lock_does(self) -> None:
        if os.environ.get(WRITE_VARIABLE) == "1":
            VECTORS_PATH.parent.mkdir(exist_ok=True)
            VECTORS_PATH.write_text(rendered(), encoding="utf-8")
        self.assertEqual(
            rendered(),
            VECTORS_PATH.read_text(encoding="utf-8"),
            f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
            "unittest tests.test_profile_guard_vectors",
        )

    def test_names_are_unique(self) -> None:
        for cases in (ENCODED_RECORDS, EXISTING_AUTHORITIES, NATIVE_LOCKS):
            names = [case[0] for case in cases]
            self.assertEqual(len(names), len(set(names)))

    def test_a_pid_beyond_the_c_int_escapes_as_an_overflow(self) -> None:
        self.assertEqual(
            {
                "pid-beyond-the-c-int": "OverflowError",
                "parent-link-beyond-the-c-int": "OverflowError",
            },
            {
                case["name"]: case["python_raises"]
                for case in (*existing_authorities(), *native_locks())
                if "python_raises" in case
            },
        )


if __name__ == "__main__":
    unittest.main()
