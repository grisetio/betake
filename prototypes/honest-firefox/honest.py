from __future__ import annotations

import asyncio
import base64
import ctypes
import hashlib
import itertools
import json
import os
import shutil
import signal
import struct
import subprocess
import threading
import time
import zipfile
from collections import defaultdict
from collections.abc import Callable
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Self

HERE = Path(__file__).resolve().parent
EXTENSION_DIR = HERE / "extension"
FIXTURE_DIR = HERE / "fixtures"
EXTENSION_ID = "honest-firefox@live-web.invalid"
WEBSOCKET_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

LOOPBACK_ONLY_PREFS: dict[str, object] = {
    "network.proxy.type": 1,
    "network.proxy.http": "127.0.0.1",
    "network.proxy.http_port": 9,
    "network.proxy.ssl": "127.0.0.1",
    "network.proxy.ssl_port": 9,
    "network.proxy.socks": "127.0.0.1",
    "network.proxy.socks_port": 9,
    "network.proxy.no_proxies_on": "",
    "network.proxy.allow_hijacking_localhost": False,
    "network.proxy.failover_direct": False,
    "network.trr.mode": 5,
    "network.captive-portal-service.enabled": False,
    "network.connectivity-service.enabled": False,
    "network.dns.disablePrefetch": True,
    "network.prefetch-next": False,
    "browser.safebrowsing.malware.enabled": False,
    "browser.safebrowsing.phishing.enabled": False,
    "browser.safebrowsing.downloads.enabled": False,
    "services.settings.server": "http://127.0.0.1:9/",
    "extensions.update.enabled": False,
    "extensions.getAddons.cache.enabled": False,
    "app.update.disabledForTesting": True,
    "app.normandy.enabled": False,
    "datareporting.policy.dataSubmissionEnabled": False,
    "datareporting.healthreport.uploadEnabled": False,
    "toolkit.telemetry.enabled": False,
    "toolkit.telemetry.reportingpolicy.firstRun": False,
    "dom.push.connection.enabled": False,
    "media.gmp-manager.url": "http://127.0.0.1:9/",
    "geo.provider.network.url": "",
    "browser.region.network.url": "",
}

QUIET_STARTUP_PREFS: dict[str, object] = {
    "browser.shell.checkDefaultBrowser": False,
    "browser.startup.homepage_override.mstone": "ignore",
    "startup.homepage_welcome_url": "",
    "browser.aboutwelcome.enabled": False,
    "browser.startup.page": 0,
    "browser.newtabpage.enabled": False,
    "browser.sessionstore.resume_from_crash": False,
    "browser.tabs.warnOnClose": False,
    "toolkit.startup.max_resumed_crashes": -1,
    "widget.macos.native-context-menus": False,
    "signon.rememberSignons": False,
    "browser.formfill.enable": False,
}

DRIVER_PREFS: dict[str, object] = {
    "xpinstall.signatures.required": False,
    "extensions.experiments.enabled": True,
    "extensions.autoDisableScopes": 0,
    "extensions.enabledScopes": 15,
    "browser.download.folderList": 2,
    "browser.download.useDownloadDir": True,
    "browser.download.always_ask_before_handling_new_types": False,
}


HEADLESS_INPUT_PREFS: dict[str, object] = {
    "layers.async-pan-zoom.enabled": False,
}

LAUNCH_ENV: dict[str, str] = {}


def pref_line(name: str, value: object) -> str:
    return f"user_pref({json.dumps(name)}, {json.dumps(value)});"


def build_xpi(destination: Path, source: Path = EXTENSION_DIR) -> Path:
    destination.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(destination, "w", zipfile.ZIP_DEFLATED) as archive:
        for path in sorted(source.rglob("*")):
            if path.is_file():
                archive.write(path, path.relative_to(source).as_posix())
    return destination


