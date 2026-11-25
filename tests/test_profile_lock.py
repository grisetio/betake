from __future__ import annotations

import json
import os
import socket
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from betake import profile_lock
from betake.profile_lock import ProfileLock
from betake.protocol import ProtocolError
from betake.protocol.errors import PROFILE_IN_USE
from tests.hang_guard import HANG_GUARD_SECONDS

_REPO_ROOT = Path(__file__).resolve().parents[1]

_HOLDER_SCRIPT = (
    "import sys\n"
    "from pathlib import Path\n"
    "from betake.profile_lock import ProfileLock\n"
    "lock = ProfileLock(Path(sys.argv[1]), Path(sys.argv[2]))\n"
    "lock.acquire()\n"
    "print('ready', flush=True)\n"
    "sys.stdin.read()\n"
)

_PARENT_LOCK_HOLDER_SCRIPT = (
    "import fcntl, os, sys\n"
    "descriptor = os.open(sys.argv[1], os.O_RDWR | os.O_CREAT, 0o600)\n"
    "fcntl.lockf(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)\n"
    "print('ready', flush=True)\n"
    "sys.stdin.read()\n"
)


def _workspace(root: Path) -> tuple[Path, Path]:
    profile_dir = root / "profile"
    profile_dir.mkdir(mode=0o700)
    runtime_dir = root / "runtime"
    runtime_dir.mkdir(mode=0o700)
    return profile_dir, runtime_dir / "profile-authority.json"


def _payload(profile: str, hostname: str, pid: int, process_start: str) -> bytes:
    document = {
        "version": 1,
        "kind": "betake-profile-authority",
        "profile": profile,
        "hostname": hostname,
        "pid": pid,
        "process_start": process_start,
    }
    return json.dumps(document, separators=(",", ":"), sort_keys=True).encode()


def _install(path: Path, payload: bytes, mode: int) -> tuple[int, int]:
    path.write_bytes(payload)
    path.chmod(mode)
    return _identity(path)


def _identity(path: Path) -> tuple[int, int]:
    metadata = path.lstat()
    return (metadata.st_dev, metadata.st_ino)


def _reaped_child_pid() -> int:
    child = subprocess.Popen([sys.executable, "-c", "pass"])
    child.wait(HANG_GUARD_SECONDS)
    return child.pid


_PORTABLE_LOCALE = {"LANG": "C", "LC_ALL": "C"}
_FRENCH_LOCALE = {"LANG": "fr_FR.UTF-8", "LC_ALL": "fr_FR.UTF-8"}


