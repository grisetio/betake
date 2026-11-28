from __future__ import annotations

import contextlib
import hashlib
import shutil
import socket
import ssl
import subprocess
import tempfile
import threading
import time
from collections.abc import Iterator, Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import Final, Self, cast

from tests.firefox_build_support import (
    LAUNCH_TIMEOUT_SECONDS,
    LOG_TAIL_CHARS,
    launch_environment,
    launch_prefs,
    pref_line,
    stop_process_group,
)
from tests.live_engines import QUIET_SERVICE_PREFS, release_tree_acls
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY
from tests.network_fingerprint import (
    ACK,
    DATA,
    END_HEADERS,
    END_STREAM,
    GOAWAY,
    H2_PREFACE,
    HEADERS,
    PING,
    SETTINGS,
    FrameBuffer,
    Http2Connection,
    ParseError,
    Record,
    first_handshake_message,
    frame,
    hpack_literal,
    http2_record,
    parse_client_hello,
    quic_record,
    replaced,
    settings_payload,
    tls_record,
)

LOOPBACK: Final = "127.0.0.1"
OVERRIDE_ALGORITHM: Final = "OID.2.16.840.1.101.3.4.2.1"
OVERRIDE_FILE: Final = "cert_override.txt"
ORIGIN_PLACEHOLDER: Final = "ORIGIN"
PORT_PLACEHOLDER: Final = "PORT"
CERTIFICATE_CONFIG: Final = f"""[req]
distinguished_name = subject
x509_extensions = leaf
prompt = no
[subject]
CN = {LOOPBACK}
[leaf]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = IP:{LOOPBACK}
"""
ALPN_PROTOCOLS: Final = ("h2", "http/1.1")
SERVER_SETTINGS: Final = ((0x3, 100), (0x4, 65535), (0x5, 16384))
RECEIVE_BYTES: Final = 65536
DATAGRAM_LIMIT: Final = 64
SOCKET_TIMEOUT_SECONDS: Final = 0.5
SETTLE_SECONDS: Final = 2.0
QUIC_WAIT_SECONDS: Final = 5.0
BIND_ATTEMPTS: Final = 20

PIXEL_RATIO_PREF: Final = "layout.css.devPixelsPerPx"
LANGUAGES_PREF: Final = "intl.accept_languages"
PRIVATE_MODE: Final = 0o700

PAGE: Final = "/netfp/page"
DONE: Final = "/netfp/done"
QUIC_PROBE: Final = "/netfp/h3"
PAGE_HTML: Final = b"""<!doctype html><html><head><meta charset="utf-8">
<title>network fingerprint</title><link rel="icon" href="data:,">
<link rel="stylesheet" href="/netfp/style.css">
<script src="/netfp/script.js"></script></head>
<body><p>network fingerprint</p><img src="/netfp/image.gif" alt="" hidden></body></html>
"""
PAGE_SCRIPT: Final = b"""window.addEventListener("load", async () => {
  await fetch("/netfp/fetch");
  await new Promise((resolve) => {
    const request = new XMLHttpRequest();
    request.onloadend = resolve;
    request.open("GET", "/netfp/xhr");
    request.send();
  });
  await fetch("/netfp/done");
  await fetch("/netfp/h3").catch(() => null);
});
"""
PIXEL_GIF: Final = bytes.fromhex(
    "47494638396101000100800000000000ffffff21f90401000000002c000000000100010000020244010"
    "03b"
)
RESOURCES: Final[Mapping[str, tuple[str, bytes]]] = {
    PAGE: ("text/html; charset=utf-8", PAGE_HTML),
    "/netfp/style.css": ("text/css", b"p { margin: 1em; }\n"),
    "/netfp/script.js": ("text/javascript", PAGE_SCRIPT),
    "/netfp/image.gif": ("image/gif", PIXEL_GIF),
    "/netfp/fetch": ("application/json", b"{}"),
    "/netfp/xhr": ("text/plain", b"xhr"),
    DONE: ("text/plain", b"done"),
    QUIC_PROBE: ("text/plain", b"h3"),
}
NOT_FOUND: Final = ("text/plain", b"not found")


@dataclass(frozen=True)
class Certificate:
    certificate: Path
    key: Path
    sha256: str


