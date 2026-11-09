from __future__ import annotations

import argparse
import json
import os
import sys
from collections.abc import Callable, Mapping, Sequence
from contextlib import ExitStack
from pathlib import Path
from typing import Final
from unittest import mock

from live_web import camoufox_driver, installation
from live_web.challenges import ChallengeHandler
from live_web.device_identity import (
    BROWSER_CHROME_HEIGHT,
    DEVICE_PREFERENCES,
    MENU_BAR_HEIGHT,
    STOCK_MACOS_RESERVED_SCREEN_HEIGHT,
    WINDOW_HEIGHT,
    WINDOW_WIDTH,
)
from live_web.handoff_notice import HandoffNotice
from live_web.machine_identity import (
    DATA_DIR_ENV,
    MachineIdentity,
    identity_path,
    load_machine_identity,
)
from live_web.protected_fs import replace_private_file

FRAME_RATE_PREF: Final = "layout.frame_rate"
LOCALE_PREFIX: Final = "locale:"


class FileNotice:
    def __init__(self, path: Path) -> None:
        self.path = path
        self.count = 0

    async def __call__(self, notice: HandoffNotice) -> None:
        self.count += 1
        record = {"count": self.count, "url": notice.url, "site": notice.site}
        replace_private_file(self.path, json.dumps(record).encode())


async def never_click(_handler: ChallengeHandler, _tab_id: str) -> bool:
    return False


def camoufox_config(
    config: Mapping[str, object], identity: MachineIdentity
) -> dict[str, object]:
    from camoufox.locales import handle_locales

    screen = identity.screen
    area = identity.available
    width = min(WINDOW_WIDTH, area.width)
    height = min(WINDOW_HEIGHT, area.height)
    presented = {
        key: value for key, value in config.items() if not key.startswith(LOCALE_PREFIX)
    } | {
        "navigator.hardwareConcurrency": identity.logical_cores,
        "screen.width": screen.width,
        "screen.height": screen.height,
        "screen.availLeft": 0,
        "screen.availTop": MENU_BAR_HEIGHT,
        "screen.availWidth": screen.width,
        "screen.availHeight": screen.height - STOCK_MACOS_RESERVED_SCREEN_HEIGHT,
        "screen.colorDepth": identity.colour_depth,
        "screen.pixelDepth": identity.colour_depth,
        "window.devicePixelRatio": float(identity.pixel_ratio),
        "window.outerWidth": width,
        "window.outerHeight": height,
        "window.innerWidth": width,
        "window.innerHeight": height - BROWSER_CHROME_HEIGHT,
        "window.screenX": area.left + (area.width - width) // 2,
        "window.screenY": area.top + (area.height - height) // 2,
        "timezone": identity.time_zone,
    }
    handle_locales(list(identity.languages), presented)
    return presented


def camoufox_identity(
    identity: MachineIdentity, generate: Callable[[], dict[str, object]]
) -> Callable[[], dict[str, object]]:
    def generated() -> dict[str, object]:
        record = generate()
        config = record["config"]
        assert isinstance(config, Mapping)
        return record | {"config": camoufox_config(config, identity)}

    return generated


def patched(
    stack: ExitStack,
    handoff_file: Path | None,
    strict: bool,
    identity: MachineIdentity | None = None,
) -> None:
    if handoff_file is not None:
        notice = FileNotice(handoff_file)
        stack.enter_context(mock.patch.object(installation, "MacAlert", lambda: notice))
    if strict:
        stack.enter_context(mock.patch.object(ChallengeHandler, "_click", never_click))
    if identity is not None:
        stack.enter_context(
            mock.patch.object(
                camoufox_driver,
                "_generate_identity",
                camoufox_identity(identity, camoufox_driver._generate_identity),
            )
        )
        stack.enter_context(
            mock.patch.object(
                camoufox_driver,
                "DEVICE_PREFERENCES",
                {**DEVICE_PREFERENCES, FRAME_RATE_PREF: identity.refresh_rate},
            )
        )


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.switch.broker_main")
    parser.add_argument("--handoff-file", type=Path)
    parser.add_argument("--strict-challenges", action="store_true")
    parser.add_argument("--camoufox-identity", action="store_true")
    arguments = parser.parse_args(argv)
    identity = (
        load_machine_identity(identity_path(Path(os.environ[DATA_DIR_ENV])))
        if arguments.camoufox_identity
        else None
    )
    with ExitStack() as stack:
        patched(stack, arguments.handoff_file, arguments.strict_challenges, identity)
        return installation.serve_installation_from_environment()


def broker_command(
    handoff_file: Path | None = None,
    strict: bool = False,
    camoufox_identity: bool = False,
) -> list[str]:
    return [
        sys.executable,
        "-m",
        "benchmark.switch.broker_main",
        *(("--handoff-file", str(handoff_file)) if handoff_file else ()),
        *(("--strict-challenges",) if strict else ()),
        *(("--camoufox-identity",) if camoufox_identity else ()),
    ]


if __name__ == "__main__":
    sys.exit(main())
