from __future__ import annotations

import contextlib
import itertools
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import zipfile
from collections import defaultdict
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Final, Protocol, Self

from benchmark.efficiency.usage import process_records

REPOSITORY: Final = Path(__file__).resolve().parents[2]
PROBE_DIR: Final = REPOSITORY / "tests" / "firefox_probe"
FIXTURE_DIR: Final = REPOSITORY / "tests" / "firefox_fixtures"
PROBE_ID: Final = "firefox-probe@betake.invalid"
LAUNCH_TIMEOUT_SECONDS: Final = 90.0
LOG_TAIL_CHARS: Final = 4000
STOP_TIMEOUT_SECONDS: Final = 15.0
UNRESOLVABLE_DOMAIN: Final = ".invalid"
PROXY_PORT_PREFS: Final = (
    "network.proxy.http_port",
    "network.proxy.ssl_port",
    "network.proxy.socks_port",
)

LOOPBACK_ONLY_PREFS: Final[Mapping[str, object]] = {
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
    "datareporting.usage.uploadEnabled": False,
    "telemetry.fog.test.localhost_port": -1,
    "toolkit.telemetry.enabled": False,
    "toolkit.telemetry.reportingpolicy.firstRun": False,
    "dom.push.connection.enabled": False,
    "media.gmp-manager.url": "http://127.0.0.1:9/",
    "media.gmp-manager.updateEnabled": False,
    "extensions.systemAddon.update.enabled": False,
    "media.navigator.streams.fake": True,
    "geo.provider.network.url": "",
    "browser.region.network.url": "",
}

QUIET_SERVICE_PREFS: Final[Mapping[str, object]] = {
    **{
        name: value
        for name, value in LOOPBACK_ONLY_PREFS.items()
        if not name.startswith("network.proxy.")
    },
    "network.http.speculative-parallel-limit": 0,
    "browser.urlbar.speculativeConnect.enabled": False,
    "browser.newtabpage.activity-stream.feeds.section.topstories": False,
    "browser.newtabpage.activity-stream.feeds.topsites": False,
    "browser.newtabpage.activity-stream.feeds.weatherfeed": False,
    "browser.newtabpage.activity-stream.newtabWallpapers.enabled": False,
    "browser.newtabpage.activity-stream.showSponsoredTopSites": False,
    "browser.topsites.contile.enabled": False,
    "browser.safebrowsing.provider.mozilla.updateURL": "",
    "browser.safebrowsing.provider.google4.updateURL": "",
    "browser.safebrowsing.provider.google5.updateURL": "",
    "browser.search.update": False,
    "security.OCSP.enabled": 0,
    "security.remote_settings.crlite_filters.enabled": False,
    "security.remote_settings.intermediates.enabled": False,
    "privacy.trackingprotection.enabled": False,
}

QUIET_STARTUP_PREFS: Final[Mapping[str, object]] = {
    "browser.shell.checkDefaultBrowser": False,
    "browser.startup.homepage_override.mstone": "ignore",
    "startup.homepage_welcome_url": "",
    "browser.aboutwelcome.enabled": False,
    "browser.startup.page": 0,
    "browser.newtabpage.enabled": False,
    "browser.sessionstore.resume_from_crash": False,
    "browser.tabs.warnOnClose": False,
    "toolkit.startup.max_resumed_crashes": -1,
    "termsofuse.acceptedVersion": 4,
}

PROBE_PREFS: Final[Mapping[str, object]] = {
    "xpinstall.signatures.required": False,
    "extensions.experiments.enabled": True,
    "extensions.autoDisableScopes": 0,
    "extensions.enabledScopes": 15,
}


def loopback_only_prefs(proxy_port: int) -> dict[str, object]:
    return {
        **LOOPBACK_ONLY_PREFS,
        **dict.fromkeys(PROXY_PORT_PREFS, proxy_port),
        "network.proxy.no_proxies_on": UNRESOLVABLE_DOMAIN,
    }


