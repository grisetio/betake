from __future__ import annotations

import sys
import unittest
from collections import deque
from collections.abc import Callable
from typing import Any

from betake.adapter.proxy import AdapterLink, AdapterProxy, AdapterReceiver
from betake.adapter.server import AdapterServer, EngineDescription
from betake.broker import Broker
from betake.driver import SemanticDriver
from betake.observation import ObservationEngine

LOOPBACK_ENGINE = EngineDescription("loopback", "0")


type Serve = Callable[[Callable[[bytes], None]], AdapterServer]


class LoopbackLink:
    def __init__(self, serve: Serve, receiver: AdapterReceiver) -> None:
        self.server = serve(self._to_broker)
        self._receiver = receiver
        self._to_adapter: deque[bytes] = deque()
        self._from_adapter: deque[bytes] = deque()
        self._pumping = False
        self.closed = False

    def write(self, data: bytes) -> None:
        if not self.closed:
            self._to_adapter.append(data)
            self._pump()

    def flush(self) -> None:
        if not self.closed:
            self.server.drain()
            self._pump()

    async def close(self) -> None:
        if self.closed:
            return
        self.closed = True
        await self.server.ended()
        self._receiver.lost()

    def crash(self) -> None:
        self.closed = True
        self._receiver.lost()

    def _to_broker(self, data: bytes) -> None:
        if not self.closed:
            self._from_adapter.append(data)
            self._pump()

    def _pump(self) -> None:
        if self._pumping:
            return
        self._pumping = True
        try:
            while not self.closed and (self._to_adapter or self._from_adapter):
                if self._to_adapter:
                    self.server.feed(self._to_adapter.popleft())
                else:
                    self._receiver.received(self._from_adapter.popleft())
        finally:
            self._pumping = False


class Loopback:
    def __init__(self, serve: Serve) -> None:
        self.serve = serve
        self.links: list[LoopbackLink] = []

    async def __call__(self, receiver: AdapterReceiver) -> AdapterLink:
        link = LoopbackLink(self.serve, receiver)
        self.links.append(link)
        return link


def serving(driver: SemanticDriver) -> Serve:
    return lambda write: AdapterServer(driver, write, LOOPBACK_ENGINE)


def loopback_proxy(driver: SemanticDriver, **options: Any) -> AdapterProxy:
    return AdapterProxy(Loopback(serving(driver)), **options)


def broker_through_loopback() -> Callable[[], None]:
    broker_init = Broker.__init__
    observations_init = ObservationEngine.__init__
    proxies: dict[int, tuple[object, AdapterProxy]] = {}

    def proxied(driver: Any) -> Any:
        if isinstance(driver, AdapterProxy) or not hasattr(driver, "start"):
            return driver
        if id(driver) not in proxies:
            proxies[id(driver)] = (driver, loopback_proxy(driver))
        return proxies[id(driver)][1]

    def init(self: Broker, *args: Any, driver: SemanticDriver, **kwargs: Any) -> None:
        broker_init(self, *args, driver=proxied(driver), **kwargs)

    def observe(self: ObservationEngine, adapter: Any, **kwargs: Any) -> None:
        observations_init(self, proxied(adapter), **kwargs)

    Broker.__init__ = init
    ObservationEngine.__init__ = observe

    def restore() -> None:
        Broker.__init__ = broker_init
        ObservationEngine.__init__ = observations_init
        proxies.clear()

    return restore


def main(arguments: list[str]) -> int:
    restore = broker_through_loopback()
    try:
        names = arguments or ["tests"]
        loader = unittest.TestLoader()
        suite = unittest.TestSuite(
            loader.discover("tests", pattern="test_*.py")
            if name == "tests"
            else loader.loadTestsFromName(name)
            for name in names
        )
        result = unittest.TextTestRunner(buffer=True, verbosity=1).run(suite)
        return 0 if result.wasSuccessful() else 1
    finally:
        restore()


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
