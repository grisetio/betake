from __future__ import annotations

import asyncio
import tempfile
import unittest
from collections.abc import Awaitable, Callable
from pathlib import Path

from live_web import camoufox_driver
from live_web.camoufox_driver import CamoufoxDriver, CamoufoxDriverConfig
from live_web.deadlines import (
    UNBOUND_ENGINE_TIMEOUT_MS,
    Deadline,
    DeadlineExpired,
    engine_deadline,
)
from live_web.diagnostics import DiagnosticStage, SanitizedCause
from live_web.driver import (
    DriverFailureError,
    HistoryDirection,
    LoadState,
    NavigationFailureReason,
)
from live_web.protocol import ProtocolError
from tests.playwright_fakes import (
    PlaywrightError,
    PlaywrightTargetClosedError,
    PlaywrightTimeoutError,
)
from tests.test_camoufox_driver import (
    FakePage,
    FakeTransport,
    make_browser_dir,
    seed_identity,
)


class _SettableClock:
    def __init__(self) -> None:
        self.now = 0.0

    def time(self) -> float:
        return self.now

    async def sleep_until(self, deadline: float) -> None:
        await asyncio.Event().wait()


def _driver(root: Path, transport: FakeTransport) -> CamoufoxDriver:
    seed_identity(root)
    return CamoufoxDriver(
        CamoufoxDriverConfig(
            profile_dir=root / "profile",
            browser_dir=make_browser_dir(root),
            identity_path=root / "state" / "identity.json",
            profile_authority_path=root / "runtime" / "profile-authority.json",
        ),
        transport=transport,
    )


NAVIGATION_CASES = (
    ("NS_ERROR_UNKNOWN_HOST", NavigationFailureReason.NAME_NOT_RESOLVED),
    ("NS_ERROR_CONNECTION_REFUSED", NavigationFailureReason.CONNECTION_REFUSED),
    ("NS_ERROR_NET_RESET", NavigationFailureReason.CONNECTION_RESET),
    ("NS_ERROR_NET_TIMEOUT", NavigationFailureReason.CONNECTION_TIMED_OUT),
    ("SSL_ERROR_BAD_CERT_DOMAIN", NavigationFailureReason.TLS_FAILED),
    ("NS_ERROR_REDIRECT_LOOP", NavigationFailureReason.REDIRECT_LOOP),
    ("NS_BINDING_ABORTED", NavigationFailureReason.ABORTED),
    ("Download is starting", NavigationFailureReason.DOWNLOAD_STARTED),
    ("NS_ERROR_NET_SOMETHING_NEW", NavigationFailureReason.CONNECTION_FAILED),
    ("something unrecognised", NavigationFailureReason.FAILED),
)