def create_profile(
    profile: Path,
    *,
    driver_port: int | None,
    downloads: Path,
    extra_prefs: dict[str, object] | None = None,
    extra_xpis: list[Path] = (),
) -> Path:
    if profile.exists():
        shutil.rmtree(profile)
    profile.mkdir(parents=True)
    downloads.mkdir(parents=True, exist_ok=True)
    prefs = {**LOOPBACK_ONLY_PREFS, **QUIET_STARTUP_PREFS}
    if driver_port is not None:
        prefs.update(DRIVER_PREFS)
        prefs["honestfirefox.driver.port"] = driver_port
        prefs["browser.download.dir"] = str(downloads)
        build_xpi(profile / "extensions" / f"{EXTENSION_ID}.xpi")
        (profile / "extension-preferences.json").write_text(
            json.dumps({EXTENSION_ID: {"permissions": ["internal:privateBrowsingAllowed"], "origins": []}})
        )
    for xpi in extra_xpis:
        (profile / "extensions").mkdir(exist_ok=True)
        with zipfile.ZipFile(xpi) as archive:
            manifest = json.loads(archive.read("manifest.json"))
        settings = manifest.get("browser_specific_settings") or manifest.get("applications") or {}
        shutil.copy(xpi, profile / "extensions" / f"{settings['gecko']['id']}.xpi")
    prefs.update(extra_prefs or {})
    (profile / "user.js").write_text("\n".join(pref_line(k, v) for k, v in prefs.items()) + "\n")
    return profile


class FixtureServer:
    def __init__(self) -> None:
        self.reports: dict[str, list[Any]] = defaultdict(list)
        self.condition = threading.Condition()
        self.requests: list[str] = []
        self._server = ThreadingHTTPServer(("127.0.0.1", 0), self._handler())
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}"

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()

    def take(self, name: str) -> list[Any]:
        with self.condition:
            items, self.reports[name] = self.reports[name], []
        return items

    def wait_for(self, name: str, timeout: float = 10.0) -> list[Any]:
        deadline = time.monotonic() + timeout
        with self.condition:
            while not self.reports[name] and time.monotonic() < deadline:
                self.condition.wait(deadline - time.monotonic())
            items, self.reports[name] = self.reports[name], []
        return items

    def _handler(self) -> type[BaseHTTPRequestHandler]:
        server = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def _send(self, status: int, body: bytes, content_type: str, extra: dict[str, str] | None = None) -> None:
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                for key, value in (extra or {}).items():
                    self.send_header(key, value)
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:
                server.requests.append(self.path)
                path = self.path.split("?", 1)[0]
                if path.startswith("/download/"):
                    self._send(200, os.urandom(4096), "application/octet-stream",
                               {"Content-Disposition": f'attachment; filename="{path.rsplit("/", 1)[1]}"'})
                    return
                if path.startswith("/page/"):
                    self._send(200, page_set_document(path.rsplit("/", 1)[1]).encode(), "text/html; charset=utf-8")
                    return
                if path == "/data.json":
                    self._send(200, json.dumps({"rows": list(range(200))}).encode(), "application/json")
                    return
                candidate = (FIXTURE_DIR / path.lstrip("/")).resolve()
                if candidate.is_file() and FIXTURE_DIR in candidate.parents:
                    self._send(200, candidate.read_bytes(), "text/html; charset=utf-8")
                    return
                self._send(404, b"not found", "text/plain")

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                body = self.rfile.read(length)
                name = self.path.rsplit("/", 1)[1]
                with server.condition:
                    server.reports[name].append(json.loads(body or b"null"))
                    server.condition.notify_all()
                self._send(204, b"", "text/plain")

        return Handler


PAGE_KINDS = ("article", "form", "table", "clock")


def page_set_document(name: str) -> str:
    index = int(name) if name.isdigit() else 0
    kind = PAGE_KINDS[index % len(PAGE_KINDS)]
    words = " ".join(f"word{(index * 7 + n) % 97}" for n in range(120))
    if kind == "article":
        body = "".join(f"<h2>Section {n}</h2><p>{words}</p>" for n in range(60))
    elif kind == "form":
        body = "<form>" + "".join(
            f'<label>Field {n} <input name="f{n}"></label><br>' for n in range(40)
        ) + "<button>Send</button></form>"
    elif kind == "table":
        body = "<table>" + "".join(
            f"<tr><td>{n}</td><td>item {n}</td><td><a href='#r{n}'>open</a></td></tr>" for n in range(1000)
        ) + "</table>"
    else:
        body = (f"<p>{words}</p><p id='clock'></p><script>setInterval(()=>"
                "{document.getElementById('clock').textContent=new Date().toISOString()},1000)</script>")
    return f"<!doctype html><html><head><meta charset='utf-8'><title>Page {index} {kind}</title></head><body><h1>Page {index}</h1>{body}</body></html>"


