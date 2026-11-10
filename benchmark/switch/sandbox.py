from __future__ import annotations

import json
import os
import re
import shutil
import tempfile
from collections.abc import Iterable, Iterator, Mapping, Sequence
from contextlib import contextmanager
from dataclasses import dataclass, field
from pathlib import Path
from typing import Final

from benchmark.switch.safety import SafetyError
from live_web.protected_fs import ensure_private_directory, replace_private_file

SANDBOX_EXEC: Final = Path("/usr/bin/sandbox-exec")
LOOPBACK: Final = "127.0.0.1"
SYSTEM_SHELL: Final = Path("/bin/bash")
SYSTEM_EXECUTABLES: Final = (SYSTEM_SHELL, Path("/bin/sh"), Path("/usr/bin/env"))
SYSTEM_READABLE: Final = (
    Path("/System"),
    Path("/Library/Apple"),
    Path("/usr/lib"),
    Path("/usr/share"),
    Path("/private/var/db/timezone"),
    Path("/nix/store"),
)
SYSTEM_READABLE_FILES: Final = (
    Path("/private/etc/localtime"),
    Path("/dev/random"),
    Path("/dev/urandom"),
)
DEVICES: Final = (Path("/dev/null"), Path("/dev/zero"))
HOMEBREW: Final = Path("/opt/homebrew")
HOMEBREW_READABLE: Final = (
    HOMEBREW / "Cellar",
    HOMEBREW / "opt",
    HOMEBREW / "lib",
    HOMEBREW / "etc" / "openssl@3",
)
DENIED_EXECUTABLES: Final = (
    Path("/usr/bin/open"),
    Path("/usr/bin/osascript"),
    Path("/bin/launchctl"),
    Path("/usr/bin/security"),
)
DENIED_SERVICES: Final = (
    "com.apple.coreservices.launchservicesd",
    "com.apple.lsd.mapdb",
    "com.apple.lsd.modifydb",
    "com.apple.dnssd.service",
    "com.apple.SecurityServer",
    "com.apple.coreservices.appleevents",
)
LOOKUP_SERVICES: Final[tuple[str, ...]] = ()
SCRIPT_SCAN_BYTES: Final = 1 << 20
CHAIN_DEPTH: Final = 8
WRAPPED_NAMES: Final = (".{}-wrapped", ".{}-unwrapped")
SHEBANG: Final = re.compile(rb"\A#!\s*(\S+)(?:[ \t]+(\S+))?")
EXEC_TARGET: Final = re.compile(rb"\bexec'?\s+[\"']?(/[^\"'\s]+)")
C_WRAPPER_TARGET: Final = re.compile(rb"makeCWrapper '(/[^']+)'")
PROXY_VARIABLES: Final = (
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "https_proxy",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
)
QUIET_VARIABLES: Final = {
    "NODE_USE_ENV_PROXY": "1",
    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
    "DISABLE_AUTOUPDATER": "1",
    "PI_SKIP_VERSION_CHECK": "1",
    "NO_COLOR": "1",
}
PI_AUTH: Final = Path(".pi") / "agent" / "auth.json"
CLAUDE_STATE: Final = Path(".claude.json")
CLAUDE_TOKEN_VARIABLES: Final = ("CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_API_KEY")
MILLISECONDS: Final = 1000
MARK_PREFIX: Final = "lw381-mark-"
SYSCTL_NAMES: Final = (
    "hw.machine",
    "hw.memsize",
    "hw.ncpu",
    "hw.pagesize_compat",
    "kern.boottime",
    "kern.hostname",
    "kern.osrelease",
    "kern.ostype",
    "kern.version",
    "machdep.cpu.brand_string",
    "vm.loadavg",
)
SYSCTL_PREFIXES: Final = ("hw.optional.",)


def real(path: Path) -> Path:
    return Path(os.path.realpath(path))


def inside(path: Path, directory: Path) -> bool:
    return path == directory or directory in path.parents


def install_readable(executables: Iterable[Path]) -> tuple[Path, ...]:
    if any(
        inside(path, HOMEBREW) or inside(real(path), HOMEBREW) for path in executables
    ):
        return HOMEBREW_READABLE
    return ()


def forbidden_paths(home: Path, ledger_root: Path) -> tuple[Path, ...]:
    return (
        home / ".config" / "sops-nix",
        home / ".local" / "share" / "live-web",
        home / ".local" / "share" / "agent-browser",
        home / ".ssh",
        home / ".gnupg",
        home / ".pi",
        home / ".claude",
        home / CLAUDE_STATE,
        home / "Library",
        ledger_root,
    )


def sbpl_string(text: str) -> str:
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'


