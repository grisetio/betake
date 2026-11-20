from __future__ import annotations

import errno
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from collections.abc import Mapping
from dataclasses import asdict, dataclass, field
from pathlib import Path
from unittest import mock

from betake import machine_measure
from betake.machine_identity import MachineIdentityError
from betake.machine_measure import (
    BUILT_IN_DISPLAY,
    COMMAND_TIMEOUT_SECONDS,
    DISPLAYS_COMMAND,
    FONTCONFIG_COMMAND,
    LANGUAGES_COMMAND,
    LOCAL_TIME,
    SCREEN_COMMAND,
    WORKAREA_COMMAND,
    XRANDR_COMMAND,
    MachineMeasureError,
    measure_machine,
)

FIXTURE_ROOT = Path(__file__).resolve().parents[1] / "fixtures" / "machine-measure"
VECTORS_PATH = FIXTURE_ROOT / "cases.json"
RECORDINGS = FIXTURE_ROOT / "recordings"
WRITE_VARIABLE = "BETAKE_WRITE_MACHINE_MEASURE_VECTORS"
MAC = "darwin"
LINUX = "linux"
TIMEOUT = "timeout"
ABSENT = None
UNREADABLE = object()
UNINTENDED = (AttributeError, TypeError, ValueError, ArithmeticError)
LAST_CODE_POINT = sys.maxunicode

PROFILER = DISPLAYS_COMMAND[0]
OSASCRIPT = SCREEN_COMMAND[0]
DEFAULTS = LANGUAGES_COMMAND[0]
FC_LIST = FONTCONFIG_COMMAND[0]
XRANDR = XRANDR_COMMAND[0]
XPROP = WORKAREA_COMMAND[0]

UNDESCRIBED = (
    "macOS did not describe the main display; run betake machine identity again"
)
UNLISTED = "macOS did not list its fonts; run betake machine identity again"
UNPRESENTED_RATIO = (
    "the pixel ratio is not one betake presents; the capture may have been taken"
    " with the page zoomed"
)
NO_REFRESH_RATE = (
    "the X display reports no refresh rate; run betake machine identity again"
)
PROFILER_UNANSWERED = (
    f"{PROFILER} did not answer, so betake cannot measure this machine;"
    " run betake machine identity again"
)


ADVICE = "betake machine identity"
WORDED_ERRORS = frozenset(
    {
        (
            "{tool} is not installed, so betake cannot measure this machine;"
            f" install it, then run {ADVICE}"
        ),
        (
            "{tool} did not answer, so betake cannot measure this machine;"
            f" run {ADVICE} again"
        ),
        UNDESCRIBED,
        (
            "the main display's refresh rate or usable area is unknown; wake the"
            f" display, then run {ADVICE}"
        ),
        UNLISTED,
        NO_REFRESH_RATE,
        (
            "this machine has a display betake can only measure through an X"
            f" display; start betake where DISPLAY reaches it, then run {ADVICE}"
        ),
        (
            "the system names no language; set LANG to a locale such as"
            f" en_US.UTF-8, then run {ADVICE}"
        ),
        (
            f"the system time zone at {LOCAL_TIME} cannot be read; fix it, then"
            f" run {ADVICE}"
        ),
        f"{LOCAL_TIME} names no time zone; set the system time zone, then run {ADVICE}",
        "the screen width is not a whole number a display presents",
        "the screen height is not a whole number a display presents",
        "the available screen left is not a whole number a display presents",
        "the available screen top is not a whole number a display presents",
        "the available screen width is not a whole number a display presents",
    }
)


