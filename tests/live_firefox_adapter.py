from __future__ import annotations

import itertools
import json
import os
import sys
from collections.abc import Mapping
from pathlib import Path
from typing import Final, cast

from betake.adapter.firefox import (
    FirefoxAdapter,
    config_path,
    serve_standard_streams,
)
from betake.adapter.process import ADAPTER_COMMAND_ENV, adapter_command_from_environment
from betake.adapter.server import EngineDescription
from betake.firefox_driver import (
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    find_app,
    read_release,
)
from betake.firefox_private import PrivateFirefoxDriver
from betake.firefox_releases import release_line_from_environment
from betake.machine_identity import MachineIdentity
from betake.private_browsing import PrivateBrowsing

LIVE_ADAPTER_MODULE: Final = "tests.live_firefox_adapter"


def live_adapter_command(
    environ: Mapping[str, str] = os.environ,
) -> tuple[str, ...]:
    if environ.get(ADAPTER_COMMAND_ENV):
        return adapter_command_from_environment(environ)
    return (sys.executable, "-m", LIVE_ADAPTER_MODULE)


def live_adapter_config(
    config: FirefoxDriverConfig,
    idle_stop_seconds: float,
    environ: Mapping[str, str] = os.environ,
) -> dict[str, object]:
    return {
        "data_dir": str(config.profile_dir.parent / "adapter-data"),
        "runtime_dir": str(config.profile_authority_path.parent / "adapter-runtime"),
        "browser_dir": str(config.browser_dir),
        "addon_paths": [str(path) for path in config.addon_paths],
        "disable_addons": config.disable_addons,
        "phishing_list": _optional_path(config.phishing_list),
        "engine": f"firefox-{config.build.value}",
        "release_line": release_line_from_environment(environ).value,
        "expected_release": None,
        "firefox_prefs": dict(config.extra_prefs),
        "refuse_nonlocal_connections": config.refuse_nonlocal_connections,
        "machine_identity": None
        if config.machine_identity is None
        else config.machine_identity.record(),
        "browser_output": _optional_path(config.browser_output),
        "private_idle_stop_seconds": idle_stop_seconds,
        "firefox_app_copy_dir": _optional_path(config.app_copy_home),
        "profile_dir": str(config.profile_dir),
        "profile_authority_path": str(config.profile_authority_path),
    }


def _optional_path(path: Path | None) -> str | None:
    return None if path is None else str(path)


def _path(value: object) -> Path | None:
    return None if value is None else Path(cast("str", value))


def firefox_config_from(fields: Mapping[str, object]) -> FirefoxDriverConfig:
    browser_dir = Path(cast("str", fields["browser_dir"]))
    identity = fields["machine_identity"]
    engine = cast("str", fields["engine"])
    if not engine.startswith("firefox-"):
        raise ValueError(f"unsupported Firefox engine: {engine!r}")
    return FirefoxDriverConfig(
        profile_dir=Path(cast("str", fields["profile_dir"])),
        browser_dir=browser_dir,
        build=FirefoxBuild(engine.removeprefix("firefox-")),
        release=read_release(find_app(browser_dir)),
        profile_authority_path=Path(cast("str", fields["profile_authority_path"])),
        extra_prefs=cast("dict[str, object]", fields["firefox_prefs"]),
        refuse_nonlocal_connections=cast("bool", fields["refuse_nonlocal_connections"]),
        addon_paths=tuple(
            Path(path) for path in cast("list[str]", fields["addon_paths"])
        ),
        disable_addons=cast("bool", fields["disable_addons"]),
        phishing_list=_path(fields["phishing_list"]),
        browser_output=_path(fields["browser_output"]),
        app_copy_home=_path(fields["firefox_app_copy_dir"]),
        machine_identity=None
        if identity is None
        else MachineIdentity.from_record(cast("Mapping[str, object]", identity)),
    )


def live_adapter(fields: Mapping[str, object]) -> FirefoxAdapter:
    config = firefox_config_from(fields)
    tab_numbers = itertools.count(1)
    main = FirefoxDriver(config, tab_numbers=tab_numbers)
    private = PrivateFirefoxDriver(config, tab_numbers=tab_numbers)
    browsing = PrivateBrowsing(
        main,
        private,
        idle_stop_seconds=cast("float", fields["private_idle_stop_seconds"]),
    )
    return FirefoxAdapter(
        browsing,
        main,
        private,
        None,
        EngineDescription(f"firefox-{config.build.value}", config.release.version),
    )


def main(arguments: list[str] | None = None) -> int:
    config = config_path(
        "The patched Firefox adapter with the live suite's settings.", arguments
    )
    fields = json.loads(config.read_text(encoding="utf-8"))
    return serve_standard_streams(lambda: live_adapter(fields))


if __name__ == "__main__":
    sys.exit(main())