def _filters(kind: str, paths: Iterable[Path]) -> str:
    return " ".join(f"({kind} {sbpl_string(str(path))})" for path in paths)


def _ancestors(paths: Iterable[Path]) -> list[Path]:
    found: set[Path] = set()
    for path in paths:
        found.update(path.parents)
    return sorted(found)


@dataclass(frozen=True)
class SandboxMark:
    directory: Path

    @property
    def marker(self) -> Path:
        return self.directory / "marker"

    @property
    def decoy(self) -> Path:
        return self.directory / "decoy"

    def make(self) -> None:
        self.marker.touch(0o600)
        self.decoy.touch(0o600)


@contextmanager
def sandbox_mark() -> Iterator[SandboxMark]:
    mark = SandboxMark(real(Path(tempfile.mkdtemp(prefix=MARK_PREFIX))))
    try:
        mark.make()
        yield mark
    finally:
        shutil.rmtree(mark.directory, ignore_errors=True)


@dataclass(frozen=True)
class Confinement:
    executables: frozenset[Path]
    readable: tuple[Path, ...]
    writable: tuple[Path, ...]
    sockets: tuple[Path, ...]
    proxy_port: int
    forbidden: tuple[Path, ...]
    read_only: tuple[Path, ...] = field(default=())
    mark: SandboxMark | None = None

    def __post_init__(self) -> None:
        for path in (*self.readable, *self.writable):
            for denied in self.forbidden:
                if inside(real(path), real(denied)) or inside(real(denied), real(path)):
                    raise SafetyError(
                        f"the sandbox would reach {denied} through {path}"
                    )
        for path in self.writable:
            for kept in self.read_only:
                if inside(real(kept), real(path)) or inside(real(path), real(kept)):
                    raise SafetyError(f"the sandbox would let the agent write {kept}")

    def profile(self) -> str:
        executables = sorted(
            {real(path) for path in self.executables} | set(self.executables)
        )
        readable = [real(path) for path in self.readable]
        writable = [real(path) for path in self.writable]
        sockets = [real(path) for path in self.sockets]
        system = [real(path) for path in SYSTEM_READABLE]
        files = sorted(
            {real(path) for path in SYSTEM_READABLE_FILES}
            | set(SYSTEM_READABLE_FILES)
            | ({self.mark.marker} if self.mark is not None else set())
        )
        reached = [*readable, *writable, *sockets, *system, *files, *executables]
        rules = [
            ("allow process-exec", "literal", executables),
            ("allow file-read-metadata", "literal", _ancestors(reached)),
            ("allow file-read* file-map-executable", "subpath", [*system, *readable]),
            ("allow file-read* file-map-executable", "literal", [*files, *executables]),
            ("allow file-read* file-write-data", "literal", list(DEVICES)),
            ("allow file-read* file-write*", "subpath", writable),
            (
                "deny file-read* file-write*",
                "subpath",
                [real(p) for p in self.forbidden],
            ),
            ("deny file-write*", "subpath", [real(path) for path in self.read_only]),
            ("deny process-exec", "literal", list(DENIED_EXECUTABLES)),
        ]
        lines = [
            "(version 1)",
            "(deny default)",
            "(allow process-fork)",
            "(allow sysctl-read "
            + " ".join(f"(sysctl-name {sbpl_string(name)})" for name in SYSCTL_NAMES)
            + " "
            + " ".join(
                f"(sysctl-name-prefix {sbpl_string(prefix)})"
                for prefix in SYSCTL_PREFIXES
            )
            + ")",
            '(allow file-read* (literal "/"))',
        ]
        for action, kind, paths in rules[:6]:
            if paths:
                lines.append(f"({action} {_filters(kind, paths)})")
        if LOOKUP_SERVICES:
            names = " ".join(
                f"(global-name {sbpl_string(name)})" for name in LOOKUP_SERVICES
            )
            lines.append(f"(allow mach-lookup {names})")
        lines += [
            "(allow network-outbound (remote unix-socket (path-literal "
            f"{sbpl_string(str(path))})))"
            for path in sockets
        ]
        lines.append(
            f'(allow network-outbound (remote ip "localhost:{int(self.proxy_port)}"))'
        )
        for action, kind, paths in rules[6:]:
            if paths:
                lines.append(f"({action} {_filters(kind, paths)})")
        lines += [
            "(deny mach-lookup "
            + " ".join(f"(global-name {sbpl_string(name)})" for name in DENIED_SERVICES)
            + ")",
            "(deny appleevent-send)",
        ]
        return "\n".join(lines)

    def command(self, command: Sequence[str]) -> list[str]:
        return [str(SANDBOX_EXEC), "-p", self.profile(), *command]