def throwaway_certificate(directory: Path) -> Certificate:
    openssl = shutil.which("openssl")
    if openssl is None:
        raise RuntimeError("the fixture needs openssl to make its certificate")
    config = directory / "openssl.cnf"
    config.write_text(CERTIFICATE_CONFIG, encoding="utf-8")
    certificate = directory / "certificate.pem"
    key = directory / "key.pem"
    subprocess.run(
        [
            openssl,
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "1",
            "-config",
            str(config),
            "-keyout",
            str(key),
            "-out",
            str(certificate),
        ],
        check=True,
        capture_output=True,
    )
    der = ssl.PEM_cert_to_DER_cert(certificate.read_text(encoding="ascii"))
    digest = hashlib.sha256(der).hexdigest().upper()
    return Certificate(
        certificate,
        key,
        ":".join(digest[index : index + 2] for index in range(0, len(digest), 2)),
    )


def override_line(port: int, sha256: str) -> str:
    return f"{LOOPBACK}:{port}:\t{OVERRIDE_ALGORITHM}\t{sha256}\t\n"


@dataclass
class Connection:
    records: bytes = b""
    client_hello: bytes | None = None
    alpn: str | None = None
    http2: Http2Connection | None = None
    http1: list[list[tuple[str, str]]] = field(default_factory=list)
    paths: list[str] = field(default_factory=list)

    @property
    def from_the_page(self) -> bool:
        return any(path in RESOURCES for path in self.paths)


class TlsStream:
    def __init__(
        self, raw: socket.socket, context: ssl.SSLContext, closed: threading.Event
    ) -> None:
        self.raw = raw
        self.closed = closed
        self.incoming = ssl.MemoryBIO()
        self.outgoing = ssl.MemoryBIO()
        self.tls = context.wrap_bio(self.incoming, self.outgoing, server_side=True)

    def flush(self) -> None:
        pending = self.outgoing.read()
        if pending:
            self.raw.sendall(pending)

    def receive(self) -> bytes:
        while not self.closed.is_set():
            try:
                return self.raw.recv(RECEIVE_BYTES)
            except TimeoutError:
                continue
        return b""

    def handshake(self, connection: Connection) -> bool:
        while True:
            try:
                self.tls.do_handshake()
                self.flush()
                return True
            except ssl.SSLWantReadError:
                self.flush()
            data = self.receive()
            if not data:
                return False
            if connection.client_hello is None:
                connection.records += data
                with contextlib.suppress(ParseError):
                    connection.client_hello = first_handshake_message(
                        connection.records
                    )
            self.incoming.write(data)

    def read(self) -> bytes:
        while True:
            try:
                return self.tls.read(RECEIVE_BYTES)
            except ssl.SSLWantReadError:
                self.flush()
            data = self.receive()
            if not data:
                return b""
            self.incoming.write(data)

    def write(self, data: bytes) -> None:
        self.tls.write(data)
        self.flush()


