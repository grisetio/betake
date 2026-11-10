from __future__ import annotations

import socket
import ssl
import struct
import threading
import time
import unittest
from collections.abc import Collection, Iterator
from contextlib import contextmanager
from typing import Final

from benchmark.switch.api_proxy import (
    AllowlistProxy,
    HelloError,
    client_hello_server_name,
)
from benchmark.switch.sandbox import LOOPBACK

HOST: Final = "localhost"
SETTLE_SECONDS: Final = 5.0


def extension(kind: int, data: bytes) -> bytes:
    return struct.pack(">HH", kind, len(data)) + data


def server_name(*names: str) -> bytes:
    entries = b"".join(
        b"\x00" + struct.pack(">H", len(name)) + name.encode() for name in names
    )
    return extension(0, struct.pack(">H", len(entries)) + entries)


def hello(*extensions: bytes) -> bytes:
    body = (
        b"\x03\x03"
        + bytes(32)
        + b"\x00"
        + b"\x00\x02\x13\x01"
        + b"\x01\x00"
        + struct.pack(">H", sum(len(item) for item in extensions))
        + b"".join(extensions)
    )
    return b"\x01" + len(body).to_bytes(3) + body


def record(message: bytes) -> bytes:
    return b"\x16\x03\x01" + struct.pack(">H", len(message)) + message


def real_client_hello(name: str) -> bytes:
    context = ssl.create_default_context()
    incoming, outgoing = ssl.MemoryBIO(), ssl.MemoryBIO()
    connection = context.wrap_bio(incoming, outgoing, server_hostname=name)
    try:
        connection.do_handshake()
    except ssl.SSLWantReadError:
        pass
    return outgoing.read()


@contextmanager
def recorder() -> Iterator[tuple[int, list[bytes]]]:
    server = socket.socket()
    server.bind((LOOPBACK, 0))
    server.listen()
    server.settimeout(0.2)
    received: list[bytes] = []
    done = threading.Event()

    def serve() -> None:
        while not done.is_set():
            try:
                connection, _address = server.accept()
            except TimeoutError:
                continue
            except OSError:
                return
            with connection:
                connection.settimeout(2)
                try:
                    received.append(connection.recv(65536))
                except OSError:
                    received.append(b"")

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    try:
        yield int(server.getsockname()[1]), received
    finally:
        done.set()
        thread.join()
        server.close()


def relayed(received: list[bytes], sent: Collection[bytes]) -> list[bytes]:
    return [data for data in received if any(item.startswith(data) for item in sent)]


def tunnel(proxy: int, target: str, payload: bytes) -> bytes:
    with socket.create_connection((LOOPBACK, proxy), timeout=5) as client:
        client.sendall(f"CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n".encode())
        reply = client.recv(1024)
        if reply.startswith(b"HTTP/1.1 200"):
            client.sendall(payload)
            try:
                client.recv(1024)
            except OSError:
                pass
        return reply


def wait_for(condition: object, seconds: float = SETTLE_SECONDS) -> None:
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline and not condition():  # pyright: ignore[reportCallIssue]
        time.sleep(0.05)


class ClientHelloTests(unittest.TestCase):
    def test_reads_the_single_host_name(self) -> None:
        self.assertEqual(
            "api.example", client_hello_server_name(hello(server_name("API.example.")))
        )
        self.assertEqual(HOST, client_hello_server_name(real_client_hello(HOST)[5:]))

    def test_refuses_missing_hidden_repeated_or_several_names(self) -> None:
        for message in (
            hello(),
            hello(extension(0x000A, b"\x00\x00")),
            hello(server_name("a.example"), extension(0xFE0D, b"")),
            hello(server_name("a.example"), extension(0xFFCE, b"")),
            hello(server_name("a.example"), server_name("b.example")),
            hello(server_name("a.example", "b.example")),
            hello(server_name("a.example"))[:-3],
            b"\x02" + hello(server_name("a.example"))[1:],
        ):
            with self.subTest(message=message[:8]), self.assertRaises(HelloError):
                client_hello_server_name(message)


class TunnelTests(unittest.TestCase):
    def test_relays_a_hello_whose_name_is_the_connect_host(self) -> None:
        with recorder() as (port, received), AllowlistProxy({(HOST, port)}) as proxy:
            payload = real_client_hello(HOST)
            reply = tunnel(proxy.port, f"{HOST}:{port}", payload)
            wait_for(lambda: relayed(received, [payload]))
            refused = proxy.refused

        self.assertTrue(reply.startswith(b"HTTP/1.1 200"))
        self.assertEqual([payload], relayed(received, [payload]))
        self.assertEqual([], refused)

    def test_refuses_endpoints_names_and_bytes_that_do_not_match(self) -> None:
        with recorder() as (port, received), AllowlistProxy({(HOST, port)}) as proxy:
            cases = [
                (f"{HOST}:{port + 1}", real_client_hello(HOST), "endpoint"),
                (
                    f"{HOST}:{port}",
                    real_client_hello("evil.example"),
                    "server_name",
                ),
                (f"{HOST}:{port}", record(hello()), "hello"),
                (
                    f"{HOST}:{port}",
                    record(hello(server_name(HOST), extension(0xFE0D, b""))),
                    "hello",
                ),
                (f"{HOST}:{port}", b"GET / HTTP/1.1\r\nHost: x\r\n\r\n", "hello"),
                (f"{HOST}:{port}", b"\x17\x03\x03\x00\x01\x00", "hello"),
            ]
            replies = [
                tunnel(proxy.port, target, payload)
                for target, payload, _reason in cases
            ]
            wait_for(lambda: len(proxy.refused) == len(cases))
            refused = proxy.refused

        self.assertTrue(replies[0].startswith(b"HTTP/1.1 403"))
        self.assertEqual(sorted(reason for _t, _p, reason in cases), sorted(refused))
        self.assertEqual([], relayed(received, [item for _t, item, _r in cases]))


if __name__ == "__main__":
    unittest.main()
