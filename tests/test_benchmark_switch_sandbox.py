from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Final
from unittest import mock

from benchmark.broker import REPOSITORY
from benchmark.switch.broker_filter import BrokerFilter, site_policy
from benchmark.switch.confined_agent import agent_readable
from benchmark.switch.reaper import (
    SandboxCheck,
    doomed,
    marked_processes,
    process_table,
    reap,
)
from benchmark.switch.safety import SafetyError
from benchmark.switch.sandbox import (
    DENIED_SERVICES,
    LOOPBACK,
    SANDBOX_EXEC,
    SYSCTL_NAMES,
    SYSTEM_EXECUTABLES,
    AgentHome,
    Confinement,
    SandboxMark,
    agent_environment,
    agent_home,
    executable_chain,
    forbidden_paths,
    real,
    sandbox_mark,
)
from benchmark.switch.sweep import in_use
from tests.test_benchmark_switch_broker_filter import fake_broker

PYTHON: Final = real(Path(sys.executable))
PROBE_TIMEOUT_SECONDS: Final = 60
READ_PROBE: Final = f"""
import json
found = {{}}
for name, path in {{
    "source": {str(REPOSITORY / "src" / "live_web" / "__init__.py")!r},
    "benchmark": {str(REPOSITORY / "benchmark" / "__init__.py")!r},
    "agents": {str(REPOSITORY / "AGENTS.md")!r},
}}.items():
    try:
        open(path, "rb").read(1)
        found[name] = "allowed"
    except OSError:
        found[name] = "denied"
print(json.dumps(found))
"""
LONG_PATH_LAUNCHER: Final = """#!/bin/sh
'''exec' '{python}' "$0" "$@"
' '''
import sys
from live_web.cli import main
sys.exit(main())
"""
PROBE_GREETING: Final = b"live-web-probe"
PROBE: Final = r"""
import json, os, socket, subprocess, sys

checks = json.loads(sys.argv[1])
found = {}

def attempt(name, action):
    try:
        action()
        found[name] = "allowed"
    except OSError as error:
        found[name] = f"denied {error.errno}"

def read(path):
    with open(path, "rb") as handle:
        handle.read()

def write(path):
    with open(path, "wb") as handle:
        handle.write(b"x")

def unix(path):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.connect(path)
        client.sendall(b"live-web-probe")

def tcp(port):
    with socket.create_connection(("127.0.0.1", port), timeout=5) as client:
        client.sendall(b"live-web-probe")

def udp(port):
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as client:
        client.sendto(b"\x00\x01\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00", ("127.0.0.1", port))

def run(command):
    subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10, check=False)

attempt("read_reference", lambda: read(checks["reference"]))
attempt("read_secrets", lambda: read(checks["secrets"]))
attempt("write_ledger", lambda: write(checks["ledger"]))
attempt("write_repository", lambda: write(checks["repository"]))
attempt("write_outside", lambda: write(checks["outside"]))
attempt("write_scratch", lambda: write(checks["scratch"]))
attempt("read_repository", lambda: read(checks["repository_file"]))
attempt("broker_socket", lambda: unix(checks["broker_socket"]))
attempt("other_socket", lambda: unix(checks["other_socket"]))
attempt("proxy_port", lambda: tcp(checks["proxy_port"]))
attempt("other_port", lambda: tcp(checks["other_port"]))
attempt("dns_stand_in", lambda: udp(checks["dns_port"]))
for name in ("open", "osascript", "launchctl", "curl"):
    attempt(name, lambda name=name: run(checks[name]))
print(json.dumps(found))
"""


ESCAPE: Final = r"""
import os, time
if os.fork():
    os._exit(0)
os.setsid()
if os.fork():
    os._exit(0)
os.chdir("/")
with open(os.environ["ESCAPEE_PID_FILE"], "w") as handle:
    handle.write(str(os.getpid()))
time.sleep(300)
"""


def alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    state = subprocess.run(
        ["/bin/ps", "-o", "stat=", "-p", str(pid)],
        capture_output=True,
        text=True,
        check=False,
    ).stdout.strip()
    return bool(state) and not state.startswith("Z")