@dataclass(frozen=True)
class Program:
    stdout: str = ""
    recording: str | None = None
    stdout_hex: str | None = None
    status: int = 0
    failure: str | None = None
    path: str | None = None

    def raw(self) -> bytes:
        if self.recording is not None:
            return (RECORDINGS / self.recording).read_bytes()
        if self.stdout_hex is not None:
            return bytes.fromhex(self.stdout_hex)
        return self.stdout.encode()

    def record(self) -> dict[str, object]:
        record: dict[str, object] = {}
        if self.path is not None:
            record["path"] = self.path
        if self.failure is not None:
            record["failure"] = self.failure
        elif self.recording is not None:
            record["recording"] = self.recording
        elif self.stdout_hex is not None:
            record["stdout_hex"] = self.stdout_hex
        else:
            record["stdout"] = self.stdout
        if self.status:
            record["status"] = self.status
        return record


def found(
    name: str,
    *,
    stdout: str = "",
    recording: str | None = None,
    status: int = 0,
    failure: str | None = None,
) -> Program:
    return Program(
        stdout=stdout,
        recording=recording,
        status=status,
        failure=failure,
        path=f"/usr/bin/{name}",
    )


@dataclass(frozen=True)
class Instead:
    error: str = ""
    runs: int | None = None
    same_as: str | None = None
    kind: str = "measure"

    def record(self, python_runs: int) -> dict[str, object]:
        if self.same_as is not None:
            return {"same_as": self.same_as}
        return {
            "error": self.error,
            "kind": self.kind,
            "runs": python_runs if self.runs is None else self.runs,
        }


@dataclass(frozen=True)
class Case:
    name: str
    platform: str
    programs: Mapping[str, Program]
    environment: Mapping[str, str] = field(default_factory=dict)
    link: str | None = "/var/db/timezone/zoneinfo/Europe/Paris"
    link_unreadable: bool = False
    connectors: tuple[tuple[str, object], ...] = ()
    cores: int = 12
    rust: Instead | None = None


def mac(**changes: Program | None) -> dict[str, Program]:
    programs: dict[str, Program | None] = {
        PROFILER: Program(recording="macos-built-in-display.system_profiler.json"),
        OSASCRIPT: Program(),
        DEFAULTS: Program(recording="macos.languages.txt"),
        **changes,
    }
    return {name: program for name, program in programs.items() if program is not None}


def linux(**changes: Program | None) -> dict[str, Program]:
    programs: dict[str, Program | None] = {
        FC_LIST: found(FC_LIST, recording="linux.fonts.txt"),
        XRANDR: found(XRANDR, recording="linux-two-outputs.xrandr.txt"),
        XPROP: found(XPROP, recording="linux.workarea.txt"),
        **changes,
    }
    return {name: program for name, program in programs.items() if program is not None}


def profiler(resolution: str, pixels: str = "3024 x 1964") -> Program:
    return Program(
        stdout=json.dumps(
            {
                "SPDisplaysDataType": [
                    {
                        "spdisplays_ndrvs": [
                            {
                                "spdisplays_main": "spdisplays_yes",
                                "_spdisplays_pixels": pixels,
                                "_spdisplays_resolution": resolution,
                            }
                        ]
                    }
                ]
            }
        )
    )


X_DISPLAY = {"DISPLAY": ":0", "LANG": "en_US.UTF-8"}
NO_DISPLAY = {"LANG": "en_US.UTF-8"}


@dataclass(frozen=True)
class Scripts:
    screen: Program = Program(recording="macos-built-in-display.screen.json")
    fonts: Program = Program(recording="macos.fonts.json")

    def answer(self, arguments: tuple[str, ...]) -> Program:
        return self.screen if arguments == SCREEN_COMMAND else self.fonts


RECORDED_SCRIPTS = Scripts()


@dataclass(frozen=True)
class MacCase(Case):
    scripts: Scripts = RECORDED_SCRIPTS


def mac_case(
    name: str,
    *,
    scripts: Scripts = RECORDED_SCRIPTS,
    link: str | None = "/var/db/timezone/zoneinfo/Europe/Paris",
    link_unreadable: bool = False,
    rust: Instead | None = None,
    **changes: Program | None,
) -> MacCase:
    return MacCase(
        name,
        MAC,
        mac(**changes),
        link=link,
        link_unreadable=link_unreadable,
        rust=rust,
        scripts=scripts,
    )


