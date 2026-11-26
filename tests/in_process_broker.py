from __future__ import annotations

from collections.abc import Callable
from datetime import datetime

from betake.broker import Broker
from betake.journal import SQLiteJournal
from betake.registry import CHALLENGE_WAIT_SECONDS
from tests.broker_test_support import RunningBroker
from tests.live_engines import release_driver
from tests.live_support import BROWSER_TIMEOUT_SECONDS, LiveHarness


class LiveBroker(Broker):
    async def close(self) -> None:
        try:
            await super().close()
        finally:
            await release_driver(self._driver)


class InProcessLiveHarness(LiveHarness):
    in_process_driver = False
    journaled = False
    wall_clock: Callable[[], datetime] | None = None
    challenge_wait_seconds: float | None = None

    def setUp(self) -> None:
        super().setUp()
        self.profile_dir = self.root / "profile"

    def start_browser(self) -> None:
        RunningBroker.of(self.in_process).launch_browser(BROWSER_TIMEOUT_SECONDS)

    def stop_browser(self) -> None:
        RunningBroker.of(self.in_process).stop_browser(BROWSER_TIMEOUT_SECONDS)

    def in_process_broker(self) -> Broker:
        driver = self.engine.browsing(
            self.browsing_settings(), in_process=self.in_process_driver
        )
        self.in_process = LiveBroker(
            self.socket_path,
            driver=driver,
            journal_factory=(
                (lambda: SQLiteJournal.open(self.root / "journal"))
                if self.journaled
                else None
            ),
            wall_clock=self.wall_clock,
            challenge_wait_seconds=(
                CHALLENGE_WAIT_SECONDS
                if self.challenge_wait_seconds is None
                else self.challenge_wait_seconds
            ),
            serve_view_on_loopback=True,
        )
        return self.in_process
