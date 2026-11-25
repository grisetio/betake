from __future__ import annotations

import asyncio
import ctypes
import unittest
from typing import Final

from betake.browser_processes import PsProcessTable
from tests.firefox_build_support import LAUNCH_TIMEOUT_SECONDS, FixtureServer
from tests.firefox_live_support import FirefoxCase
from tests.firefox_webgpu import STOCK_WINDOWED_ADAPTER, WEBGPU_PAGE, WEBGPU_REPORT
from tests.live_engines import (
    Platform,
    engine_neutral,
    platform_specific,
    quarantined,
    serial_live,
)

GPU_PROCESS_TYPE: Final = "gpu"
GPU_PROCESS_WAIT_SECONDS: Final = 10.0
GPU_PROCESS_POLL_SECONDS: Final = 0.2
SANDBOXED: Final = 1
UNSANDBOXED: Final = 0
LIBSYSTEM: Final = "/usr/lib/libSystem.B.dylib"


def sandbox_state(pid: int) -> int:
    system = ctypes.CDLL(LIBSYSTEM, use_errno=True)
    system.sandbox_check.argtypes = (ctypes.c_int, ctypes.c_char_p, ctypes.c_int)
    system.sandbox_check.restype = ctypes.c_int
    return int(system.sandbox_check(pid, None, 0))


def gpu_processes(browser_pid: int) -> list[int]:
    return [
        record.pid
        for record in PsProcessTable().snapshot()
        if record.parent_pid == browser_pid
        and record.command.split()[-1] == GPU_PROCESS_TYPE
    ]


@serial_live("probes host GPU adapter and GPU process sandbox")
@engine_neutral
class HeadlessWebGpuTests(FirefoxCase):
    maxDiff = None

    @quarantined(577, Platform.LINUX)
    async def test_headless_webgpu_answers_as_stock_windowed_firefox(self) -> None:
        driver = await self.started()
        with FixtureServer() as site:
            await driver.create_tab(f"{site.base_url}/{WEBGPU_PAGE}")
            report = await asyncio.to_thread(
                site.wait_for, WEBGPU_REPORT, LAUNCH_TIMEOUT_SECONDS
            )

        self.assertEqual(STOCK_WINDOWED_ADAPTER, report)

    @platform_specific(Platform.DARWIN, needs=LIBSYSTEM)
    async def test_the_gpu_process_runs_sandboxed(self) -> None:
        driver = await self.started()
        browser_pid = driver.browser_pid
        assert browser_pid is not None
        gpu = await self.gpu_process(browser_pid)

        self.assertEqual(UNSANDBOXED, sandbox_state(browser_pid))
        self.assertEqual(SANDBOXED, sandbox_state(gpu))

    async def gpu_process(self, browser_pid: int) -> int:
        deadline = asyncio.get_running_loop().time() + GPU_PROCESS_WAIT_SECONDS
        while asyncio.get_running_loop().time() < deadline:
            found = await asyncio.to_thread(gpu_processes, browser_pid)
            if found:
                self.assertEqual(1, len(found))
                return found[0]
            await asyncio.sleep(GPU_PROCESS_POLL_SECONDS)
        raise AssertionError("the browser started no GPU process")


if __name__ == "__main__":
    unittest.main()
