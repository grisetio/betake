from __future__ import annotations

import asyncio
import socket
import socketserver
import tempfile
import threading
import time
import unittest
from collections.abc import AsyncIterator, Iterator
from contextlib import asynccontextmanager, contextmanager
from pathlib import Path
from typing import cast

from benchmark.switch.broker_filter import (
    LOOPBACK_OPERATIONS,
    LOOPBACK_SITE,
    NEVER_FORWARDED,
    READ_ONLY_OPERATIONS,
    BrokerFilter,
    FilterPolicy,
    loopback_policy,
    site_policy,
)
from benchmark.switch.broker_main import SiteLock
from live_web.broker import Broker
from live_web.journal import JournalEvent, PageLoadEvent
from live_web.protocol import FrameDecoder, ProtocolError, encode_frame
from live_web.protocol.errors import SITE_BLOCKED, UNSUPPORTED_OPERATION
from live_web.registry import REGISTRY

SITE = "shop.example"
PAGE = "https://www.shop.example/item"
WELCOME = {
    "type": "welcome",
    "protocol": {"major": 1, "minor": 0},
    "broker_instance_id": "fake",
    "principal": "agent",
    "session": {"id": "default"},
}


class _FakeBroker(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True
    seen: list[str]
    active: int
    overlap: bool
    lock: threading.Lock


class _Answer(socketserver.BaseRequestHandler):
    def handle(self) -> None:
        server = cast("_FakeBroker", self.server)
        decoder = FrameDecoder()
        connection: socket.socket = self.request
        messages: list[dict[str, object]] = []
        while len(messages) < 2:
            data = connection.recv(65536)
            if not data:
                return
            messages += decoder.feed(data)
            if len(messages) == 1:
                connection.sendall(encode_frame(WELCOME))
        request = messages[1]
        with server.lock:
            server.active += 1
            server.overlap = server.overlap or server.active > 1
            server.seen.append(str(request["operation"]))
        connection.sendall(
            encode_frame({"type": "accepted", "request_id": request["request_id"]})
        )
        time.sleep(0.1)
        with server.lock:
            server.active -= 1
        connection.sendall(
            encode_frame(
                {
                    "type": "result",
                    "request_id": request["request_id"],
                    "status": "succeeded",
                    "result": {"tabs": [], "count": 0, "limit": 8},
                }
            )
        )


@contextmanager
def fake_broker(path: Path) -> Iterator[_FakeBroker]:
    server = _FakeBroker(str(path), _Answer)
    server.seen, server.active, server.overlap = [], 0, False
    server.lock = threading.Lock()
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield server
    finally:
        server.shutdown()
        server.server_close()


def command(
    socket_path: Path, operation: str, arguments: dict[str, object]
) -> list[dict[str, object]]:
    decoder = FrameDecoder()
    replies: list[dict[str, object]] = []
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(10)
        client.connect(str(socket_path))
        client.sendall(encode_frame({"type": "hello", "role": "command"}))
        while not replies:
            replies += decoder.feed(client.recv(65536))
        if replies[0].get("type") != "welcome":
            return replies
        client.sendall(
            encode_frame(
                {
                    "type": "request",
                    "request_id": "r",
                    "operation": operation,
                    "arguments": arguments,
                }
            )
        )
        while replies[-1].get("type") not in {"result", "error"}:
            data = client.recv(65536)
            if not data:
                break
            replies += decoder.feed(data)
    return replies


@contextmanager
def filtered(policy: FilterPolicy) -> Iterator[tuple[BrokerFilter, _FakeBroker]]:
    with tempfile.TemporaryDirectory(prefix="lw381-filter-") as directory:
        root = Path(directory)
        with (
            fake_broker(root / "broker.sock") as broker,
            BrokerFilter(root / "filter.sock", root / "broker.sock", policy) as gate,
        ):
            yield gate, broker


def error_code(replies: list[dict[str, object]]) -> object:
    error = replies[-1].get("error")
    return error.get("code") if isinstance(error, dict) else None


class PolicyTests(unittest.TestCase):
    def test_public_tasks_get_only_reading_and_their_own_site(self) -> None:
        self.assertLessEqual(
            READ_ONLY_OPERATIONS, {item.operation for item in REGISTRY}
        )
        self.assertFalse(READ_ONLY_OPERATIONS & NEVER_FORWARDED)
        for operation in ("web.fetch", "web.search", "tab.handoff", "page.upload"):
            self.assertNotIn(operation, READ_ONLY_OPERATIONS)
        self.assertNotIn("web.search", LOOPBACK_OPERATIONS)
        self.assertNotIn("tab.handoff", LOOPBACK_OPERATIONS)
        policy = site_policy(SITE, 2)
        self.assertIsNone(policy.refusal("page.open", {"url": PAGE}, 0))
        self.assertIsNone(policy.refusal("tab.new", {}, 2))
        refused = [
            policy.refusal("page.open", {"url": "https://elsewhere.example/"}, 0),
            policy.refusal("page.open", {"url": "file:///etc/hosts"}, 0),
            policy.refusal("page.open", {"url": 7}, 0),
            policy.refusal("tab.new", {"url": "https://elsewhere.example/"}, 0),
            policy.refusal("page.open", {"url": PAGE}, 2),
            policy.refusal("page.back", {}, 2),
        ]
        self.assertEqual(
            [SITE_BLOCKED] * 6, [None if item is None else item[0] for item in refused]
        )
        for operation in (
            "web.fetch",
            "web.search",
            "tab.handoff",
            "diagnostics.capture.start",
        ):
            refusal = policy.refusal(operation, {"urls": [PAGE]}, 0)
            self.assertEqual(
                UNSUPPORTED_OPERATION, None if refusal is None else refusal[0]
            )

    def test_loopback_trials_stay_on_loopback(self) -> None:
        policy = loopback_policy()
        self.assertIsNone(
            policy.refusal("page.open", {"url": "http://127.0.0.1:8080/"}, 50)
        )
        self.assertIsNotNone(policy.refusal("page.open", {"url": PAGE}, 0))
        self.assertIsNotNone(
            policy.refusal("web.fetch", {"urls": ["http://127.0.0.1/", PAGE]}, 0)
        )
        self.assertIsNotNone(policy.refusal("web.search", {"query": "x"}, 0))


class FilterTests(unittest.TestCase):
    def test_forwards_allowed_commands_and_refuses_the_rest_before_the_broker(
        self,
    ) -> None:
        with filtered(site_policy(SITE, 1)) as (gate, broker):
            opened = command(gate.listen, "page.open", {"url": PAGE})
            read = command(gate.listen, "page.read", {})
            again = command(gate.listen, "page.open", {"url": PAGE})
            elsewhere = command(
                gate.listen, "page.open", {"url": "https://ads.example/"}
            )
            fetched = command(gate.listen, "web.fetch", {"urls": [PAGE]})
            handed = command(gate.listen, "tab.handoff", {})
            seen = list(broker.seen)

        self.assertEqual("result", opened[-1]["type"])
        self.assertEqual("result", read[-1]["type"])
        self.assertEqual(SITE_BLOCKED, error_code(again))
        self.assertEqual(SITE_BLOCKED, error_code(elsewhere))
        self.assertEqual(UNSUPPORTED_OPERATION, error_code(fetched))
        self.assertEqual(UNSUPPORTED_OPERATION, error_code(handed))
        self.assertEqual(["page.open", "page.read"], seen)
        self.assertEqual(1, gate.navigations)
        self.assertEqual(
            ["page.open", "page.open", "web.fetch", "tab.handoff"], gate.refused
        )

    def test_runs_one_command_at_a_time(self) -> None:
        with filtered(site_policy(SITE, 10)) as (gate, broker):
            threads = [
                threading.Thread(target=command, args=(gate.listen, "page.read", {}))
                for _index in range(4)
            ]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join()
            overlap, seen = broker.overlap, list(broker.seen)

        self.assertFalse(overlap)
        self.assertEqual(4, len(seen))

    def test_refuses_a_non_command_role(self) -> None:
        with filtered(site_policy(SITE, 1)) as (gate, broker):
            decoder = FrameDecoder()
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
                client.connect(str(gate.listen))
                client.sendall(encode_frame({"type": "hello", "role": "viewer"}))
                replies = decoder.feed(client.recv(65536))
            seen = list(broker.seen)

        self.assertEqual("error", replies[0]["type"])
        self.assertEqual([], seen)


@asynccontextmanager
async def _opened(_broker: Broker, _url: str | None) -> AsyncIterator[None]:
    yield


def _load(site: str) -> JournalEvent:
    event = object.__new__(PageLoadEvent)
    object.__setattr__(event, "site", site)
    return cast("JournalEvent", event)


class SiteLockTests(unittest.TestCase):
    def test_refuses_navigation_off_site_before_it_starts(self) -> None:
        lock = SiteLock(frozenset({SITE}))
        navigation = lock.navigation(_opened)
        broker = cast("Broker", object())

        async def go(url: str | None) -> None:
            async with navigation(broker, url):
                pass

        asyncio.run(go(PAGE))
        asyncio.run(go(None))
        asyncio.run(go("about:blank"))
        with self.assertRaises(ProtocolError):
            asyncio.run(go("https://ads.example/"))

    def test_an_off_site_load_trips_the_lock_for_every_later_command(self) -> None:
        lock = SiteLock(frozenset({SITE}))
        recorded: list[str] = []

        def remember(_broker: Broker, event: JournalEvent) -> None:
            assert isinstance(event, PageLoadEvent)
            recorded.append(str(event.site))

        record = lock.page_loads(remember)
        execute = lock.execute(lambda *_arguments, **_options: asyncio.sleep(0, "ran"))
        broker = cast("Broker", object())

        record(broker, _load(SITE))
        self.assertEqual("ran", asyncio.run(execute(broker)))  # pyright: ignore[reportArgumentType]
        record(broker, _load("ads.example"))

        self.assertEqual("ads.example", lock.tripped)
        self.assertEqual([SITE, "ads.example"], recorded)
        with self.assertRaises(ProtocolError):
            asyncio.run(execute(broker))  # pyright: ignore[reportArgumentType]

    def test_loopback_trials_lock_to_loopback(self) -> None:
        lock = SiteLock(frozenset({LOOPBACK_SITE}))
        self.assertTrue(lock.allows("http://127.0.0.1:4000/page"))
        self.assertTrue(lock.allows("http://localhost:4000/"))
        self.assertFalse(lock.allows("https://example.com/"))


if __name__ == "__main__":
    unittest.main()