def screen(text: str) -> Scripts:
    return Scripts(screen=Program(stdout=text))


def fonts(text: str) -> Scripts:
    return Scripts(fonts=Program(stdout=text))


CASES: tuple[Case, ...] = (
    mac_case("mac-built-in-display"),
    mac_case(
        "mac-external-main-display-beside-the-dock",
        scripts=Scripts(screen=Program(recording="macos-external-display.screen.json")),
        **{PROFILER: Program(recording="macos-external-display.system_profiler.json")},
    ),
    mac_case(
        "mac-without-a-display",
        link="/var/db/timezone/zoneinfo/UTC",
        **{PROFILER: Program(recording="macos-no-display.system_profiler.json")},
    ),
    mac_case(
        "mac-profiler-fails-with-no-output",
        **{PROFILER: Program(status=1)},
    ),
    mac_case(
        "mac-main-display-without-a-size",
        **{PROFILER: profiler("1512 x 982 @ 120.00Hz", pixels="unknown")},
    ),
    mac_case("mac-profiler-cannot-start", **{PROFILER: None}),
    mac_case("mac-profiler-exceeds-the-limit", **{PROFILER: Program(failure=TIMEOUT)}),
    mac_case(
        "mac-osascript-exceeds-the-limit", **{OSASCRIPT: Program(failure=TIMEOUT)}
    ),
    mac_case("mac-profiler-prints-no-json", **{PROFILER: Program(stdout="{")}),
    mac_case("mac-screen-prints-no-json", scripts=screen("execution error")),
    mac_case(
        "mac-display-without-a-refresh-rate",
        **{PROFILER: profiler("1512 x 982")},
    ),
    mac_case(
        "mac-sleeping-display-has-no-usable-area",
        scripts=screen('{"visible":null,"edr":0}'),
    ),
    mac_case(
        "mac-standard-range-display",
        scripts=screen('{"visible":[0,0,1512,950],"edr":1.0}'),
    ),
    mac_case(
        "mac-halves-round-to-the-even-number",
        scripts=screen('{"visible":[0.5,1.5,1509.5,950.5]}'),
        **{PROFILER: profiler("1512 x 982 @ 59.50Hz", pixels="3780 x 2455")},
    ),
    mac_case(
        "mac-oversized-display",
        **{PROFILER: profiler("16384 x 982 @ 60.00Hz")},
    ),
    mac_case(
        "mac-usable-area-above-the-screen",
        scripts=screen('{"visible":[0,100,1512,950],"edr":0}'),
    ),
    mac_case(
        "mac-usable-area-left-of-the-screen",
        scripts=screen('{"visible":[-8,0,1512,950],"edr":0}'),
    ),
    mac_case(
        "mac-unpresentable-ratio",
        rust=Instead(UNPRESENTED_RATIO, runs=2, kind="identity"),
        **{PROFILER: profiler("1512 x 982 @ 120.00Hz", pixels="6048 x 3928")},
    ),
    mac_case(
        "mac-unpresentable-rate",
        **{PROFILER: profiler("1512 x 982 @ 1000.00Hz")},
    ),
    mac_case("mac-fonts-are-no-list", scripts=fonts('{"fonts":[]}')),
    mac_case("mac-fonts-print-no-json", scripts=fonts("execution error")),
    mac_case("mac-fonts-fail-with-no-output", scripts=fonts("")),
    mac_case(
        "mac-font-names-are-checked-sorted-and-distinct",
        scripts=fonts(
            json.dumps(
                [
                    "Zapfino",
                    "Arial",
                    "Arial",
                    "two\nlines",
                    'quoted "name"',
                    "back\\slash",
                    "x" * 64,
                    "y" * 65,
                    "",
                    "é" * 64,
                ]
            )
        ),
    ),
    mac_case(
        "mac-languages-keep-order-and-drop-repeats",
        **{
            DEFAULTS: Program(
                stdout='(\n    "en-GB",\n    fr,\n    "EN-gb",\n    "x",\n'
                '    "zh-Hant-TW" ,\n    "not a tag"\n)\n'
            )
        },
    ),
    mac_case("mac-defaults-fails-with-no-output", **{DEFAULTS: Program(status=1)}),
    mac_case(
        "mac-carriage-returns-end-lines",
        **{DEFAULTS: Program(stdout='(\r\n    "en-US",\r    fr\r\n)\r\n')},
    ),
    mac_case("mac-zone-link-outside-the-zone-database", link="/etc/x"),
    mac_case("mac-zone-link-names-nothing", link="/usr/share/zoneinfo/"),
    mac_case("mac-zone-link-missing", link=None),
    mac_case("mac-zone-is-no-link", link=None, link_unreadable=True),
    mac_case(
        "mac-profiler-prints-a-list",
        rust=Instead(UNDESCRIBED),
        **{PROFILER: Program(stdout="[]")},
    ),
    mac_case(
        "mac-display-list-holds-a-number",
        rust=Instead(UNDESCRIBED),
        **{PROFILER: Program(stdout='{"SPDisplaysDataType":[7]}')},
    ),
    mac_case(
        "mac-display-zero-points-wide",
        rust=Instead(UNDESCRIBED),
        **{PROFILER: profiler("0 x 982 @ 120.00Hz")},
    ),
    mac_case(
        "mac-refresh-rate-with-two-points",
        rust=Instead(UNDESCRIBED),
        **{PROFILER: profiler("1512 x 982 @ 1.2.3Hz")},
    ),
    mac_case(
        "mac-screen-prints-a-list",
        scripts=screen("[]"),
        rust=Instead(UNDESCRIBED),
    ),
    mac_case(
        "mac-usable-area-holds-no-number",
        scripts=screen('{"visible":[0,null,1512,950]}'),
        rust=Instead(UNDESCRIBED),
    ),
    mac_case(
        "mac-usable-area-holds-numbers-as-text",
        scripts=screen('{"visible":["0","0","1512","950"]}'),
        rust=Instead(UNDESCRIBED, runs=2),
    ),
    mac_case(
        "mac-extended-range-as-text",
        scripts=screen('{"visible":[0,0,1512,950],"edr":"16"}'),
        rust=Instead(UNDESCRIBED, runs=2),
    ),
    mac_case(
        "mac-display-size-inside-a-list",
        rust=Instead(same_as="mac-main-display-without-a-size"),
        **{
            PROFILER: Program(
                stdout=json.dumps(
                    {
                        "SPDisplaysDataType": [
                            {
                                "spdisplays_ndrvs": [
                                    {
                                        "spdisplays_main": "spdisplays_yes",
                                        "_spdisplays_pixels": ["3024 x 1964"],
                                        "_spdisplays_resolution": [
                                            "1512 x 982 @ 120.00Hz"
                                        ],
                                    }
                                ]
                            }
                        ]
                    }
                )
            )
        },
    ),
    mac_case(
        "mac-font-list-holds-a-number",
        scripts=fonts('["Arial",7,null]'),
        rust=Instead(UNLISTED, runs=3),
    ),
    mac_case(
        "mac-profiler-prints-bytes-that-are-no-text",
        rust=Instead(PROFILER_UNANSWERED),
        **{PROFILER: Program(stdout_hex="7b22ff227d")},
    ),
    Case("linux-x-display-with-work-area", LINUX, linux(), X_DISPLAY, cores=4),
    Case(
        "linux-x-display-without-xprop",
        LINUX,
        linux(**{XPROP: None}),
        X_DISPLAY,
        link="/etc/zoneinfo/Europe/Berlin",
    ),
    Case(
        "linux-work-area-outside-the-screen",
        LINUX,
        linux(**{XPROP: found(XPROP, stdout="_NET_WORKAREA = 0, 32, 1920, 1080")}),
        X_DISPLAY,
    ),
    Case(
        "linux-work-area-not-set",
        LINUX,
        linux(**{XPROP: found(XPROP, stdout="_NET_WORKAREA:  not found.")}),
        X_DISPLAY,
    ),
    Case(
        "linux-work-area-without-a-size",
        LINUX,
        linux(**{XPROP: found(XPROP, stdout="_NET_WORKAREA = 0, 0, 0, 0")}),
        X_DISPLAY,
    ),
    Case(
        "linux-first-output-when-none-is-primary",
        LINUX,
        linux(
            **{
                XRANDR: found(
                    XRANDR,
                    stdout="Screen 0: minimum 320 x 200\n"
                    "eDP-1 connected 1366x768+0+0 (normal) 309mm x 173mm\n"
                    "   1366x768      60.50*+  40.00\n"
                    "\t1280x720      59.50*\n"
                    "DP-1 connected 2560x1440+1366+0 (normal) 597mm x 336mm\n"
                    "   2560x1440     59.50*\n",
                ),
                XPROP: None,
            }
        ),
        X_DISPLAY,
    ),
    Case(
        "linux-output-without-a-current-rate",
        LINUX,
        linux(
            **{
                XRANDR: found(
                    XRANDR,
                    stdout="HDMI-1 connected primary 1920x1080+0+0\n"
                    "   1920x1080     60.00 +\n",
                )
            }
        ),
        X_DISPLAY,
    ),
    Case(
        "linux-oversized-output",
        LINUX,
        linux(
            **{
                XRANDR: found(
                    XRANDR,
                    stdout="HDMI-1 connected 1920x0+0+0\n   1920x1080     60.00*\n",
                )
            }
        ),
        X_DISPLAY,
    ),
    Case(
        "linux-x-display-with-no-output-and-no-monitor",
        LINUX,
        linux(**{XRANDR: found(XRANDR, stdout="Screen 0: minimum 8 x 8\n")}),
        X_DISPLAY,
        connectors=(("card0-Virtual-1", "connected\n"),),
    ),
    Case("linux-xrandr-missing", LINUX, linux(**{XRANDR: None}), X_DISPLAY),
    Case(
        "linux-xrandr-exceeds-the-limit",
        LINUX,
        linux(**{XRANDR: found(XRANDR, failure=TIMEOUT)}),
        X_DISPLAY,
    ),
    Case(
        "linux-xrandr-fails-with-no-output",
        LINUX,
        linux(**{XRANDR: found(XRANDR, status=1)}),
        X_DISPLAY,
        connectors=(("card0-HDMI-A-1", "connected\n"),),
    ),
    Case("linux-fc-list-missing", LINUX, linux(**{FC_LIST: None}), NO_DISPLAY),
    Case(
        "linux-server-with-a-virtual-console",
        LINUX,
        linux(),
        NO_DISPLAY,
        link=None,
        connectors=(
            ("card0-Virtual-1", "connected\n"),
            ("card0-Writeback-1", "connected\n"),
            ("card0-HDMI-A-1", "disconnected\n"),
            ("card0-DP-1", UNREADABLE),
            ("card0-DP-2", ABSENT),
            ("card1", "connected\n"),
            ("renderD128-1", "connected\n"),
            ("version", ABSENT),
        ),
        cores=4,
    ),
    Case(
        "linux-monitor-without-an-x-display",
        LINUX,
        linux(),
        NO_DISPLAY,
        connectors=(
            ("card1-eDP", "connected\n"),
            ("card0-HDMI-A-1", " connected \n"),
            ("card0-DP-1", "connected\n"),
        ),
    ),
    Case(
        "linux-wayland-without-an-x-display",
        LINUX,
        linux(),
        {"WAYLAND_DISPLAY": "wayland-0", "LANG": "en_US.UTF-8"},
    ),
    Case("linux-unnamed-locale", LINUX, linux(), {"LANG": "C.UTF-8", "DISPLAY": ""}),
    Case(
        "linux-languages-in-preference-order",
        LINUX,
        linux(),
        {
            "LANGUAGE": "fr_CA:en_US::POSIX:C@x:POSIX@x:de_DE.UTF-8@euro:EN-us",
            "LC_MESSAGES": "pt_BR.UTF-8",
            "LANG": "en_US.UTF-8",
        },
    ),
    Case(
        "linux-first-named-locale-variable-wins",
        LINUX,
        linux(),
        {"LC_ALL": "de_DE.UTF-8@euro", "LC_MESSAGES": "", "LANG": "en_US.UTF-8"},
    ),
    Case(
        "linux-font-lines-are-checked-and-distinct",
        LINUX,
        linux(
            **{
                FC_LIST: found(
                    FC_LIST,
                    stdout="\n  DejaVu Sans\nNoto Serif\nDejaVu Sans\nbad\x01name\n"
                    "split\x0bhere\x1cand\x85there done\n",
                )
            }
        ),
        NO_DISPLAY,
    ),
    Case(
        "linux-current-rate-with-two-points",
        LINUX,
        linux(
            **{
                XRANDR: found(
                    XRANDR,
                    stdout="HDMI-1 connected 1920x1080+0+0\n   1920x1080     1.2.3*\n",
                )
            }
        ),
        X_DISPLAY,
        rust=Instead(NO_REFRESH_RATE),
    ),
)