class DriverSocket:
    def __init__(self) -> None:
        self.port = 0
        self.hello: dict[str, Any] | None = None
        self.connected = asyncio.Event()
        self._writer: asyncio.StreamWriter | None = None
        self._pending: dict[int, asyncio.Future[Any]] = {}
        self._ids = itertools.count(1)
        self._server: asyncio.Server | None = None
        self.on_binary: Callable[[bytes, float], None] | None = None

    async def start(self) -> int:
        self._server = await asyncio.start_server(self._accept, "127.0.0.1", 0)
        self.port = self._server.sockets[0].getsockname()[1]
        return self.port

    async def stop(self) -> None:
        if self._writer is not None:
            self._writer.close()
        if self._server is not None:
            self._server.close()

    async def call(self, method: str, timeout: float = 60.0, **params: Any) -> Any:
        if self._writer is None:
            raise RuntimeError("extension not connected")
        message_id = next(self._ids)
        future: asyncio.Future[Any] = asyncio.get_running_loop().create_future()
        self._pending[message_id] = future
        self._writer.write(encode_frame(json.dumps({"id": message_id, "method": method, "params": params}).encode()))
        await self._writer.drain()
        return await asyncio.wait_for(future, timeout)

    async def _accept(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        request = await reader.readuntil(b"\r\n\r\n")
        headers = dict(
            line.split(": ", 1) for line in request.decode().split("\r\n")[1:] if ": " in line
        )
        lowered = {key.lower(): value for key, value in headers.items()}
        accept = base64.b64encode(
            hashlib.sha1((lowered["sec-websocket-key"] + WEBSOCKET_GUID).encode()).digest()
        ).decode()
        writer.write(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Accept: {accept}\r\n\r\n".encode()
        )
        await writer.drain()
        self._writer = writer
        try:
            while True:
                opcode, payload = await read_frame(reader)
                if opcode == 8:
                    break
                if opcode == 9:
                    writer.write(encode_frame(payload, opcode=10))
                    continue
                if opcode == 2:
                    if self.on_binary is not None:
                        self.on_binary(payload, time.perf_counter())
                    continue
                message = json.loads(payload)
                if "hello" in message:
                    self.hello = message["hello"]
                    self.connected.set()
                    continue
                future = self._pending.pop(message["id"], None)
                if future is None or future.done():
                    continue
                if "error" in message:
                    future.set_exception(RuntimeError(message["error"]))
                else:
                    future.set_result(message["result"])
        except (asyncio.IncompleteReadError, ConnectionError):
            pass
        finally:
            if self._writer is writer:
                self._writer = None
                self.connected.clear()


def encode_frame(payload: bytes, opcode: int = 1) -> bytes:
    length = len(payload)
    if length < 126:
        header = struct.pack("!BB", 0x80 | opcode, length)
    elif length < 65536:
        header = struct.pack("!BBH", 0x80 | opcode, 126, length)
    else:
        header = struct.pack("!BBQ", 0x80 | opcode, 127, length)
    return header + payload


async def read_frame(reader: asyncio.StreamReader) -> tuple[int, bytes]:
    first, second = await reader.readexactly(2)
    opcode = first & 0x0F
    length = second & 0x7F
    if length == 126:
        (length,) = struct.unpack("!H", await reader.readexactly(2))
    elif length == 127:
        (length,) = struct.unpack("!Q", await reader.readexactly(8))
    mask = await reader.readexactly(4) if second & 0x80 else b"\0\0\0\0"
    data = await reader.readexactly(length)
    if mask == b"\0\0\0\0":
        return opcode, data
    key = (mask * (length // 4 + 1))[:length]
    return opcode, (int.from_bytes(data) ^ int.from_bytes(key)).to_bytes(length)


@dataclass
class Firefox:
    app: Path
    profile: Path
    headless: bool = True
    process: subprocess.Popen[bytes] | None = None
    started_at: float = 0.0
    log_path: Path | None = None
    env: dict[str, str] = field(default_factory=dict)
    extra_args: list[str] = field(default_factory=list)

    @property
    def executable(self) -> Path:
        return self.app / "Contents" / "MacOS" / "firefox"

    def launch(self, url: str = "about:blank") -> None:
        args = [str(self.executable), "-no-remote", "-profile", str(self.profile)]
        if self.headless:
            args.append("-headless")
        args.extend(self.extra_args)
        args.append(url)
        env = {
            "PATH": "/usr/bin:/bin",
            "HOME": os.environ["HOME"],
            "TMPDIR": os.environ.get("TMPDIR", "/tmp"),
            "MOZ_CRASHREPORTER_DISABLE": "1",
            **LAUNCH_ENV,
            **self.env,
        }
        self.started_at = time.monotonic()
        with open(self.log_path or os.devnull, "wb") as log:
            self.process = subprocess.Popen(
                args, env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                start_new_session=True,
            )

    def pids(self) -> list[int]:
        if self.process is None:
            return []
        return process_tree(self.process.pid)

    def stop(self, timeout: float = 15.0) -> None:
        if self.process is None or self.process.poll() is not None:
            return
        self.process.terminate()
        try:
            self.process.wait(timeout)
        except subprocess.TimeoutExpired:
            os.killpg(self.process.pid, signal.SIGKILL)
            self.process.wait(5)


def process_tree(root: int) -> list[int]:
    output = subprocess.run(["ps", "-A", "-o", "pid=,ppid="], capture_output=True, text=True, check=True).stdout
    children: dict[int, list[int]] = defaultdict(list)
    for line in output.splitlines():
        pid, ppid = (int(value) for value in line.split())
        children[ppid].append(pid)
    tree, frontier = [], [root]
    while frontier:
        pid = frontier.pop()
        tree.append(pid)
        frontier.extend(children.get(pid, []))
    return tree


class RusageInfoV2(ctypes.Structure):
    _fields_ = [
        ("ri_uuid", ctypes.c_uint8 * 16),
        ("ri_user_time", ctypes.c_uint64),
        ("ri_system_time", ctypes.c_uint64),
        ("ri_pkg_idle_wkups", ctypes.c_uint64),
        ("ri_interrupt_wkups", ctypes.c_uint64),
        ("ri_pageins", ctypes.c_uint64),
        ("ri_wired_size", ctypes.c_uint64),
        ("ri_resident_size", ctypes.c_uint64),
        ("ri_phys_footprint", ctypes.c_uint64),
        ("ri_proc_start_abstime", ctypes.c_uint64),
        ("ri_proc_exit_abstime", ctypes.c_uint64),
        ("ri_child_user_time", ctypes.c_uint64),
        ("ri_child_system_time", ctypes.c_uint64),
        ("ri_child_pkg_idle_wkups", ctypes.c_uint64),
        ("ri_child_interrupt_wkups", ctypes.c_uint64),
        ("ri_child_pageins", ctypes.c_uint64),
        ("ri_child_elapsed_abstime", ctypes.c_uint64),
        ("ri_diskio_bytesread", ctypes.c_uint64),
        ("ri_diskio_byteswritten", ctypes.c_uint64),
    ]


class MachTimebase(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


_libproc = ctypes.CDLL("/usr/lib/libproc.dylib")
_libc = ctypes.CDLL("/usr/lib/libSystem.dylib")
_timebase = MachTimebase()
_libc.mach_timebase_info(ctypes.byref(_timebase))
NANOS_PER_TICK = _timebase.numer / _timebase.denom


@dataclass
class Usage:
    processes: int
    footprint_bytes: int
    rss_bytes: int
    cpu_seconds: float


def usage(pids: list[int]) -> Usage:
    footprint = rss = 0
    cpu = 0.0
    counted = 0
    for pid in pids:
        info = RusageInfoV2()
        if _libproc.proc_pid_rusage(pid, 2, ctypes.byref(info)) != 0:
            continue
        counted += 1
        footprint += info.ri_phys_footprint
        rss += info.ri_resident_size
        cpu += (info.ri_user_time + info.ri_system_time) * NANOS_PER_TICK / 1e9
    return Usage(counted, footprint, rss, cpu)


def footprint_summary(pids: list[int]) -> int | None:
    if not pids:
        return None
    args = ["footprint", "-f", "bytes"]
    for pid in pids:
        args += ["-p", str(pid)]
    output = subprocess.run(args, capture_output=True, text=True, check=False).stdout
    for line in output.splitlines():
        if line.startswith("Summary Footprint:"):
            return int(line.split()[2])
    totals = [int(line.split("Footprint:")[1].split()[0]) for line in output.splitlines() if " Footprint: " in line]
    return sum(totals) or None


def percentile(values: list[float], fraction: float) -> float:
    ordered = sorted(values)
    if not ordered:
        return float("nan")
    index = min(len(ordered) - 1, max(0, round(fraction * (len(ordered) - 1))))
    return ordered[index]
