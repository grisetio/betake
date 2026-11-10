from __future__ import annotations

import asyncio
import contextlib
import socket
import socketserver
import tempfile
import threading
import time
import unittest
from collections.abc import AsyncIterator, Iterator
from contextlib import asynccontextmanager, contextmanager
from pathlib import Path
from types import SimpleNamespace
from typing import cast
from unittest import mock

from benchmark.switch.broker_filter import (
    LOOPBACK_OPERATIONS,
    LOOPBACK_SITE,
    NEVER_FORWARDED,
    READ_ONLY_OPERATIONS,
    SEARCH_BOX_OPERATIONS,
    BrokerFilter,
    FilterPolicy,
    Refused,
    loopback_policy,
    site_policy,
)
from benchmark.switch.broker_main import (
    BLANK_PAGE,
    NO_SITE,
    LoadFile,
    SiteLock,
    every,
    on_commits,
)
from benchmark.switch.confine import committed_loads
from live_web.broker import Broker
from live_web.camoufox_driver import CamoufoxDriver
from live_web.firefox_driver import (
    TAB_NAVIGATED_EVENT,
    TAB_OPENED_EVENT,
    FirefoxDriver,
)
from live_web.firefox_signals import FirefoxPageLoads
from live_web.journal import JournalEvent, PageLoadEvent
from live_web.page_loads import PageLoadTracker
from live_web.protocol import FrameDecoder, ProtocolError, encode_frame
from live_web.protocol.errors import SITE_BLOCKED, UNSUPPORTED_OPERATION
from live_web.registry import REGISTRY

SITE = "shop.example"
OPENS_TABS = frozenset({"page.open", "tab.new"})
PAGE = "https://www.shop.example/item"
GLASSDOOR = "glassdoor.com"
UNSAFE_URLS = (
    "https://evil.example\\@glassdoor.com/",
    "https://evil.example\\.glassdoor.com/",
    "https://glassdoor.com\\reviews",
    "https://glaßdoor.com/",
    "https://glassdöor.com/",
    "https://glassdoor.com/a b",
    " https://glassdoor.com/",
    "https://glassdoor.com/\t",
    "https://glassdoor.com/\x00",
    "https://glass\x7fdoor.com/",
    "https://evil.example@glassdoor.com/",
    "https://user:pass@glassdoor.com/",
    "https://@glassdoor.com/",
    "https://glassdoor%2ecom/",
    "https://evil.example%40glassdoor.com/",
    "http://glassdoor.com/",
    "ftp://glassdoor.com/",
    "javascript:location='https://glassdoor.com/'",
    "data:text/html,glassdoor.com",
    "file:///etc/hosts",
    "about:blank",
    "/Reviews/index.htm",
    "//glassdoor.com/",
    "glassdoor.com/",
    "https://glassdoor.com./",
    "https://GlassDoor.com/",
    "HTTPS://glassdoor.com/",
    "https://glassdoor.com:443/",
    "https://glassdoor.com:8443/",
    "https://1.2.3.4/",
    "https://[::1]/",
    "https://0x7f.1/",
    "https://glassdoor.123/",
    "https://2130706433/",
    "https://glassdoor.com/?",
    "https://glassdoor.com/#",
    "https://xn--gladoor-2va.com/",
)
SAFE_URLS = (
    "https://www.glassdoor.com/Reviews/index.htm?sort=new#top",
    "https://glassdoor.com",
    "https://glassdoor.com/",
)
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
    arguments: list[object]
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
            server.arguments.append(request.get("arguments"))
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
                    "result": {
                        "tabs": [],
                        "count": 0,
                        "limit": 8,
                        **(
                            {"tab_id": f"tab-{len(server.seen)}"}
                            if request["operation"] in OPENS_TABS
                            else {}
                        ),
                    },
                }
            )
        )