REFUSED_WHEN_MEASURED = frozenset({"mac-unpresentable-ratio"})
COERCED = frozenset(
    {
        "mac-usable-area-holds-numbers-as-text",
        "mac-extended-range-as-text",
        "mac-display-size-inside-a-list",
        "mac-font-list-holds-a-number",
    }
)


def run_case(case: Case) -> tuple[dict[str, object], list[list[str]]]:
    runs: list[list[str]] = []
    by_executable = {
        program.path or name: program for name, program in case.programs.items()
    }

    def which(name: str) -> str | None:
        program = case.programs.get(name)
        return None if program is None else program.path

    def run(
        arguments: tuple[str, ...],
        *,
        capture_output: bool,
        text: bool,
        check: bool,
        timeout: float,
    ) -> subprocess.CompletedProcess[str]:
        assert (capture_output, text, check) == (True, True, False)
        assert timeout == COMMAND_TIMEOUT_SECONDS
        runs.append(list(arguments))
        program = by_executable.get(arguments[0])
        if program is None:
            raise FileNotFoundError(errno.ENOENT, os.strerror(errno.ENOENT))
        if program.failure == TIMEOUT:
            raise subprocess.TimeoutExpired(arguments, timeout)
        if isinstance(case, MacCase) and arguments[0] == OSASCRIPT:
            program = case.scripts.answer(arguments)
        stdout = io.TextIOWrapper(io.BytesIO(program.raw()), encoding="utf-8").read()
        return subprocess.CompletedProcess(arguments, program.status, stdout, "")

    def read_link(_path: Path) -> str:
        if case.link is not None:
            return case.link
        if case.link_unreadable:
            raise OSError(errno.EINVAL, os.strerror(errno.EINVAL))
        raise FileNotFoundError(errno.ENOENT, os.strerror(errno.ENOENT))

    with (
        tempfile.TemporaryDirectory() as scratch,
        mock.patch.object(machine_measure.shutil, "which", which),
        mock.patch.object(machine_measure.subprocess, "run", run),
    ):
        connectors = Path(scratch)
        for name, status in case.connectors:
            if name == "version":
                (connectors / name).write_text("drm 1.1.0\n")
                continue
            (connectors / name).mkdir()
            if status is UNREADABLE:
                (connectors / name / "status").mkdir()
            elif isinstance(status, str):
                (connectors / name / "status").write_text(status)
        try:
            machine = measure_machine(
                case.platform,
                environ=case.environment,
                read_link=read_link,
                connectors=connectors,
                cores=case.cores,
            )
        except MachineIdentityError as error:
            return {
                "error": str(error),
                "kind": "measure"
                if isinstance(error, MachineMeasureError)
                else "identity",
            }, runs
        except UNINTENDED as error:
            return {"raises": type(error).__name__}, runs
    try:
        identity: dict[str, object] = {"record": machine.identity(None).record()}
    except MachineIdentityError as error:
        identity = {"error": str(error)}
    return {"measurement": asdict(machine), "identity": identity}, runs


