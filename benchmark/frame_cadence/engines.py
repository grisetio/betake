from __future__ import annotations

import os
from dataclasses import dataclass, field
from pathlib import Path

WINDOW = (1440, 900)
SCREEN_DPR2 = (
    "0,0 3024x1964 devicePixelRatio=2 colorDepth=30 isInternal=1 workAreaTop=64"
)
SCREEN_DPR1 = (
    "0,0 1512x982 devicePixelRatio=1 colorDepth=30 isInternal=1 workAreaTop=32"
)
E13_SCREEN_KEYS = "refreshRate=120 hdrMaxLuminanceRelative=16"
E13_FEATURES = (
    "UseDisplayRefreshRateForTimer",
    "DevToolsDragScreenPoints",
    "DevToolsMouseThroughInputRouter",
    "UserAgentAsChrome",
)
STRICT_FEATURE = "StrictPreciseWakeUpsMac"
CHROME_USER_AGENT = (
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36"
    " (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36"
)
FIREFOX_FAKE_MEDIA = {
    "media.navigator.streams.fake": True,
    "media.navigator.permission.disabled": True,
}
FIREFOX_ACCEPTED_TERMS = {"termsofuse.acceptedVersion": 4}
FIREFOX_REFRESH_ENV = "MOZ_HEADLESS_REFRESH_RATE"


@dataclass(frozen=True)
class ChromiumConfig:
    label: str
    binary: Path
    switches: tuple[str, ...]
    branded: bool = False
    pacer: str = "realtime"


@dataclass(frozen=True)
class FirefoxConfig:
    label: str
    app: Path
    env: dict[str, str] = field(default_factory=dict)
    prefs: dict[str, object] = field(default_factory=dict)


def chromium_switches(
    *,
    dpr: int = 2,
    refresh: bool = True,
    strict: bool = False,
    brand: bool = True,
    patched: bool = True,
    chrome_major: int | None = None,
) -> tuple[str, ...]:
    screen = SCREEN_DPR2 if dpr == 2 else SCREEN_DPR1
    switches = [
        "--headless",
        "--proxy-server=127.0.0.1:9",
        f"--window-size={WINDOW[0]},{WINDOW[1]}",
        "--force-color-profile=display-p3-d65",
        "--disable-blink-features=AutomationControlled",
    ]
    if not patched:
        switches.append(f"--screen-info={{{screen}}}")
        if chrome_major is not None:
            switches.append(
                f"--user-agent={CHROME_USER_AGENT.format(major=chrome_major)}"
            )
        return tuple(switches)
    keys = f"{screen} {E13_SCREEN_KEYS}" if refresh else screen
    switches.append(f"--screen-info={{{keys}}}")
    features = [f for f in E13_FEATURES if (refresh or f != E13_FEATURES[0])]
    if not brand:
        features.remove("UserAgentAsChrome")
    if strict:
        features.append(STRICT_FEATURE)
    switches.append(f"--enable-features={','.join(features)}")
    return tuple(switches)


def chromium_environment(scratch: Path) -> dict[str, str]:
    return {
        "BREAKPAD_DUMP_LOCATION": str(scratch / "crashpad"),
        "CFFIXED_USER_HOME": str(scratch / "home"),
    }


def apply_chromium_environment(scratch: Path) -> None:
    for key, value in chromium_environment(scratch).items():
        Path(value).mkdir(parents=True, exist_ok=True)
        os.environ[key] = value


def firefox_identity(dpr: int = 2) -> tuple[dict[str, str], dict[str, object]]:
    env = {
        "MOZ_HEADLESS_WIDTH": str(1512 * dpr),
        "MOZ_HEADLESS_HEIGHT": str(982 * dpr),
        "MOZ_HEADLESS_COLOR_DEPTH": "30",
        "MOZ_HEADLESS_HDR": "1",
    }
    return env, {"layout.css.devPixelsPerPx": f"{dpr:g}"}