@contextmanager
def fake_broker(path: Path) -> Iterator[_FakeBroker]:
    server = _FakeBroker(str(path), _Answer)
    server.seen, server.arguments, server.active, server.overlap = [], [], 0, False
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


def refusal(
    policy: FilterPolicy,
    operation: str,
    arguments: dict[str, object],
    navigations: int,
    tabs: frozenset[str] = frozenset(),
) -> str | None:
    try:
        policy.admit(operation, arguments, navigations, tabs)
    except Refused as refused:
        return refused.code
    return None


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
        self.assertIsNone(refusal(policy, "page.open", {"url": PAGE}, 0))
        self.assertIsNone(refusal(policy, "tab.new", {}, 2))
        refused = [
            refusal(policy, "page.open", {"url": "https://elsewhere.example/"}, 0),
            refusal(policy, "page.open", {"url": "file:///etc/hosts"}, 0),
            refusal(policy, "page.open", {"url": 7}, 0),
            refusal(policy, "tab.new", {"url": "https://elsewhere.example/"}, 0),
            refusal(policy, "page.open", {"url": PAGE}, 2),
            refusal(policy, "page.back", {}, 2),
        ]
        self.assertEqual([SITE_BLOCKED] * 6, refused)
        for operation in (
            "web.fetch",
            "web.search",
            "tab.handoff",
            "diagnostics.capture.start",
        ):
            self.assertEqual(
                UNSUPPORTED_OPERATION, refusal(policy, operation, {"urls": [PAGE]}, 0)
            )

    def test_every_unsafe_url_is_refused_and_safe_ones_pass_unchanged(self) -> None:
        policy = site_policy(GLASSDOOR, 10)
        for url in UNSAFE_URLS:
            with self.subTest(url=url):
                self.assertEqual(
                    SITE_BLOCKED, refusal(policy, "page.open", {"url": url}, 0)
                )
                self.assertEqual(
                    SITE_BLOCKED, refusal(policy, "tab.new", {"url": url}, 0)
                )
        for url in SAFE_URLS:
            with self.subTest(url=url):
                self.assertEqual(
                    {"url": url}, policy.admit("page.open", {"url": url}, 0)
                )

    def test_input_needs_a_search_box_task_and_private_tabs_are_refused(
        self,
    ) -> None:
        reading, searching = site_policy(SITE, 2), site_policy(SITE, 2, search_box=True)
        for operation in SEARCH_BOX_OPERATIONS:
            with self.subTest(operation=operation):
                self.assertEqual(
                    UNSUPPORTED_OPERATION, refusal(reading, operation, {"ref": "e1"}, 0)
                )
                self.assertIsNone(refusal(searching, operation, {"ref": "e1"}, 0))
        self.assertEqual(
            UNSUPPORTED_OPERATION,
            refusal(reading, "tab.new", {"url": PAGE, "private": True}, 0),
        )
        self.assertIsNone(refusal(loopback_policy(), "tab.new", {"private": True}, 0))

    def test_a_public_task_selects_only_tabs_it_opened(self) -> None:
        policy, opened = site_policy(SITE, 2), frozenset({"tab-1"})
        self.assertIsNone(refusal(policy, "tab.select", {"tab_id": "tab-1"}, 0, opened))
        self.assertEqual(
            UNSUPPORTED_OPERATION,
            refusal(policy, "tab.select", {"tab_id": "tab-2"}, 0, opened),
        )
        self.assertEqual(UNSUPPORTED_OPERATION, refusal(policy, "tab.select", {}, 0))
        self.assertIsNone(
            refusal(loopback_policy(), "tab.select", {"tab_id": "tab-2"}, 0)
        )

    def test_the_filter_learns_a_tab_from_tab_new_and_the_first_open(self) -> None:
        policy = site_policy(SITE, 2)

        def result(tab_id: object) -> dict[str, object]:
            return {"type": "result", "result": {"tab_id": tab_id}}

        self.assertEqual(
            "t1", policy.opened_tab("page.open", result("t1"), frozenset())
        )
        self.assertIsNone(
            policy.opened_tab("page.open", result("t2"), frozenset({"t1"}))
        )
        self.assertEqual(
            "t3", policy.opened_tab("tab.new", result("t3"), frozenset({"t1"}))
        )
        self.assertIsNone(policy.opened_tab("page.read", result("t4"), frozenset()))
        self.assertIsNone(policy.opened_tab("tab.new", result(5), frozenset()))
        self.assertIsNone(
            policy.opened_tab("tab.new", {"type": "accepted"}, frozenset())
        )

    def test_loopback_trials_stay_on_loopback(self) -> None:
        policy = loopback_policy()
        self.assertIsNone(
            refusal(policy, "page.open", {"url": "http://127.0.0.1:8080/"}, 50)
        )
        self.assertIsNone(
            refusal(policy, "page.open", {"url": "http://localhost:8080/a?b#c"}, 0)
        )
        for url in (
            PAGE,
            "http://127.0.0.1\\@example.com/",
            "http://example.com\\@127.0.0.1:8080/",
            "http://127.0.0.2:8080/",
            "http://[::1]:8080/",
            "javascript:void(0)",
        ):
            with self.subTest(url=url):
                self.assertEqual(
                    SITE_BLOCKED, refusal(policy, "page.open", {"url": url}, 0)
                )
        self.assertIsNotNone(
            refusal(policy, "web.fetch", {"urls": ["http://127.0.0.1/", PAGE]}, 0)
        )
        self.assertIsNotNone(refusal(policy, "web.search", {"query": "x"}, 0))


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
        self.assertEqual({"url": PAGE}, broker.arguments[0])
        self.assertEqual(1, gate.navigations)
        self.assertEqual(
            ["page.open", "page.open", "web.fetch", "tab.handoff"], gate.refused
        )

    def test_the_broker_receives_only_the_rebuilt_url(self) -> None:
        with filtered(site_policy(GLASSDOOR, 10)) as (gate, broker):
            replies = [
                command(gate.listen, "page.open", {"url": url})
                for url in (*UNSAFE_URLS, SAFE_URLS[0])
            ]
            forwarded = list(broker.arguments)

        self.assertEqual(
            [SITE_BLOCKED] * len(UNSAFE_URLS), [error_code(r) for r in replies[:-1]]
        )
        self.assertEqual("result", replies[-1][-1]["type"])
        self.assertEqual([{"url": SAFE_URLS[0]}], forwarded)

    def test_a_tab_the_task_did_not_open_cannot_be_selected(self) -> None:
        with filtered(site_policy(SITE, 3)) as (gate, broker):
            command(gate.listen, "page.open", {"url": PAGE})
            command(gate.listen, "tab.new", {})
            first = command(gate.listen, "tab.select", {"tab_id": "tab-1"})
            pop_up = command(gate.listen, "tab.select", {"tab_id": "tab-9"})
            seen, tabs = list(broker.seen), gate.tabs

        self.assertEqual("result", first[-1]["type"])
        self.assertEqual(UNSUPPORTED_OPERATION, error_code(pop_up))
        self.assertEqual(["page.open", "tab.new", "tab.select"], seen)
        self.assertEqual(frozenset({"tab-1", "tab-2"}), tabs)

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

    def test_the_lock_refuses_every_unsafe_url(self) -> None:
        lock = SiteLock(frozenset({GLASSDOOR}))
        self.assertTrue(lock.allows(BLANK_PAGE))
        for url in UNSAFE_URLS:
            if url == BLANK_PAGE:
                continue
            with self.subTest(url=url):
                self.assertFalse(lock.allows(url))
        for url in SAFE_URLS:
            with self.subTest(url=url):
                self.assertTrue(lock.allows(url))

    def test_every_committed_load_trips_the_lock_and_reaches_the_load_file(
        self,
    ) -> None:
        lock = SiteLock(frozenset({SITE}))
        seen: list[str] = []
        page = object()

        def response(url: str) -> object:
            request = SimpleNamespace(
                is_navigation_request=lambda: True,
                frame=SimpleNamespace(parent_frame=None),
            )
            return SimpleNamespace(request=request, url=url, status=200)

        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "loads.jsonl"
            with contextlib.ExitStack() as stack:
                on_commits(
                    stack,
                    every([seen.append, LoadFile(path), lock.committed]),
                    lock.committed,
                )
                tracker, firefox = PageLoadTracker(), FirefoxPageLoads()
                tracker.response(page, response(PAGE))
                tracker.navigated(page, "t1", PAGE)
                tracker.navigated(page, "t1", "https://www.shop.example/unstaged")
                self.assertIsNone(lock.tripped)
                firefox.loaded("t2", {"url": "https://ads.example/x", "status": 200})
                firefox.loaded("t2", {"url": "https://ads.example/y"})
            committed = committed_loads(path)
            self.assertEqual([PAGE, "https://ads.example/x"], seen)
            self.assertEqual(
                [SITE, "ads.example"], [load["site"] for load in committed]
            )
            self.assertEqual(1, len(tracker.take("t1")))
            self.assertEqual(1, len(firefox.take("t2")))
        self.assertEqual("ads.example", lock.tripped)
        self.assertNotIn("https", path.name)

    def test_every_top_level_navigation_trips_the_lock_without_a_load(
        self,
    ) -> None:
        def register(
            _driver: object, _page: object, requested_id: str | None = None
        ) -> str:
            return requested_id or "tab-1"

        events: list[object] = []
        for url, tripped in (
            (BLANK_PAGE, None),
            ("", None),
            (PAGE, None),
            ("https://www.shop.example/same#part", None),
            ("https://ads.example/", "ads.example"),
            ("data:text/html,x", NO_SITE),
            ("about:neterror?e=x", NO_SITE),
        ):
            for engine in ("camoufox", "camoufox-adopted", "firefox", "firefox-opened"):
                with (
                    self.subTest(url=url, engine=engine),
                    contextlib.ExitStack() as stack,
                ):
                    stack.enter_context(
                        mock.patch.object(CamoufoxDriver, "_register", register)
                    )
                    stack.enter_context(
                        mock.patch.object(
                            FirefoxDriver,
                            "_on_event",
                            lambda _driver, message: events.append(message),
                        )
                    )
                    lock, loads = SiteLock(frozenset({SITE})), list[str]()
                    on_commits(stack, loads.append, lock.committed)
                    if engine == "camoufox":
                        PageLoadTracker().navigated(object(), "tab-1", url)
                    elif engine == "camoufox-adopted":
                        driver = cast("CamoufoxDriver", object())
                        page = SimpleNamespace(url=url)
                        self.assertEqual(
                            "tab-1",
                            CamoufoxDriver._register(driver, page),  # pyright: ignore[reportArgumentType]
                        )
                    else:
                        name = (
                            TAB_NAVIGATED_EVENT
                            if engine == "firefox"
                            else TAB_OPENED_EVENT
                        )
                        message = {"name": name, "tab": "h", "url": url}
                        FirefoxDriver._on_event(
                            cast("FirefoxDriver", object()), message
                        )
                        self.assertIs(message, events[-1])
                    self.assertEqual(tripped, lock.tripped)
                    self.assertEqual([], loads)

    def test_loopback_trials_lock_to_loopback(self) -> None:
        lock = SiteLock(frozenset({LOOPBACK_SITE}))
        self.assertTrue(lock.allows("http://127.0.0.1:4000/page"))
        self.assertTrue(lock.allows("http://localhost:4000/"))
        self.assertFalse(lock.allows("https://example.com/"))


if __name__ == "__main__":
    unittest.main()