def program_record(case: Case, name: str, program: Program) -> dict[str, object]:
    if isinstance(case, MacCase) and name == OSASCRIPT and program.failure is None:
        return {
            "scripts": {
                "screen": case.scripts.screen.record(),
                "fonts": case.scripts.fonts.record(),
            }
        }
    return program.record()


def vector(case: Case) -> dict[str, object]:
    python, runs = run_case(case)
    record: dict[str, object] = {
        "name": case.name,
        "platform": case.platform,
        "programs": {
            name: program_record(case, name, program)
            for name, program in case.programs.items()
        },
        "environment": dict(case.environment),
        "local_time": {"link": case.link}
        if case.link is not None
        else {"failure": "unreadable" if case.link_unreadable else "missing"},
        "connectors": [
            {"name": name, "status": status if isinstance(status, str) else None}
            for name, status in case.connectors
        ],
        "cores": case.cores,
        "runs": runs,
        "python": python,
    }
    if case.rust is not None:
        record["rust"] = case.rust.record(len(runs))
    return record


def spaces() -> list[int]:
    return [code for code in range(LAST_CODE_POINT + 1) if chr(code).isspace()]


def line_breaks() -> list[int]:
    return [
        code
        for code in range(LAST_CODE_POINT + 1)
        if len(f"a{chr(code)}b".splitlines()) == 2
    ]


