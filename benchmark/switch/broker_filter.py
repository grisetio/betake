from __future__ import annotations

import socket
import socketserver
import threading
from collections.abc import Callable, Iterator, Mapping
from dataclasses import dataclass, replace
from pathlib import Path
from types import TracebackType
from typing import Final, Self, cast

from benchmark.switch.urls import site_url
from live_web.page_classifier import LOOPBACK_SITE
from live_web.protocol import FrameDecoder, ProtocolViolation, Request, encode_frame
from live_web.protocol.errors import SITE_BLOCKED, UNSUPPORTED_OPERATION
from live_web.registry import REGISTRY

READ_CHUNK: Final = 65536
EXCHANGE_TIMEOUT_SECONDS: Final = 600.0
COMMAND_ROLE: Final = "command"
FINAL_MESSAGES: Final = frozenset({"result", "error"})
NAVIGATIONS: Final = frozenset(
    {"page.open", "page.back", "page.forward", "page.reload", "tab.new"}
)
URL_ARGUMENTS: Final[Mapping[str, str]] = {
    "page.open": "url",
    "tab.new": "url",
    "web.fetch": "urls",
}
TAB_ARGUMENT: Final = "tab_id"
SELECTION: Final = "tab.select"
FIRST_TAB_OPERATIONS: Final = frozenset({"page.open", "tab.new"})
SEARCH_BOX_OPERATIONS: Final = frozenset(
    {"page.fill", "page.type", "page.press", "page.select"}
)
READ_ONLY_OPERATIONS: Final = frozenset(
    {
        "page.open",
        "page.back",
        "page.forward",
        "page.read",
        "page.snapshot",
        "page.find_role",
        "page.find_label",
        "page.find_text",
        "page.scroll",
        "page.click",
        "page.get_url",
        "page.get_title",
        "page.get_text",
        "page.get_value",
        "page.get_attribute",
        "page.data",
        "page.wait_ref",
        "page.wait_text",
        "tab.list",
        "tab.select",
        "tab.new",
    }
)
NEVER_FORWARDED: Final = frozenset(
    {
        "web.search",
        "tab.handoff",
        "page.upload",
        "logs.export",
        "diagnostics.capture.start",
        "diagnostics.capture.status",
        "diagnostics.capture.stop",
        "diagnostics.capture.purge",
    }
)
LOOPBACK_OPERATIONS: Final = (
    frozenset(command.operation for command in REGISTRY) - NEVER_FORWARDED
) | frozenset({"page.upload"})


class Refused(Exception):
    def __init__(self, code: str, detail: str) -> None:
        super().__init__(detail)
        self.code = code
        self.detail = detail


@dataclass(frozen=True)
class FilterPolicy:
    operations: frozenset[str]
    sites: frozenset[str]
    navigation_cap: int | None
    private_tabs: bool = False
    own_tabs_only: bool = False

    def urls(self, operation: str, arguments: Mapping[str, object]) -> list[object]:
        name = URL_ARGUMENTS.get(operation)
        if name is None or name not in arguments:
            return []
        value = arguments[name]
        return list(cast("list[object]", value)) if isinstance(value, list) else [value]

    def rebuilt(self, url: object) -> str:
        found = site_url(url, self.sites) if isinstance(url, str) else None
        if found is None:
            raise Refused(SITE_BLOCKED, "this task may only load pages on its own site")
        return found.url

    def admit(
        self,
        operation: str,
        arguments: Mapping[str, object],
        navigations: int,
        tabs: frozenset[str] = frozenset(),
    ) -> dict[str, object]:
        if operation not in self.operations:
            raise Refused(
                UNSUPPORTED_OPERATION, f"{operation} is not available in this task"
            )
        if (
            self.own_tabs_only
            and operation == SELECTION
            and arguments.get(TAB_ARGUMENT) not in tabs
        ):
            raise Refused(
                UNSUPPORTED_OPERATION, "this task may only select tabs it opened"
            )
        if arguments.get("private") is True and not self.private_tabs:
            raise Refused(UNSUPPORTED_OPERATION, "this task may not use private tabs")
        admitted = dict(arguments)
        name = URL_ARGUMENTS.get(operation)
        if name is not None and name in arguments:
            urls = [self.rebuilt(url) for url in self.urls(operation, arguments)]
            admitted[name] = urls if isinstance(arguments[name], list) else urls[0]
        if (
            self.navigates(operation, arguments)
            and self.navigation_cap is not None
            and navigations >= self.navigation_cap
        ):
            raise Refused(SITE_BLOCKED, "this task has used all of its page loads")
        return admitted

    def opened_tab(
        self, operation: str, reply: Mapping[str, object], tabs: frozenset[str]
    ) -> str | None:
        if operation != "tab.new" and (operation not in FIRST_TAB_OPERATIONS or tabs):
            return None
        result = reply.get("result")
        if reply.get("type") != "result" or not isinstance(result, Mapping):
            return None
        tab_id = cast("Mapping[str, object]", result).get(TAB_ARGUMENT)
        return tab_id if isinstance(tab_id, str) else None

    def navigates(self, operation: str, arguments: Mapping[str, object]) -> bool:
        return operation in NAVIGATIONS and (
            operation != "tab.new" or bool(self.urls(operation, arguments))
        )