class FingerprintServer:
    def __init__(self, certificate: Certificate) -> None:
        self.certificate = certificate
        self.context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.context.load_cert_chain(certificate.certificate, certificate.key)
        self.context.set_alpn_protocols(list(ALPN_PROTOCOLS))
        self.connections: list[Connection] = []
        self.datagrams: list[bytes] = []
        self.served: list[str] = []
        self.changed = threading.Condition()
        self.closed = threading.Event()
        self.listener, self.udp = self._bind()
        self.port = self.listener.getsockname()[1]
        self.threads = [
            threading.Thread(target=self._accept, daemon=True),
            threading.Thread(target=self._receive_datagrams, daemon=True),
        ]
        for thread in self.threads:
            thread.start()

    @staticmethod
    def _bind() -> tuple[socket.socket, socket.socket]:
        for _ in range(BIND_ATTEMPTS):
            listener = socket.create_server((LOOPBACK, 0))
            udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            try:
                udp.bind((LOOPBACK, listener.getsockname()[1]))
            except OSError:
                listener.close()
                udp.close()
                continue
            listener.settimeout(SOCKET_TIMEOUT_SECONDS)
            udp.settimeout(SOCKET_TIMEOUT_SECONDS)
            return listener, udp
        raise RuntimeError("no loopback port was free for both TCP and UDP")

    @property
    def origin(self) -> str:
        return f"https://{LOOPBACK}:{self.port}"

    def url(self, path: str) -> str:
        return f"{self.origin}{path}"

    @property
    def replacements(self) -> dict[str, str]:
        return {
            self.origin: ORIGIN_PLACEHOLDER,
            f"{LOOPBACK}:{self.port}": ORIGIN_PLACEHOLDER,
            f":{self.port}": f":{PORT_PLACEHOLDER}",
        }

    def trust_in(self, profile: Path) -> None:
        with (profile / OVERRIDE_FILE).open("a", encoding="utf-8") as overrides:
            overrides.write(override_line(self.port, self.certificate.sha256))

    def _accept(self) -> None:
        while not self.closed.is_set():
            try:
                raw, _ = self.listener.accept()
            except TimeoutError:
                continue
            except OSError:
                return
            raw.settimeout(SOCKET_TIMEOUT_SECONDS)
            connection = Connection()
            with self.changed:
                self.connections.append(connection)
            threading.Thread(
                target=self._serve, args=(raw, connection), daemon=True
            ).start()

    def _receive_datagrams(self) -> None:
        while not self.closed.is_set():
            try:
                datagram = self.udp.recv(RECEIVE_BYTES)
            except TimeoutError:
                continue
            except OSError:
                return
            with self.changed:
                if len(self.datagrams) < DATAGRAM_LIMIT:
                    self.datagrams.append(datagram)
                self.changed.notify_all()

    def _serve(self, raw: socket.socket, connection: Connection) -> None:
        with raw, contextlib.suppress(OSError, ssl.SSLError, ParseError):
            stream = TlsStream(raw, self.context, self.closed)
            if not stream.handshake(connection):
                return
            connection.alpn = stream.tls.selected_alpn_protocol()
            if connection.alpn == "h2":
                self._serve_http2(stream, connection)
            else:
                self._serve_http1(stream, connection)

    def _served(self, connection: Connection, path: str) -> None:
        with self.changed:
            connection.paths.append(path)
            if path in RESOURCES:
                self.served.append(path)
            self.changed.notify_all()

    def response_headers(
        self, path: str, length: int, content_type: str
    ) -> list[tuple[str, str]]:
        headers = [
            ("content-type", content_type),
            ("content-length", str(length)),
            ("cache-control", "no-store"),
        ]
        if path == DONE:
            headers.append(("alt-svc", f'h3=":{self.port}"; ma=60'))
        return headers

    def _serve_http2(self, stream: TlsStream, connection: Connection) -> None:
        received = b""
        while len(received) < len(H2_PREFACE):
            data = stream.read()
            if not data:
                return
            received += data
        if not received.startswith(H2_PREFACE):
            return
        http2 = Http2Connection()
        connection.http2 = http2
        stream.write(frame(SETTINGS, 0, 0, settings_payload(SERVER_SETTINGS)))
        frames = FrameBuffer()
        data = received[len(H2_PREFACE) :]
        while True:
            for incoming in frames.feed(data):
                block = http2.receive(incoming)
                if incoming.kind == SETTINGS and not incoming.flags & ACK:
                    stream.write(frame(SETTINGS, ACK, 0))
                elif incoming.kind == PING and not incoming.flags & ACK:
                    stream.write(frame(PING, ACK, 0, incoming.payload))
                elif incoming.kind == GOAWAY:
                    return
                if block is not None:
                    path = block.pseudo(":path") or ""
                    content_type, body = RESOURCES.get(path, NOT_FOUND)
                    status = "200" if path in RESOURCES else "404"
                    encoded = hpack_literal(":status", status) + b"".join(
                        hpack_literal(name, value)
                        for name, value in self.response_headers(
                            path, len(body), content_type
                        )
                    )
                    stream.write(
                        frame(HEADERS, END_HEADERS, block.stream, encoded)
                        + frame(DATA, END_STREAM, block.stream, body)
                    )
                    self._served(connection, path)
            data = stream.read()
            if not data:
                return

    def _serve_http1(self, stream: TlsStream, connection: Connection) -> None:
        buffered = b""
        while True:
            while b"\r\n\r\n" not in buffered:
                data = stream.read()
                if not data:
                    return
                buffered += data
            head, buffered = buffered.split(b"\r\n\r\n", 1)
            request_line, *lines = head.decode("latin-1").split("\r\n")
            _, path, _ = request_line.split(" ", 2)
            connection.http1.append(
                [("request", request_line.split(" ", 1)[0])]
                + [
                    (name.strip().lower(), value.strip())
                    for name, value in (line.split(":", 1) for line in lines)
                ]
            )
            content_type, body = RESOURCES.get(path, NOT_FOUND)
            headers = "".join(
                f"{name}: {value}\r\n"
                for name, value in self.response_headers(path, len(body), content_type)
            )
            status = "200 OK" if path in RESOURCES else "404 Not Found"
            stream.write(f"HTTP/1.1 {status}\r\n{headers}\r\n".encode("latin-1") + body)
            self._served(connection, path)

    def wait_for(self, path: str, timeout: float) -> None:
        with self.changed:
            if not self.changed.wait_for(lambda: path in self.served, timeout):
                raise TimeoutError(f"{path} was never requested; served {self.served}")

    def wait_for_datagrams(self, timeout: float) -> None:
        with self.changed:
            self.changed.wait_for(lambda: bool(self.datagrams), timeout)

    def capture(self) -> Record:
        with self.changed:
            connections = list(self.connections)
            datagrams = list(self.datagrams)
            served = list(self.served)
        replacements = self.replacements
        return {
            "connections": [
                connection_record(connection, replacements)
                for connection in connections
                if connection.from_the_page
            ],
            "served": sorted(replaced(path, replacements) for path in served),
            "quic": quic_record(datagrams) if datagrams else None,
        }

    def close(self) -> None:
        self.closed.set()
        self.listener.close()
        self.udp.close()
        for thread in self.threads:
            thread.join(5)

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()