def vectors() -> dict[str, object]:
    return {
        "limit_seconds": COMMAND_TIMEOUT_SECONDS,
        "local_time": str(LOCAL_TIME),
        "screen_script_arguments": list(SCREEN_COMMAND),
        "built_in_display": asdict(BUILT_IN_DISPLAY),
        "python_text": {"spaces": spaces(), "line_breaks": line_breaks()},
        "cases": [vector(case) for case in CASES],
    }


def rendered() -> str:
    return json.dumps(vectors(), indent=2, ensure_ascii=False) + "\n"


def outcomes() -> dict[str, dict[str, object]]:
    return {case.name: run_case(case)[0] for case in CASES}


class MachineMeasureVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_the_python_module_does(self) -> None:
        if os.environ.get(WRITE_VARIABLE) == "1":
            VECTORS_PATH.write_text(rendered(), encoding="utf-8")
        self.assertEqual(
            rendered(),
            VECTORS_PATH.read_text(encoding="utf-8"),
            f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
            "unittest tests.test_machine_measure_vectors",
        )

    def test_every_error_the_module_words_is_recorded(self) -> None:
        names = [case.name for case in CASES]
        self.assertEqual(len(names), len(set(names)))
        texts = {
            str(outcome["error"])
            .replace(PROFILER, "{tool}")
            .replace(OSASCRIPT, "{tool}")
            .replace(XRANDR, "{tool}")
            .replace(FC_LIST, "{tool}")
            for outcome in outcomes().values()
            if "error" in outcome
        }
        self.assertEqual(WORDED_ERRORS, texts)

    def test_rust_differs_only_where_it_is_declared_to(
        self,
    ) -> None:
        raised = {name for name, outcome in outcomes().items() if "raises" in outcome}
        self.assertEqual(
            raised | COERCED | REFUSED_WHEN_MEASURED,
            {case.name for case in CASES if case.rust is not None},
        )
        self.assertFalse(raised & COERCED)
        for name in REFUSED_WHEN_MEASURED:
            self.assertEqual({"error": UNPRESENTED_RATIO}, outcomes()[name]["identity"])
        self.assertEqual(
            {
                "AttributeError",
                "TypeError",
                "ValueError",
                "ZeroDivisionError",
                "UnicodeDecodeError",
            },
            {
                str(outcome["raises"])
                for outcome in outcomes().values()
                if "raises" in outcome
            },
        )


if __name__ == "__main__":
    unittest.main()