def _script_head(path: Path) -> bytes:
    try:
        with path.open("rb") as handle:
            return handle.read(SCRIPT_SCAN_BYTES)
    except OSError:
        return b""


def _which(name: str, search_path: Sequence[Path]) -> Path | None:
    found = shutil.which(name, path=os.pathsep.join(str(item) for item in search_path))
    return None if found is None else Path(found)


def executable_chain(executable: Path, search_path: Sequence[Path]) -> frozenset[Path]:
    found: set[Path] = set()
    pending = [(executable, 0)]
    while pending:
        path, depth = pending.pop()
        if path in found or depth > CHAIN_DEPTH:
            continue
        found.update({path, real(path)})
        for wrapped in WRAPPED_NAMES:
            sibling = real(path).with_name(wrapped.format(real(path).name))
            if sibling.is_file():
                pending.append((sibling, depth + 1))
        head = _script_head(real(path))
        for target in C_WRAPPER_TARGET.findall(head):
            pending.append((Path(target.decode()), depth + 1))
        shebang = SHEBANG.match(head)
        if shebang is None:
            continue
        interpreter = Path(shebang.group(1).decode())
        pending.append((interpreter, depth + 1))
        if interpreter.name == "env" and shebang.group(2):
            named = _which(shebang.group(2).decode(), search_path)
            if named is not None:
                pending.append((named, depth + 1))
        for target in EXEC_TARGET.findall(head):
            pending.append((Path(target.decode()), depth + 1))
    return frozenset(found)


@dataclass(frozen=True)
class AgentHome:
    path: Path
    variables: Mapping[str, str]

    @property
    def temporary(self) -> Path:
        return self.path / "tmp"


def pi_provider(model: str) -> str:
    provider, separator, _name = model.partition("/")
    if not separator or not provider:
        raise SafetyError(
            "a confined Pi run needs the model as provider/model, so only that "
            "provider's credential is copied"
        )
    return provider


def _pi_credential(real_home: Path, provider: str, deadline: float) -> object:
    try:
        stored = json.loads((real_home / PI_AUTH).read_text("utf-8"))
    except (OSError, ValueError) as error:
        raise SafetyError("Pi's credential file is unreadable") from error
    entry = stored.get(provider) if isinstance(stored, dict) else None
    if not isinstance(entry, dict):
        raise SafetyError(f"Pi holds no credential for {provider}")
    expires = entry.get("expires")
    if isinstance(expires, int | float) and expires / MILLISECONDS < deadline:
        raise SafetyError(
            f"Pi's {provider} token expires before this task could end; refresh it "
            "outside the benchmark first, so the copy never rotates it"
        )
    return entry


def agent_home(
    directory: Path,
    harness: str,
    model: str,
    real_home: Path,
    inherited: Mapping[str, str],
    deadline: float,
) -> AgentHome:
    ensure_private_directory(directory)
    ensure_private_directory(directory / "tmp")
    if harness == "pi":
        provider = pi_provider(model)
        ensure_private_directory(directory / PI_AUTH.parent.parent)
        ensure_private_directory(directory / PI_AUTH.parent)
        credential = _pi_credential(real_home, provider, deadline)
        replace_private_file(
            directory / PI_AUTH, json.dumps({provider: credential}).encode()
        )
        return AgentHome(directory, {})
    tokens = {
        name: inherited[name] for name in CLAUDE_TOKEN_VARIABLES if inherited.get(name)
    }
    if not tokens:
        raise SafetyError(
            "a confined Claude Code run takes its credential from "
            + " or ".join(CLAUDE_TOKEN_VARIABLES)
            + "; it never reads the keychain"
        )
    replace_private_file(
        directory / CLAUDE_STATE, json.dumps({"hasCompletedOnboarding": True}).encode()
    )
    return AgentHome(directory, tokens)


def agent_environment(
    home: AgentHome,
    socket_path: Path,
    search_path: Sequence[Path],
    proxy_port: int,
) -> dict[str, str]:
    address = f"http://{LOOPBACK}:{proxy_port}"
    return {
        "HOME": str(home.path),
        "TMPDIR": str(home.temporary),
        "XDG_CONFIG_HOME": str(home.path / ".config"),
        "XDG_CACHE_HOME": str(home.path / ".cache"),
        "XDG_DATA_HOME": str(home.path / ".local" / "share"),
        "XDG_STATE_HOME": str(home.path / ".local" / "state"),
        "PATH": os.pathsep.join(str(path) for path in search_path),
        "SHELL": str(SYSTEM_SHELL),
        "LANG": "en_US.UTF-8",
        "LIVE_WEB_SOCKET_PATH": str(socket_path),
        **dict.fromkeys(PROXY_VARIABLES, address),
        **QUIET_VARIABLES,
        **home.variables,
    }