class FixtureServer:
    def __init__(self, pages: Mapping[str, str] | None = None) -> None:
        self.pages = dict(pages or {})
        self.reports: dict[str, list[Any]] = defaultdict(list)
        self.requests: list[tuple[str, dict[str, str]]] = []
        self.condition = threading.Condition()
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

    def wait_for(self, name: str, timeout: float) -> Any:
        deadline = time.monotonic() + timeout
        with self.condition:
            while not self.reports[name]:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError(f"no {name} report within {timeout:.0f} s")
                self.condition.wait(remaining)
            return self.reports[name][0]

    def latest(self, name: str) -> Any:
        with self.condition:
            return self.reports[name][0] if self.reports[name] else None

    def _handler(self) -> type[BaseHTTPRequestHandler]:
        server = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def _send(self, status: int, body: bytes, content_type: str) -> None:
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:
                path = self.path.split("?", 1)[0]
                with server.condition:
                    server.requests.append((self.path, dict(self.headers.items())))
                if path.startswith("/await/"):
                    value = server.latest(path.removeprefix("/await/"))
                    if value is None:
                        self._send(204, b"", "text/plain")
                    else:
                        self._send(200, json.dumps(value).encode(), "application/json")
                    return
                served = server.pages.get(path.lstrip("/"))
                if served is not None:
                    self._send(200, served.encode(), "text/html; charset=utf-8")
                    return
                fixture = FIXTURE_DIR / path.lstrip("/")
                if path.endswith(".html") and fixture.is_file():
                    self._send(200, fixture.read_bytes(), "text/html; charset=utf-8")
                    return
                self._send(404, b"not found", "text/plain")

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length") or 0)
                body = self.rfile.read(length)
                path = self.path.split("?", 1)[0]
                if path.startswith("/report/"):
                    with server.condition:
                        server.reports[path.removeprefix("/report/")].append(
                            json.loads(body or b"null")
                        )
                        server.condition.notify_all()
                self._send(204, b"", "text/plain")

        return Handler


def pref_line(name: str, value: object) -> str:
    return f"user_pref({json.dumps(name)}, {json.dumps(value)});"


def write_probe_xpi(destination: Path) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(destination, "w", zipfile.ZIP_DEFLATED) as archive:
        for path in sorted(PROBE_DIR.rglob("*")):
            if path.is_file():
                archive.write(path, path.relative_to(PROBE_DIR).as_posix())


def launch_environment(scratch: Path, variables: Mapping[str, str]) -> dict[str, str]:
    home = scratch / "home"
    temporary = scratch / "tmp"
    home.mkdir()
    temporary.mkdir()
    environment = {
        key: value for key, value in os.environ.items() if not key.startswith("MOZ_")
    }
    environment.update(
        {
            "HOME": str(home),
            "CFFIXED_USER_HOME": str(home),
            "TMPDIR": str(temporary),
            "MOZ_CRASHREPORTER_DISABLE": "1",
            "MOZ_DISABLE_SAFE_MODE_KEY": "1",
        }
    )
    environment.update(variables)
    return environment


def process_group_members(group: int) -> list[int]:
    listed = subprocess.run(
        ["pgrep", "-g", str(group)],
        capture_output=True,
        text=True,
        check=False,
    )
    return [int(pid) for pid in listed.stdout.split()]


def stop_process_group(process: subprocess.Popen[bytes]) -> None:
    try:
        os.killpg(process.pid, signal.SIGTERM)
    except (ProcessLookupError, PermissionError):
        pass
    try:
        process.wait(timeout=STOP_TIMEOUT_SECONDS)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=STOP_TIMEOUT_SECONDS)
    deadline = time.monotonic() + STOP_TIMEOUT_SECONDS
    while members := process_group_members(process.pid):
        if time.monotonic() > deadline:
            raise AssertionError(f"browser processes {members} outlived their launch")
        for pid in members:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        time.sleep(0.2)


class LaunchedProcess(Protocol):
    @property
    def pid(self) -> int: ...

    @property
    def parent_pid(self) -> int: ...

    @property
    def command(self) -> str: ...

    @property
    def defunct(self) -> bool: ...


def release_tree_acls(root: Path) -> None:
    if sys.platform == "darwin":
        subprocess.run(
            ["/bin/chmod", "-RN", str(root)], check=False, capture_output=True
        )


def kill_launched_under[Record: LaunchedProcess](
    root: Path, snapshot: Iterable[Record]
) -> tuple[Record, ...]:
    prefixes = tuple({f"{root}/", f"{os.path.realpath(root)}/"})
    records = [record for record in snapshot if not record.defunct]
    children: dict[int, list[Record]] = defaultdict(list)
    for record in records:
        children[record.parent_pid].append(record)
    pending = [
        record
        for record in records
        if any(
            token == "-profile" and following.startswith(prefixes)
            for token, following in itertools.pairwise(record.command.split())
        )
    ]
    found: dict[int, Record] = {}
    while pending:
        record = pending.pop()
        if record.pid not in found:
            found[record.pid] = record
            pending.extend(children[record.pid])
    for record in found.values():
        with contextlib.suppress(ProcessLookupError):
            os.kill(record.pid, signal.SIGKILL)
    return tuple(found.values())


