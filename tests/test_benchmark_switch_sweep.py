from __future__ import annotations

import os
import socket
import tempfile
import unittest
from pathlib import Path

from benchmark.switch.sweep import STALE_ROOT_AGE_SECONDS, sweep_stale_roots

NOW = 2_000_000_000.0


def root(directory: Path, name: str, age: float) -> Path:
    path = directory / name
    (path / "data").mkdir(parents=True)
    os.utime(path, (NOW - age, NOW - age))
    return path


class SweepTests(unittest.TestCase):
    def test_removes_only_old_unused_benchmark_roots(self) -> None:
        with tempfile.TemporaryDirectory(dir="/tmp") as directory:
            base = Path(directory)
            old = STALE_ROOT_AGE_SECONDS + 60
            stale = root(base, "lwb-stale", old)
            fresh = root(base, "lwb-fresh", 60)
            running = root(base, "lwb-running", old)
            listening = root(base, "lwb-listening", old)
            other = root(base, "other-old", old)
            server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            self.addCleanup(server.close)
            server.bind(str(listening / "b.sock"))
            server.listen()
            os.utime(listening, (NOW - old, NOW - old))
            dead = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            dead.bind(str(stale / "data" / "b.sock"))
            dead.close()
            os.utime(stale, (NOW - old, NOW - old))

            swept = sweep_stale_roots(
                base,
                lambda: NOW,
                lambda: [f"/usr/bin/broker --root {running}/data"],
            )

            self.assertEqual([stale], swept)
            self.assertFalse(stale.exists())
            for kept in (fresh, running, listening, other):
                self.assertTrue(kept.exists(), kept.name)


if __name__ == "__main__":
    unittest.main()