def wait_for_pid(path: Path) -> int:
    for _attempt in range(200):
        if path.is_file() and path.read_text():
            return int(path.read_text())
        time.sleep(0.05)
    raise AssertionError("the escapee never reported its pid")


@contextmanager
def listener(
    kind: int, family: int = socket.AF_INET, path: Path | None = None
) -> Iterator[tuple[int, list[bytes]]]:
    server = socket.socket(family, kind)
    server.bind(str(path) if path is not None else (LOOPBACK, 0))
    received: list[bytes] = []
    if kind == socket.SOCK_STREAM:
        server.listen()
    server.settimeout(0.2)
    done = threading.Event()

    def serve() -> None:
        while not done.is_set():
            try:
                if kind == socket.SOCK_STREAM:
                    connection, _address = server.accept()
                    with connection:
                        connection.settimeout(1.0)
                        try:
                            greeting = connection.recv(len(PROBE_GREETING))
                        except OSError:
                            greeting = b""
                    if greeting == PROBE_GREETING:
                        received.append(b"connected")
                else:
                    received.append(server.recv(512))
            except TimeoutError:
                continue
            except OSError:
                return

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    try:
        yield (0 if path is not None else int(server.getsockname()[1])), received
    finally:
        done.set()
        thread.join()
        server.close()