class NavigationClassificationTests(unittest.IsolatedAsyncioTestCase):
    async def started(
        self, root: Path
    ) -> tuple[CamoufoxDriver, FakeTransport, str, FakePage]:
        transport = FakeTransport()
        driver = _driver(root, transport)
        await driver.start()
        tab = await driver.create_tab()
        page = transport.context.pages[-1]  # type: ignore[union-attr]
        return driver, transport, tab.tab_id, page

    def navigations(
        self, driver: CamoufoxDriver, tab_id: str
    ) -> dict[str, Callable[[], Awaitable[object]]]:
        return {
            "navigate": lambda: driver.navigate(
                tab_id,
                "https://example.test/",
                wait_until=LoadState.DOM_CONTENT_LOADED,
            ),
            "back": lambda: driver.traverse_history(
                tab_id,
                HistoryDirection.BACK,
                wait_until=LoadState.DOM_CONTENT_LOADED,
            ),
            "forward": lambda: driver.traverse_history(
                tab_id,
                HistoryDirection.FORWARD,
                wait_until=LoadState.DOM_CONTENT_LOADED,
            ),
            "reload": lambda: driver.reload(
                tab_id, wait_until=LoadState.DOM_CONTENT_LOADED
            ),
        }

    async def test_engine_navigation_errors_become_sanitized_navigation_failures(
        self,
    ) -> None:
        for engine_text, reason in NAVIGATION_CASES:
            with tempfile.TemporaryDirectory() as directory:
                driver, _, tab_id, page = await self.started(Path(directory))
                page.navigation_failure = PlaywrightError(
                    f"page.goto: {engine_text} at https://secret.example/token"
                )
                for name, call in self.navigations(driver, tab_id).items():
                    with self.subTest(engine_text=engine_text, operation=name):
                        with self.assertRaises(DriverFailureError) as caught:
                            await call()
                        self.assertEqual("navigation_failed", caught.exception.code)
                        self.assertEqual(
                            f"navigation failed: {reason.value}",
                            caught.exception.detail,
                        )
                        self.assertIs(
                            DiagnosticStage.NAVIGATION, caught.exception.stage
                        )
                        self.assertIs(
                            SanitizedCause.NAVIGATION_FAILURE, caught.exception.cause
                        )
                        self.assertNotIn("secret", str(caught.exception))

    async def test_navigation_failure_leaves_the_tab_usable(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, _, tab_id, page = await self.started(Path(directory))
            page.navigation_failure = PlaywrightError("NS_ERROR_CONNECTION_REFUSED")
            with self.assertRaises(DriverFailureError):
                await self.navigations(driver, tab_id)["navigate"]()
            page.navigation_failure = None

            tab = await self.navigations(driver, tab_id)["navigate"]()

            self.assertEqual(tab_id, tab.tab_id)

    async def test_create_tab_with_unreachable_url_forgets_only_the_new_tab(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, transport, tab_id, _ = await self.started(Path(directory))
            created = transport.context.new_page  # type: ignore[union-attr]

            async def failing_new_page() -> FakePage:
                page = await created()
                page.navigation_failure = PlaywrightError("NS_ERROR_UNKNOWN_HOST")
                return page

            transport.context.new_page = failing_new_page  # type: ignore[union-attr,method-assign]

            with self.assertRaises(DriverFailureError) as caught:
                await driver.create_tab("http://nowhere.invalid/")

            self.assertEqual("navigation_failed", caught.exception.code)
            self.assertEqual(
                tab_id,
                (
                    await driver.navigate(
                        tab_id,
                        "https://example.test/",
                        wait_until=LoadState.DOM_CONTENT_LOADED,
                    )
                ).tab_id,
            )

    async def test_engine_timeout_is_a_deadline_expiry_not_a_crash(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, _, tab_id, page = await self.started(Path(directory))
            page.navigation_failure = PlaywrightTimeoutError("Timeout 1000ms exceeded")
            for name, call in self.navigations(driver, tab_id).items():
                with self.subTest(operation=name), self.assertRaises(DeadlineExpired):
                    await call()

    async def test_transport_loss_remains_browser_crashed(self) -> None:
        for failure in (
            PlaywrightTargetClosedError(
                "Target page, context or browser has been closed"
            ),
            RuntimeError("juggler pipe closed unexpectedly"),
        ):
            with tempfile.TemporaryDirectory() as directory:
                driver, transport, tab_id, page = await self.started(Path(directory))
                page.navigation_failure = failure
                transport.context.emit_close()  # type: ignore[union-attr]
                for name, call in self.navigations(driver, tab_id).items():
                    with (
                        self.subTest(failure=type(failure).__name__, operation=name),
                        self.assertRaises(ProtocolError) as caught,
                    ):
                        await call()
                    self.assertEqual("browser_crashed", caught.exception.code)

    async def test_navigation_on_a_page_closed_by_the_page_is_not_found(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, _, _, page = await self.started(Path(directory))
            page.navigation_failure = PlaywrightTargetClosedError("Target closed")
            page.closed = True
            with self.assertRaises(ProtocolError) as caught:
                await driver._goto(page, "https://example.test/")
            self.assertEqual("not_found", caught.exception.code)

    async def test_title_failures_are_classified_without_blanket_crash(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, _, tab_id, page = await self.started(Path(directory))

            page.title_failure = PlaywrightTimeoutError("Timeout")
            with self.assertRaises(DeadlineExpired):
                await driver.get_title(tab_id)

            page.title_failure = PlaywrightTargetClosedError("Target closed")
            page.closed = True
            with self.assertRaises(ProtocolError) as caught:
                await driver.get_title(tab_id)
            self.assertEqual("not_found", caught.exception.code)

    async def test_describe_reports_a_tab_closed_during_navigation_as_not_found(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, _, tab_id, page = await self.started(Path(directory))
            page.closed = True
            with self.assertRaises(ProtocolError) as caught:
                await driver._describe(tab_id, page)
            self.assertEqual("not_found", caught.exception.code)


class EngineDeadlineBindingTests(unittest.IsolatedAsyncioTestCase):
    async def test_engine_calls_use_the_remaining_request_deadline(self) -> None:
        clock = _SettableClock()
        with tempfile.TemporaryDirectory() as directory:
            transport = FakeTransport()
            driver = _driver(Path(directory), transport)
            await driver.start()
            tab = await driver.create_tab()
            page = transport.context.pages[-1]  # type: ignore[union-attr]
            deadline = Deadline(clock, 4_000)
            clock.now = 1.5

            with engine_deadline(deadline):
                await driver.navigate(
                    tab.tab_id,
                    "https://example.test/",
                    wait_until=LoadState.DOM_CONTENT_LOADED,
                )
                await driver.traverse_history(
                    tab.tab_id,
                    HistoryDirection.BACK,
                    wait_until=LoadState.DOM_CONTENT_LOADED,
                )
                await driver.reload(tab.tab_id, wait_until=LoadState.DOM_CONTENT_LOADED)

            self.assertEqual(
                {"goto": 2_500, "go_back": 2_500, "reload": 2_500},
                {key: page.timeouts[key] for key in ("goto", "go_back", "reload")},
            )

    async def test_unbound_requests_use_the_bounded_engine_default(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            transport = FakeTransport()
            driver = _driver(Path(directory), transport)
            await driver.start()
            tab = await driver.create_tab()
            page = transport.context.pages[-1]  # type: ignore[union-attr]

            await driver.navigate(
                tab.tab_id,
                "https://example.test/",
                wait_until=LoadState.DOM_CONTENT_LOADED,
            )

            self.assertEqual(UNBOUND_ENGINE_TIMEOUT_MS, page.timeouts["goto"])

    async def test_an_expired_deadline_still_yields_a_positive_engine_timeout(
        self,
    ) -> None:
        clock = _SettableClock()
        deadline = Deadline(clock, 1_000)
        clock.now = 9.0

        with engine_deadline(deadline):
            self.assertEqual(1, camoufox_driver.engine_timeout_ms())
            self.assertEqual(1, camoufox_driver.engine_timeout_ms(500))

    async def test_ceilings_never_exceed_the_remaining_deadline(self) -> None:
        clock = _SettableClock()
        deadline = Deadline(clock, 10_000)
        clock.now = 9.0

        with engine_deadline(deadline):
            self.assertEqual(1_000, camoufox_driver.engine_timeout_ms(5_000))
            self.assertEqual(300, camoufox_driver.engine_timeout_ms(300))

    async def test_a_paused_deadline_does_not_consume_engine_time(self) -> None:
        clock = _SettableClock()
        deadline = Deadline(clock, 10_000)
        clock.now = 2.0
        deadline.pause()
        clock.now = 30.0

        with engine_deadline(deadline):
            self.assertEqual(8_000, camoufox_driver.engine_timeout_ms())


class DriverHealthTests(unittest.IsolatedAsyncioTestCase):
    async def test_health_probe_round_trips_to_the_browser_without_reading_state(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            transport = FakeTransport()
            driver = _driver(Path(directory), transport)
            await driver.start()

            await driver.check_health()

            self.assertEqual(["about:blank"], transport.context.cookies_calls)  # type: ignore[union-attr]

    async def test_health_probe_fails_when_the_browser_round_trip_fails(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            transport = FakeTransport()
            driver = _driver(Path(directory), transport)
            await driver.start()
            transport.context.cookies_failure = PlaywrightTargetClosedError("closed")  # type: ignore[union-attr]

            with self.assertRaises(ProtocolError) as caught:
                await driver.check_health()

            self.assertEqual("browser_crashed", caught.exception.code)

    async def test_health_probe_fails_after_the_context_closes(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            transport = FakeTransport()
            driver = _driver(Path(directory), transport)
            await driver.start()
            transport.context.emit_close()  # type: ignore[union-attr]

            with self.assertRaises(ProtocolError) as caught:
                await driver.check_health()

            self.assertEqual("browser_crashed", caught.exception.code)
            self.assertEqual([], transport.context.cookies_calls)  # type: ignore[union-attr]

    async def test_health_probe_fails_when_not_started(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver = _driver(Path(directory), FakeTransport())

            with self.assertRaises(ProtocolError) as caught:
                await driver.check_health()

            self.assertEqual("browser_crashed", caught.exception.code)

    async def test_restart_clears_a_previous_context_loss(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            transport = FakeTransport()
            driver = _driver(Path(directory), transport)
            await driver.start()
            transport.context.emit_close()  # type: ignore[union-attr]
            await driver.recover()

            await driver.check_health()


if __name__ == "__main__":
    unittest.main()