def site_policy(
    site: str, navigation_cap: int, search_box: bool = False
) -> FilterPolicy:
    operations = READ_ONLY_OPERATIONS | (
        SEARCH_BOX_OPERATIONS if search_box else frozenset()
    )
    return FilterPolicy(
        frozenset(operations),
        frozenset({site}),
        navigation_cap,
        own_tabs_only=True,
    )


def loopback_policy() -> FilterPolicy:
    return FilterPolicy(
        LOOPBACK_OPERATIONS, frozenset({LOOPBACK_SITE}), None, private_tabs=True
    )


def _messages(
    connection: socket.socket, decoder: FrameDecoder
) -> Iterator[dict[str, object]]:
    while True:
        data = connection.recv(READ_CHUNK)
        if not data:
            return
        yield from decoder.feed(data)


def _error(code: str, detail: str) -> bytes:
    return encode_frame({"type": "error", "error": {"code": code, "detail": detail}})


class _Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True
    owner: BrokerFilter


class _Relay(socketserver.BaseRequestHandler):
    def handle(self) -> None:
        cast("_Server", self.server).owner.relay(self.request)


class BrokerFilter:
    def __init__(
        self,
        listen: Path,
        upstream: Path,
        policy: FilterPolicy,
        on_refusal: Callable[[str], None] = lambda _operation: None,
    ) -> None:
        self.listen = listen
        self.upstream = upstream
        self.policy = policy
        self.on_refusal = on_refusal
        self.navigations = 0
        self.tabs: frozenset[str] = frozenset()
        self.forwarded: list[str] = []
        self.refused: list[str] = []
        self._turn = threading.Lock()
        self._server = _Server(str(listen), _Relay)
        self._server.owner = self
        listen.chmod(0o600)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def relay(self, client: socket.socket) -> None:
        client.settimeout(EXCHANGE_TIMEOUT_SECONDS)
        incoming = _messages(client, FrameDecoder())
        try:
            hello = next(incoming, None)
            if hello is None:
                return
            if hello.get("type") != "hello" or hello.get("role") != COMMAND_ROLE:
                client.sendall(_error(UNSUPPORTED_OPERATION, "only commands pass"))
                return
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as broker:
                broker.settimeout(EXCHANGE_TIMEOUT_SECONDS)
                broker.connect(str(self.upstream))
                broker.sendall(encode_frame(hello))
                replies = _messages(broker, FrameDecoder())
                welcome = next(replies, None)
                if welcome is None:
                    return
                client.sendall(encode_frame(welcome))
                if welcome.get("type") == "error":
                    return
                message = next(incoming, None)
                if message is None:
                    return
                request = Request.parse(message)
                with self._turn:
                    try:
                        admitted = self.policy.admit(
                            request.operation,
                            request.arguments,
                            self.navigations,
                            self.tabs,
                        )
                    except Refused as refusal:
                        self.refused.append(request.operation)
                        self.on_refusal(request.operation)
                        client.sendall(_error(refusal.code, refusal.detail))
                        return
                    if self.policy.navigates(request.operation, request.arguments):
                        self.navigations += 1
                    self.forwarded.append(request.operation)
                    forwarded = replace(request, arguments=admitted)
                    broker.sendall(encode_frame(forwarded.to_message()))
                    for reply in replies:
                        opened = self.policy.opened_tab(
                            request.operation, reply, self.tabs
                        )
                        if opened is not None:
                            self.tabs |= {opened}
                        client.sendall(encode_frame(reply))
                        if reply.get("type") in FINAL_MESSAGES:
                            return
        except (ProtocolViolation, OSError):
            return

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(
        self,
        _type: type[BaseException] | None,
        _error: BaseException | None,
        _traceback: TracebackType | None,
    ) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join()
        self.listen.unlink(missing_ok=True)