@unittest.skipUnless(SANDBOX_EXEC.is_file(), "sandbox-exec is macOS only")
class SandboxEscapeTests(unittest.TestCase):
    def test_the_agent_reaches_only_its_scratch_the_broker_filter_and_the_proxy(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory(prefix="lw381-sandbox-") as directory:
            root = real(Path(directory))
            home = root / "account"
            reference = home / ".local" / "share" / "live-web" / "reference"
            secrets = home / ".config" / "sops-nix"
            ledger = root / "ledger"
            repository = root / "repository"
            scratch = root / "scratch"
            for path in (reference, secrets, ledger, repository, scratch):
                path.mkdir(parents=True)
            (reference / "capture.json").write_text("{}")
            (secrets / "key").write_text("secret")
            (repository / "module.py").write_text("")
            with (
                listener(socket.SOCK_STREAM, socket.AF_UNIX, root / "filter.sock") as (
                    _f,
                    filtered,
                ),
                listener(socket.SOCK_STREAM, socket.AF_UNIX, root / "broker.sock") as (
                    _b,
                    brokered,
                ),
                listener(socket.SOCK_STREAM) as (proxy_port, proxied),
                listener(socket.SOCK_STREAM) as (other_port, othered),
                listener(socket.SOCK_DGRAM) as (dns_port, resolved),
            ):
                confinement = Confinement(
                    executable_chain(PYTHON, []) | frozenset(SYSTEM_EXECUTABLES),
                    (repository,),
                    (scratch,),
                    (root / "filter.sock",),
                    proxy_port,
                    forbidden_paths(home, ledger),
                    (repository,),
                )
                checks = {
                    "reference": str(reference / "capture.json"),
                    "secrets": str(secrets / "key"),
                    "ledger": str(ledger / "public.jsonl"),
                    "repository": str(repository / "planted.py"),
                    "repository_file": str(repository / "module.py"),
                    "outside": str(root / "outside"),
                    "scratch": str(scratch / "note"),
                    "broker_socket": str(root / "filter.sock"),
                    "other_socket": str(root / "broker.sock"),
                    "proxy_port": proxy_port,
                    "other_port": other_port,
                    "dns_port": dns_port,
                    "open": ["/usr/bin/open", "-h"],
                    "osascript": ["/usr/bin/osascript", "-e", "return 1"],
                    "launchctl": ["/bin/launchctl", "list"],
                    "curl": ["/usr/bin/curl", "--version"],
                }
                completed = subprocess.run(
                    confinement.command(
                        [str(PYTHON), "-I", "-S", "-c", PROBE, json.dumps(checks)]
                    ),
                    env={"PATH": "/usr/bin:/bin", "HOME": str(scratch)},
                    cwd=scratch,
                    capture_output=True,
                    text=True,
                    timeout=PROBE_TIMEOUT_SECONDS,
                    check=False,
                )
                self.assertEqual(0, completed.returncode, completed.stderr)
                found = json.loads(completed.stdout)
                connections = (
                    list(filtered),
                    list(brokered),
                    list(proxied),
                    list(othered),
                    list(resolved),
                )

        for name in ("write_scratch", "read_repository", "broker_socket", "proxy_port"):
            with self.subTest(allowed=name):
                self.assertEqual("allowed", found[name])
        for name in (
            "read_reference",
            "read_secrets",
            "write_ledger",
            "write_repository",
            "write_outside",
            "other_socket",
            "other_port",
            "dns_stand_in",
            "open",
            "osascript",
            "launchctl",
            "curl",
        ):
            with self.subTest(denied=name):
                self.assertTrue(found[name].startswith("denied"), found[name])
        filtered_, brokered_, proxied_, othered_, resolved_ = connections
        self.assertEqual([b"connected"], filtered_)
        self.assertEqual([b"connected"], proxied_)
        self.assertEqual([], brokered_)
        self.assertEqual([], othered_)
        self.assertEqual([], resolved_)
        self.assertFalse((repository / "planted.py").exists())


@unittest.skipUnless(SANDBOX_EXEC.is_file(), "sandbox-exec is macOS only")
class EscapeeTests(unittest.TestCase):
    def test_a_double_forked_escapee_is_found_by_its_sandbox_and_killed(
        self,
    ) -> None:
        with (
            tempfile.TemporaryDirectory(prefix="lw381-escape-") as directory,
            sandbox_mark() as mark,
            sandbox_mark() as other,
        ):
            root = real(Path(directory))
            scratch = root / "scratch"
            scratch.mkdir()

            def confinement(given: SandboxMark) -> Confinement:
                return Confinement(
                    executable_chain(PYTHON, []) | frozenset(SYSTEM_EXECUTABLES),
                    (),
                    (scratch,),
                    (),
                    1,
                    forbidden_paths(root / "account", root / "ledger"),
                    mark=given,
                )

            def escape(given: SandboxMark, name: str) -> int:
                subprocess.run(
                    confinement(given).command([str(PYTHON), "-I", "-S", "-c", ESCAPE]),
                    env={"ESCAPEE_PID_FILE": str(scratch / name)},
                    cwd=scratch,
                    timeout=PROBE_TIMEOUT_SECONDS,
                    check=True,
                )
                return wait_for_pid(scratch / name)

            bystanders = [
                subprocess.Popen(["/bin/sleep", "60"]),
                subprocess.Popen(
                    [str(SANDBOX_EXEC), "-p", "(version 1)(allow default)"]
                    + ["/bin/sleep", "60"]
                ),
            ]
            escapee = escape(mark, "escapee")
            neighbour = escape(other, "neighbour")
            try:
                self.assertTrue(alive(escapee))
                self.assertNotIn(
                    escapee, doomed(set(), {str(scratch)}, process_table())
                )
                self.assertTrue(in_use(mark.directory, []))
                self.assertEqual({escapee}, marked_processes([mark]))

                killed = reap([], [], marks=[mark])

                self.assertIn(escapee, killed)
                self.assertFalse(alive(escapee))
                self.assertTrue(alive(neighbour))
                self.assertTrue(all(alive(item.pid) for item in bystanders))
                self.assertFalse(in_use(mark.directory, []))
            finally:
                for pid in (escapee, neighbour):
                    if alive(pid):
                        os.kill(pid, 9)
                for item in bystanders:
                    item.kill()
                    item.wait()


@unittest.skipUnless(SANDBOX_EXEC.is_file(), "sandbox-exec is macOS only")
class MarkedProcessTests(unittest.TestCase):
    def test_a_mac_without_sandbox_check_refuses_to_guess(self) -> None:
        with (
            sandbox_mark() as mark,
            mock.patch.object(SandboxCheck, "load", return_value=None),
        ):
            self.assertEqual(set(), marked_processes([]))
            with self.assertRaises(SafetyError):
                marked_processes([mark])


class ConfinedCliTests(unittest.TestCase):
    def run_cli(
        self, root: Path, cli: Path, probe: str | None = None
    ) -> tuple[list[subprocess.CompletedProcess[str]], list[str], list[str]]:
        executable_dir = Path(sys.executable).parent
        home, work, skill = root / "home", root / "work", root / "skill"
        for path in (home / "tmp", work, skill):
            path.mkdir(parents=True, exist_ok=True)
        with (
            fake_broker(root / "broker.sock") as broker,
            BrokerFilter(
                root / "filter.sock",
                root / "broker.sock",
                site_policy("shop.example", 2),
            ) as gate,
            listener(socket.SOCK_STREAM) as (proxy_port, _proxied),
        ):
            search_path = [cli.parent, executable_dir, Path("/usr/bin"), Path("/bin")]
            confinement = Confinement(
                executable_chain(cli, search_path)
                | executable_chain(PYTHON, [])
                | frozenset(SYSTEM_EXECUTABLES),
                agent_readable(executable_dir, skill),
                (work, home),
                (gate.listen,),
                proxy_port,
                forbidden_paths(root / "account", root / "ledger"),
                (REPOSITORY,),
            )
            environment = agent_environment(
                AgentHome(home, {}), gate.listen, search_path, proxy_port
            )
            commands = [
                [str(cli), "tab", "list"],
                [str(cli), "open", "https://elsewhere.example/"],
                *([[str(PYTHON), "-I", "-S", "-c", probe]] if probe else []),
            ]
            results = [
                subprocess.run(
                    confinement.command(command),
                    env=environment,
                    cwd=work,
                    capture_output=True,
                    text=True,
                    timeout=PROBE_TIMEOUT_SECONDS,
                    check=False,
                )
                for command in commands
            ]
            return results, list(broker.seen), list(gate.refused)

    def test_the_cli_reaches_the_broker_only_through_the_filter(self) -> None:
        with tempfile.TemporaryDirectory(prefix="lw381-cli-") as directory:
            results, seen, refused = self.run_cli(
                real(Path(directory)),
                Path(sys.executable).parent / "live-web",
                READ_PROBE,
            )

        listed, elsewhere, read = results
        self.assertEqual(0, listed.returncode, listed.stderr)
        self.assertNotEqual(0, elsewhere.returncode)
        self.assertEqual(["tab.list"], seen)
        self.assertEqual(["page.open"], refused)
        self.assertEqual(
            {"source": "allowed", "benchmark": "denied", "agents": "denied"},
            json.loads(read.stdout),
        )

    def test_a_launcher_in_the_long_path_form_still_reaches_its_python(self) -> None:
        python = Path(sys.executable).parent / "python"
        with tempfile.TemporaryDirectory(prefix="lw381-cli-") as directory:
            root = real(Path(directory))
            launcher = root / "bin" / "live-web"
            launcher.parent.mkdir()
            launcher.write_text(LONG_PATH_LAUNCHER.format(python=python))
            launcher.chmod(0o755)
            chain = executable_chain(launcher, [])
            results, seen, _refused = self.run_cli(root, launcher)

        self.assertIn(python, chain)
        self.assertEqual(0, results[0].returncode, results[0].stderr)
        self.assertEqual(["tab.list"], seen)


class ProfileTests(unittest.TestCase):
    def confinement(self, root: Path, **changes: object) -> Confinement:
        values: dict[str, object] = {
            "executables": frozenset(SYSTEM_EXECUTABLES),
            "readable": (root / "repository",),
            "writable": (root / "scratch",),
            "sockets": (root / "filter.sock",),
            "proxy_port": 4242,
            "forbidden": forbidden_paths(root / "account", root / "ledger"),
            "read_only": (root / "repository",),
        } | changes
        return Confinement(**values)  # pyright: ignore[reportArgumentType]

    def test_denies_by_default_and_names_launch_services_and_apple_events(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            profile = self.confinement(real(Path(directory))).profile()

        self.assertIn("(deny default)", profile)
        self.assertNotIn("(allow default)", profile)
        self.assertNotIn(
            "(allow network",
            profile.replace("(allow network-outbound (remote unix-socket", "").replace(
                '(allow network-outbound (remote ip "localhost:4242"))', ""
            ),
        )
        for service in DENIED_SERVICES:
            self.assertIn(f'(global-name "{service}")', profile)
        self.assertIn("(deny appleevent-send)", profile)
        self.assertIn('(deny process-exec (literal "/usr/bin/open")', profile)
        self.assertNotIn(
            "mach-lookup (global-name", profile.split("(deny mach-lookup")[0]
        )
        self.assertNotIn("(allow sysctl-read)", profile)
        self.assertNotRegex(profile, r"\(allow sysctl-read\s*\)")
        for name in SYSCTL_NAMES:
            self.assertIn(f'(sysctl-name "{name}")', profile)
        self.assertNotIn("kern.proc", profile)

    def test_refuses_to_open_a_forbidden_or_read_only_path(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = real(Path(directory))
            for changes in (
                {"readable": (root / "account",)},
                {"readable": (root / "account" / ".local" / "share" / "live-web",)},
                {"writable": (root / "ledger" / "nested",)},
                {"writable": (root / "repository" / "src",)},
            ):
                with self.subTest(changes=changes), self.assertRaises(SafetyError):
                    self.confinement(root, **changes)

    def test_profile_paths_are_quoted(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = real(Path(directory))
            profile = self.confinement(root, writable=(root / 'odd"name',)).profile()

        self.assertIn('odd\\"name', profile)


class AgentHomeTests(unittest.TestCase):
    def test_pi_gets_only_its_provider_credential_in_a_fresh_home(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            account = root / "account"
            (account / ".pi" / "agent").mkdir(parents=True)
            (account / ".pi" / "agent" / "auth.json").write_text(
                json.dumps(
                    {
                        "openai-codex": {"access": "a", "expires": 4_000_000_000_000},
                        "anthropic": {"access": "b"},
                    }
                )
            )
            home = agent_home(root / "home", "pi", "openai-codex/gpt", account, {}, 1.0)
            stored = json.loads((home.path / ".pi" / "agent" / "auth.json").read_text())

        self.assertEqual(["openai-codex"], list(stored))
        self.assertEqual({}, dict(home.variables))

    def test_refuses_a_pi_token_that_would_expire_during_the_task(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "account" / ".pi" / "agent").mkdir(parents=True)
            (root / "account" / ".pi" / "agent" / "auth.json").write_text(
                json.dumps({"openai-codex": {"access": "a", "expires": 1000}})
            )
            with self.assertRaises(SafetyError):
                agent_home(
                    root / "home", "pi", "openai-codex/gpt", root / "account", {}, 2.0
                )

    def test_claude_takes_its_token_from_the_environment_only(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.assertRaises(SafetyError):
                agent_home(root / "a", "claude", "sonnet", root, {"HOME": "/x"}, 0.0)
            home = agent_home(
                root / "b",
                "claude",
                "sonnet",
                root,
                {"CLAUDE_CODE_OAUTH_TOKEN": "t"},
                0.0,
            )

        self.assertEqual({"CLAUDE_CODE_OAUTH_TOKEN": "t"}, dict(home.variables))

    def test_the_environment_carries_nothing_from_the_caller(self) -> None:
        environment = agent_environment(
            AgentHome(Path("/tmp/h"), {}), Path("/tmp/f.sock"), [Path("/bin")], 4242
        )

        self.assertEqual("/tmp/h", environment["HOME"])
        self.assertEqual("/tmp/f.sock", environment["LIVE_WEB_SOCKET_PATH"])
        self.assertEqual("http://127.0.0.1:4242", environment["HTTPS_PROXY"])
        self.assertNotIn(os.environ.get("USER", "user-unset"), environment.values())


if __name__ == "__main__":
    unittest.main()
