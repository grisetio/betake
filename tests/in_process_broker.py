from __future__ import annotations

from collections.abc import Callable
from datetime import datetime

from betake.broker import Broker
from betake.journal import SQLiteJournal
from betake.registry import CHALLENGE_WAIT_SECONDS, SEARCH_ENGINES, SearchEngine
from betake.security_hold import SecurityHold
from tests.broker_test_support import RunningBroker
from tests.live_support import BROWSER_TIMEOUT_SECONDS, LiveHarness


class InProcessLiveHarness(LiveHarness):
    journaled = False
    wall_clock: Callable[[], datetime] | None = None
    challenge_wait_seconds: float | None = None
    search_engines: tuple[SearchEngine, ...] | None = None

    def setUp(self) -> None:
        super().setUp()
        self.profile_dir = self.root / "profile"

    def start_browser(self) -> None:
        RunningBroker.of(self.in_process).launch_browser(BROWSER_TIMEOUT_SECONDS)

    def stop_browser(self) -> None:
        RunningBroker.of(self.in_process).stop_browser(BROWSER_TIMEOUT_SECONDS)

    def in_process_broker(self) -> Broker:
        driver = self.engine.browsing(self.browsing_settings())
        self.in_process = Broker(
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
            search_engines=(
                SEARCH_ENGINES if self.search_engines is None else self.search_engines
            ),
            security_hold=self.security_hold(),
            serve_view_on_loopback=True,
        )
        return self.in_process

    def security_hold(self) -> SecurityHold | None:
        return None
