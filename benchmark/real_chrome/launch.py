from __future__ import annotations

import plistlib
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path

CHROME_APP = Path("/Applications/Google Chrome.app")
CHROME_BINARY = CHROME_APP / "Contents" / "MacOS" / "Google Chrome"
PIPE_SWITCHES = (
    "--remote-debugging-pipe",
    "--no-first-run",
    "--no-default-browser-check",
    "--use-mock-keychain",
    "--password-store=basic",
)
FAKE_MEDIA_SWITCHES = (
    "--use-fake-device-for-media-stream",
    "--use-fake-ui-for-media-stream",
)
BRANDED_SWITCHES = ("--disable-updater-scheduler",)
DEAD_PROXY = ("--proxy-server=127.0.0.1:9",)
WINDOW = ("--window-size=1440,900",)
SCREEN = {
    1: "0,0 1512x982 devicePixelRatio=1 colorDepth=30 isInternal=1 workAreaTop=32",
    2: "0,0 3024x1964 devicePixelRatio=2 colorDepth=30 isInternal=1 workAreaTop=64",
}
PATCHED_SCREEN_KEYS = "refreshRate=120 hdrMaxLuminanceRelative=16"
PATCHED_FEATURES = (
    "UseDisplayRefreshRateForTimer",
    "DevToolsDragScreenPoints",
    "DevToolsMouseThroughInputRouter",
    "UserAgentAsChrome",
)
CHROME_USER_AGENT = (
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36"
    " (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36"
)


@dataclass(frozen=True)
class Engine:
    name: str
    binary: Path
    branded: bool
    patched: bool = False


@dataclass(frozen=True)
class Config:
    label: str
    engine: Engine
    switches: tuple[str, ...]
    environment: Mapping[str, str] = field(default_factory=dict)


def bundle_version(app: Path) -> str:
    with (app / "Contents" / "Info.plist").open("rb") as handle:
        return str(plistlib.load(handle)["CFBundleShortVersionString"])


def app_of(binary: Path) -> Path:
    for parent in binary.parents:
        if parent.suffix == ".app":
            return parent
    raise ValueError(f"{binary} is not inside an app bundle")


def major_of(version: str) -> int:
    return int(version.split(".", 1)[0])


def screen_info(dpr: int, patched: bool) -> str:
    keys = SCREEN[dpr] + (f" {PATCHED_SCREEN_KEYS}" if patched else "")
    return f"--screen-info={{{keys}}}"


def identity_switches(
    engine: Engine, dpr: int, major: int, ua_switch: bool = True
) -> tuple[str, ...]:
    switches = [
        *WINDOW,
        screen_info(dpr, engine.patched),
        "--force-color-profile=display-p3-d65",
        "--disable-blink-features=AutomationControlled",
    ]
    if engine.patched:
        switches.append(f"--enable-features={','.join(PATCHED_FEATURES)}")
    elif ua_switch:
        switches.append(f"--user-agent={CHROME_USER_AGENT.format(major=major)}")
    return tuple(switches)


def base_switches(engine: Engine, network: bool = False) -> tuple[str, ...]:
    switches: list[str] = ["--headless"]
    if engine.branded:
        switches.extend(BRANDED_SWITCHES)
    if not network:
        switches.extend(DEAD_PROXY)
    return tuple(switches)


def scratch_environment(scratch: Path, home: bool) -> dict[str, str]:
    environment = {"BREAKPAD_DUMP_LOCATION": str(scratch / "crashpad")}
    if home:
        environment["CFFIXED_USER_HOME"] = str(scratch / "home")
    return environment


def command(
    binary: Path, profile: Path, switches: Sequence[str], pipe: bool = True
) -> list[str]:
    base = PIPE_SWITCHES if pipe else PIPE_SWITCHES[1:]
    return [
        str(binary),
        f"--user-data-dir={profile}",
        *base,
        *FAKE_MEDIA_SWITCHES,
        *switches,
    ]


def external_switches(config: Config) -> list[str]:
    return [*FAKE_MEDIA_SWITCHES, *config.switches]


CHROME = Engine("chrome", CHROME_BINARY, branded=True)


def patched_engine(binary: Path) -> Engine:
    return Engine("patched", binary, branded=False, patched=True)


def configs(engines: Sequence[Engine], scratch: Path, home: bool) -> dict[str, Config]:
    out: dict[str, Config] = {}
    for engine in engines:
        major = major_of(bundle_version(app_of(engine.binary)))
        environment = scratch_environment(scratch, home and engine.branded)
        base = base_switches(engine)
        out[f"{engine.name}-stock"] = Config(
            f"{engine.name}-stock", engine, base, environment
        )
        for dpr in SCREEN:
            label = f"{engine.name}-identity-dpr{dpr}"
            out[label] = Config(
                label, engine, base + identity_switches(engine, dpr, major), environment
            )
            if not engine.patched:
                label = f"{engine.name}-cdpua-dpr{dpr}"
                switches = identity_switches(engine, dpr, major, ua_switch=False)
                out[label] = Config(label, engine, base + switches, environment)
    return out


def main(argv: Sequence[str] | None = None) -> int:
    import argparse
    import shlex
    import sys

    parser = argparse.ArgumentParser(prog="python -m benchmark.real_chrome.launch")
    parser.add_argument("label")
    parser.add_argument("--patched", type=Path)
    parser.add_argument("--scratch", type=Path, required=True)
    parser.add_argument("--home", action="store_true")
    parser.add_argument(
        "--part",
        choices=("switches", "external-switches", "env", "binary"),
        required=True,
    )
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    engines = [CHROME] + (
        [patched_engine(arguments.patched)] if arguments.patched else []
    )
    config = configs(engines, arguments.scratch, arguments.home)[arguments.label]
    if arguments.part == "switches":
        print(shlex.join(config.switches))
    elif arguments.part == "external-switches":
        print(shlex.join(external_switches(config)))
    elif arguments.part == "env":
        print(" ".join(f"{k}={shlex.quote(v)}" for k, v in config.environment.items()))
    else:
        print(config.engine.binary)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