def _spawn_holder(
    profile_dir: Path, authority_path: Path, locale: dict[str, str] | None = None
) -> subprocess.Popen[str]:
    holder = subprocess.Popen(
        [sys.executable, "-c", _HOLDER_SCRIPT, str(profile_dir), str(authority_path)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        cwd=_REPO_ROOT,
        env={**os.environ, **(locale or {})},
    )
    assert holder.stdout is not None
    if holder.stdout.readline() != "ready\n":
        raise RuntimeError("profile authority holder did not start")
    return holder


class ProfileLockAuthorityTests(unittest.TestCase):
    def test_live_owner_refuses_then_a_dead_process_record_is_reclaimed(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            profile_dir, authority_path = _workspace(root)
            holder = _spawn_holder(profile_dir, authority_path)
            try:
                record = authority_path.read_bytes()
                record_identity = _identity(authority_path)
                self.assertEqual(holder.pid, json.loads(record.decode("utf-8"))["pid"])

                lock = ProfileLock(profile_dir, authority_path)
                with self.assertRaises(ProtocolError) as caught:
                    lock.acquire()

                self.assertEqual(PROFILE_IN_USE, caught.exception.code)
                self.assertIsNone(holder.poll())
                self.assertEqual(record, authority_path.read_bytes())
                self.assertEqual(record_identity, _identity(authority_path))

                assert holder.stdin is not None
                holder.stdin.close()
                holder.wait(HANG_GUARD_SECONDS)

                restarted = ProfileLock(profile_dir, authority_path)
                restarted.acquire()

                document = json.loads(authority_path.read_text(encoding="utf-8"))
                self.assertEqual(1, document["version"])
                self.assertEqual("betake-profile-authority", document["kind"])
                self.assertEqual(str(profile_dir.resolve()), document["profile"])
                self.assertEqual(socket.gethostname(), document["hostname"])
                self.assertEqual(os.getpid(), document["pid"])
                self.assertTrue(document["process_start"])
                self.assertNotEqual(record_identity, _identity(authority_path))

                restarted.release()
                self.assertFalse(authority_path.exists())
            finally:
                if holder.poll() is None:
                    holder.kill()
                    holder.wait(HANG_GUARD_SECONDS)
                assert holder.stdout is not None
                holder.stdout.close()

    def test_malformed_record_fails_closed_and_stays_untouched(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            profile_dir, authority_path = _workspace(root)
            payload = b"{not json"
            record_identity = _install(authority_path, payload, 0o600)

            lock = ProfileLock(profile_dir, authority_path)
            with self.assertRaises(ProtocolError) as caught:
                lock.acquire()

            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertEqual(payload, authority_path.read_bytes())
            self.assertEqual(record_identity, _identity(authority_path))
            self.assertEqual(0o600, stat.S_IMODE(authority_path.lstat().st_mode))

    def test_foreign_profile_and_foreign_hostname_records_fail_closed(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            profile_dir, authority_path = _workspace(root)
            dead_pid = _reaped_child_pid()

            foreign_profile = _install(
                authority_path,
                _payload(
                    str(root / "elsewhere"),
                    socket.gethostname(),
                    dead_pid,
                    "unused-start",
                ),
                0o600,
            )
            lock = ProfileLock(profile_dir, authority_path)
            with self.assertRaises(ProtocolError) as caught:
                lock.acquire()
            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertEqual(foreign_profile, _identity(authority_path))
            foreign_bytes = authority_path.read_bytes()

            foreign_hostname = _install(
                authority_path,
                _payload(
                    str(profile_dir.resolve()),
                    "other-host.invalid",
                    dead_pid,
                    "unused-start",
                ),
                0o600,
            )
            with self.assertRaises(ProtocolError) as caught:
                lock.acquire()
            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertEqual(foreign_hostname, _identity(authority_path))
            self.assertNotEqual(foreign_bytes, authority_path.read_bytes())

    def test_mode_unsafe_record_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            profile_dir, authority_path = _workspace(root)
            dead_pid = _reaped_child_pid()
            reclaimable = _payload(
                str(profile_dir.resolve()),
                socket.gethostname(),
                dead_pid,
                "unused-start",
            )
            record_identity = _install(authority_path, reclaimable, 0o644)

            lock = ProfileLock(profile_dir, authority_path)
            with self.assertRaises(ProtocolError) as caught:
                lock.acquire()

            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertEqual(reclaimable, authority_path.read_bytes())
            self.assertEqual(record_identity, _identity(authority_path))
            self.assertEqual(0o644, stat.S_IMODE(authority_path.lstat().st_mode))

    def test_symlink_record_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            profile_dir, authority_path = _workspace(root)
            dead_pid = _reaped_child_pid()
            target = root / "record-copy.json"
            reclaimable = _payload(
                str(profile_dir.resolve()),
                socket.gethostname(),
                dead_pid,
                "unused-start",
            )
            target_identity = _install(target, reclaimable, 0o600)
            authority_path.symlink_to(target)

            lock = ProfileLock(profile_dir, authority_path)
            with self.assertRaises(ProtocolError) as caught:
                lock.acquire()

            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertTrue(authority_path.is_symlink())
            self.assertEqual(str(target), os.readlink(authority_path))
            self.assertEqual(reclaimable, target.read_bytes())
            self.assertEqual(target_identity, _identity(target))

    def test_acquire_race_preserves_the_replacement_and_fails_closed(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            profile_dir, authority_path = _workspace(root)
            dead_pid = _reaped_child_pid()
            stale = _payload(
                str(profile_dir.resolve()),
                socket.gethostname(),
                dead_pid,
                "unused-start",
            )
            _install(authority_path, stale, 0o600)
            replacement = b"not the authority record"
            replacement_file = root / "replacement.json"
            replacement_identity = _install(replacement_file, replacement, 0o600)

            swapped: list[bool] = []

            def win_race(pid: int, expected_start: str) -> bool:
                if not swapped:
                    os.replace(replacement_file, authority_path)
                    swapped.append(True)
                return False

            lock = ProfileLock(profile_dir, authority_path)
            with (
                mock.patch.object(profile_lock, "_record_process_is_live", win_race),
                self.assertRaises(ProtocolError) as caught,
            ):
                lock.acquire()

            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertEqual([True], swapped)
            self.assertEqual(replacement, authority_path.read_bytes())
            self.assertEqual(replacement_identity, _identity(authority_path))

    def test_release_race_preserves_the_replacement(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            profile_dir, authority_path = _workspace(root)
            lock = ProfileLock(profile_dir, authority_path)
            lock.acquire()
            self.assertEqual(os.getpid(), json.loads(authority_path.read_text())["pid"])

            dead_pid = _reaped_child_pid()
            replacement = _payload(
                str(profile_dir.resolve()),
                socket.gethostname(),
                dead_pid,
                "unused-start",
            )
            replacement_file = root / "replacement.json"
            replacement_identity = _install(replacement_file, replacement, 0o600)
            os.replace(replacement_file, authority_path)

            lock.release()

            self.assertEqual(replacement, authority_path.read_bytes())
            self.assertEqual(replacement_identity, _identity(authority_path))
            self.assertEqual(0o600, stat.S_IMODE(authority_path.lstat().st_mode))

            successor = ProfileLock(profile_dir, authority_path)
            successor.acquire()
            self.assertEqual(os.getpid(), json.loads(authority_path.read_text())["pid"])
            successor.release()
            self.assertFalse(authority_path.exists())

    def test_claim_holds_the_authority_without_the_native_lock_that_acquire_demands(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            profile_dir, authority_path = _workspace(root)
            with mock.patch.object(
                profile_lock, "_native_lock_is_safe", return_value=False
            ):
                claimed = ProfileLock(profile_dir, authority_path)
                claimed.claim()
                held_after_claim = claimed.held
                with self.assertRaises(ProtocolError) as caught:
                    claimed.assert_native_lock_safe()
                claimed.release()

                refused = ProfileLock(profile_dir, authority_path)
                with self.assertRaises(ProtocolError):
                    refused.acquire()

            self.assertTrue(held_after_claim)
            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertFalse(authority_path.exists())
            self.assertFalse(refused.held)

    def test_held_follows_the_authority_record_this_lock_created(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            profile_dir, authority_path = _workspace(root)
            lock = ProfileLock(profile_dir, authority_path)
            before = lock.held
            lock.acquire()
            held = lock.held
            replacement = root / "replacement.json"
            _install(replacement, b"{}", 0o600)
            os.replace(replacement, authority_path)
            replaced = lock.held
            lock.release()

            self.assertFalse(before)
            self.assertTrue(held)
            self.assertFalse(replaced)
            self.assertFalse(lock.held)


class ProcessStartLocaleTests(unittest.TestCase):
    def test_a_process_start_reads_the_same_under_a_french_locale(self) -> None:
        child = subprocess.Popen(
            [sys.executable, "-c", "import sys; sys.stdin.read()"],
            stdin=subprocess.PIPE,
        )
        try:
            with mock.patch.dict(os.environ, _PORTABLE_LOCALE):
                portable = profile_lock._process_start(child.pid)
            with mock.patch.dict(os.environ, _FRENCH_LOCALE):
                french = profile_lock._process_start(child.pid)
        finally:
            child.kill()
            child.wait(HANG_GUARD_SECONDS)
            assert child.stdin is not None
            child.stdin.close()

        self.assertIsNotNone(portable)
        self.assertEqual(portable, french)

    def test_a_live_record_written_under_one_locale_is_honoured_under_the_other(
        self,
    ) -> None:
        for holder_locale, claimant_locale in (
            (_PORTABLE_LOCALE, _FRENCH_LOCALE),
            (_FRENCH_LOCALE, _PORTABLE_LOCALE),
        ):
            with (
                self.subTest(holder=holder_locale["LANG"]),
                tempfile.TemporaryDirectory() as directory,
            ):
                profile_dir, authority_path = _workspace(Path(directory))
                holder = _spawn_holder(profile_dir, authority_path, holder_locale)
                try:
                    record = authority_path.read_bytes()

                    with (
                        mock.patch.dict(os.environ, claimant_locale),
                        self.assertRaises(ProtocolError) as caught,
                    ):
                        ProfileLock(profile_dir, authority_path).acquire()

                    self.assertEqual(PROFILE_IN_USE, caught.exception.code)
                    self.assertEqual(record, authority_path.read_bytes())
                finally:
                    holder.kill()
                    holder.wait(HANG_GUARD_SECONDS)
                    assert holder.stdin is not None
                    holder.stdin.close()
                    assert holder.stdout is not None
                    holder.stdout.close()


class NativeLockTests(unittest.TestCase):
    def test_a_profile_whose_parent_lock_another_process_holds_is_in_use(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            profile_dir, authority_path = _workspace(Path(directory))
            holder = subprocess.Popen(
                [
                    sys.executable,
                    "-c",
                    _PARENT_LOCK_HOLDER_SCRIPT,
                    str(profile_dir / ".parentlock"),
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                text=True,
            )
            try:
                assert holder.stdout is not None
                self.assertEqual("ready\n", holder.stdout.readline())
                lock = ProfileLock(profile_dir, authority_path)
                with self.assertRaises(ProtocolError) as caught:
                    lock.acquire()
            finally:
                holder.communicate("", timeout=HANG_GUARD_SECONDS)

            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertFalse(lock.held)
            self.assertFalse(authority_path.exists())


if __name__ == "__main__":
    unittest.main()