def connection_record(
    connection: Connection, replacements: Mapping[str, str]
) -> Record:
    return {
        "tls": None
        if connection.client_hello is None
        else {
            "record_version": f"0x{int.from_bytes(connection.records[1:3], 'big'):04x}",
            **tls_record(parse_client_hello(connection.client_hello)),
        },
        "alpn": connection.alpn,
        "http2": None
        if connection.http2 is None
        else http2_record(connection.http2, replacements),
        "http1": [
            [[name, replaced(value, replacements)] for name, value in request]
            for request in connection.http1
        ],
    }


@contextlib.contextmanager
def fingerprint_server() -> Iterator[FingerprintServer]:
    with (
        tempfile.TemporaryDirectory(prefix="betake-netfp-") as directory,
        FingerprintServer(throwaway_certificate(Path(directory))) as server,
    ):
        yield server


def settle(server: FingerprintServer) -> None:
    server.wait_for(DONE, LAUNCH_TIMEOUT_SECONDS)
    server.wait_for_datagrams(QUIC_WAIT_SECONDS)
    time.sleep(SETTLE_SECONDS)


def ensure_private_directory(path: Path) -> None:
    path.mkdir(mode=PRIVATE_MODE, parents=True, exist_ok=True)
    path.chmod(PRIVATE_MODE)


def identity_prefs(identity: Mapping[str, object]) -> dict[str, object]:
    return {
        PIXEL_RATIO_PREF: str(float(cast("float", identity["pixel_ratio"]))),
        LANGUAGES_PREF: ", ".join(cast("list[str]", identity["languages"])),
    }


def reference_prefs() -> dict[str, object]:
    return {
        **launch_prefs("", "", None, False, {}, {}),
        **QUIET_SERVICE_PREFS,
        **identity_prefs(SYNTHETIC_IDENTITY),
    }


def undriven_capture(app: Path, prefs: Mapping[str, object] | None = None) -> Record:
    scratch = Path(tempfile.mkdtemp(prefix="betake-netfp-run-"))
    try:
        with fingerprint_server() as server:
            profile = scratch / "profile"
            ensure_private_directory(profile)
            server.trust_in(profile)
            (profile / "user.js").write_text(
                "\n".join(
                    pref_line(name, value)
                    for name, value in (prefs or reference_prefs()).items()
                )
                + "\n"
            )
            log_path = scratch / "browser.log"
            with log_path.open("wb") as log:
                process = subprocess.Popen(
                    [
                        str(app / "Contents" / "MacOS" / "firefox"),
                        "-headless",
                        "-no-remote",
                        "-profile",
                        str(profile),
                        server.url(PAGE),
                    ],
                    env=launch_environment(scratch, {}),
                    stdin=subprocess.DEVNULL,
                    stdout=log,
                    stderr=subprocess.STDOUT,
                    start_new_session=True,
                )
                try:
                    settle(server)
                except TimeoutError as timeout:
                    tail = log_path.read_text(errors="replace")[-LOG_TAIL_CHARS:]
                    raise TimeoutError(f"{timeout}; log tail:\n{tail}") from timeout
                finally:
                    stop_process_group(process)
            return server.capture()
    finally:
        release_tree_acls(scratch)
        shutil.rmtree(scratch)