def kill_browsers_launched_under(root: Path) -> None:
    kill_launched_under(root, process_records())


@dataclass(frozen=True)
class BrowserRun:
    reports: dict[str, Any]
    origin: str
    log_text: str = field(repr=False)
    ready_seconds: float = 0.0
    observed: object = None


@dataclass(frozen=True)
class RunningBrowser:
    app: Path
    process: subprocess.Popen[bytes]
    profile: Path
    server: FixtureServer


def launch_prefs(
    base_url: str,
    url: str,
    steps: Sequence[Mapping[str, object]] | None,
    capture: bool,
    probe: Mapping[str, object],
    overrides: Mapping[str, object | None],
) -> dict[str, object]:
    prefs: dict[str, object] = {
        **LOOPBACK_ONLY_PREFS,
        **QUIET_STARTUP_PREFS,
        "termsofuse.acceptedDate": str(int(time.time() * 1000)),
    }
    if steps is not None:
        prefs.update(PROBE_PREFS)
        prefs["betake.probe.config"] = json.dumps(
            {
                **probe,
                "server": base_url,
                "url": url,
                "steps": list(steps),
                "capture": capture,
            }
        )
    for name, value in overrides.items():
        if value is None:
            prefs.pop(name, None)
        else:
            prefs[name] = value
    return prefs


def run_browser(
    app: Path,
    *,
    variables: Mapping[str, str],
    page: str,
    wait_for: str,
    steps: Sequence[Mapping[str, object]] | None,
    capture: bool = False,
    prefs: Mapping[str, object | None] | None = None,
    probe: Mapping[str, object] | None = None,
    profile: Path | None = None,
    during: Callable[[RunningBrowser], object] | None = None,
) -> BrowserRun:
    scratch = Path(tempfile.mkdtemp(prefix="betake-firefox-"))
    try:
        return _run_browser(
            scratch,
            app,
            variables,
            page,
            wait_for,
            steps,
            capture,
            prefs or {},
            probe or {},
            profile,
            during,
        )
    finally:
        subprocess.run(["/bin/chmod", "-RN", str(scratch)], check=False)
        shutil.rmtree(scratch)


def _run_browser(
    scratch: Path,
    app: Path,
    variables: Mapping[str, str],
    page: str,
    wait_for: str,
    steps: Sequence[Mapping[str, object]] | None,
    capture: bool,
    overrides: Mapping[str, object | None],
    probe: Mapping[str, object],
    kept_profile: Path | None,
    during: Callable[[RunningBrowser], object] | None,
) -> BrowserRun:
    with FixtureServer() as server:
        profile = kept_profile or scratch / "profile"
        profile.mkdir(exist_ok=True)
        url = f"{server.base_url}/{page}"
        prefs = launch_prefs(server.base_url, url, steps, capture, probe, overrides)
        arguments = [
            str(app / "Contents" / "MacOS" / "firefox"),
            "-headless",
            "-no-remote",
            "-profile",
            str(profile),
        ]
        if steps is None:
            arguments.append(url)
        else:
            write_probe_xpi(profile / "extensions" / f"{PROBE_ID}.xpi")
        (profile / "user.js").write_text(
            "\n".join(pref_line(name, value) for name, value in prefs.items()) + "\n"
        )
        log_path = scratch / "browser.log"
        observed: object = None
        with log_path.open("wb") as log:
            started = time.monotonic()
            process = subprocess.Popen(
                arguments,
                env=launch_environment(scratch, variables),
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
            try:
                server.wait_for(wait_for, LAUNCH_TIMEOUT_SECONDS)
                ready_seconds = time.monotonic() - started
                if during is not None:
                    observed = during(RunningBrowser(app, process, profile, server))
            except TimeoutError as timeout:
                with server.condition:
                    received = sorted(n for n, v in server.reports.items() if v)
                log_tail = log_path.read_text(errors="replace")[-LOG_TAIL_CHARS:]
                raise TimeoutError(
                    f"{timeout}; received {received}; exit {process.poll()};"
                    f" log tail:\n{log_tail}"
                ) from timeout
            finally:
                stop_process_group(process)
        with server.condition:
            reports = {
                name: values[0] for name, values in server.reports.items() if values
            }
        return BrowserRun(
            reports,
            server.base_url,
            log_path.read_text(errors="replace"),
            ready_seconds,
            observed,
        )
