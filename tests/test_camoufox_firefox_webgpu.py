from __future__ import annotations

import asyncio
import ctypes
import unittest
from typing import Final

from live_web.browser_processes import PsProcessTable
from tests.firefox_build_support import LAUNCH_TIMEOUT_SECONDS, FixtureServer
from tests.firefox_live_support import FIREFOX_ENGINES, FirefoxCase
from tests.firefox_webgpu import STOCK_WINDOWED_ADAPTER, WEBGPU_PAGE, WEBGPU_REPORT
from tests.live_engines import engine_specific

CAMOUFOX_DISABLES_WEBGPU: Final = (
    "tests.test_device_identity.DeviceIdentityTests"
    ".test_webgpu_is_disabled_for_every_launch"
)
GPU_PROCESS_TYPE: Final = "gpu"
GPU_PROCESS_WAIT_SECONDS: Final = 10.0
GPU_PROCESS_POLL_SECONDS: Final = 0.2
SANDBOXED: Final = 1
UNSANDBOXED: Final = 0


def sandbox_state(pid: int) -> int:
    system = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True)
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


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_DISABLES_WEBGPU)
class HeadlessWebGpuTests(FirefoxCase):
    maxDiff = None

    async def test_headless_webgpu_answers_as_stock_windowed_firefox(self) -> None:
        driver = await self.started()
        with FixtureServer() as site:
            await driver.create_tab(f"{site.base_url}/{WEBGPU_PAGE}")
            report = await asyncio.to_thread(
                site.wait_for, WEBGPU_REPORT, LAUNCH_TIMEOUT_SECONDS
            )

        self.assertEqual(STOCK_WINDOWED_ADAPTER, report)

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
