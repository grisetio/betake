from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from typing import Final

from .machine_identity import MachineIdentity

WINDOW_ENV: Final = "LIVE_WEB_FIREFOX_WINDOW"
TIME_ZONE_ENV: Final = "TZ"
PIXEL_RATIO_PREF: Final = "layout.css.devPixelsPerPx"
LANGUAGES_PREF: Final = "intl.accept_languages"
IDENTITY_PREFS: Final = frozenset({PIXEL_RATIO_PREF, LANGUAGES_PREF})
EARLY_FRAMES_GATE: Final = "MOZ_HEADLESS_VSYNC_EARLY"


@dataclass(frozen=True)
class EarlyFrames:
    share: float
    least_ms: float
    most_ms: float

    def __post_init__(self) -> None:
        if not 0 <= self.share <= 1:
            raise ValueError("the share of early frames lies outside 0 to 1")
        if not 0 < self.least_ms <= self.most_ms:
            raise ValueError("early frames need a positive, ordered offset range")

    @property
    def gate(self) -> str:
        return f"{self.share:g},{self.least_ms:g},{self.most_ms:g}"


DISPLAY_EARLY_FRAMES: Final = EarlyFrames(share=0.13, least_ms=0.4, most_ms=0.9)


@dataclass(frozen=True)
class FirefoxPresentation:
    patch_gates: Mapping[str, str]
    prefs: Mapping[str, object]
    environment: Mapping[str, str]


def window_placement(identity: MachineIdentity) -> tuple[int, int, int, int]:
    area = identity.available
    ratio = identity.pixel_ratio
    return (
        area.left * ratio,
        area.top * ratio,
        area.width * ratio,
        area.height * ratio,
    )


def firefox_presentation(
    identity: MachineIdentity, frame_rate_pref: str | None = None
) -> FirefoxPresentation:
    device = identity.device_screen
    return FirefoxPresentation(
        patch_gates={
            "MOZ_HEADLESS_WIDTH": str(device.width),
            "MOZ_HEADLESS_HEIGHT": str(device.height),
            "MOZ_HEADLESS_COLOR_DEPTH": str(identity.colour_depth),
            "MOZ_HEADLESS_HDR": "1" if identity.hdr else "0",
            "MOZ_HEADLESS_REFRESH_RATE": str(identity.refresh_rate),
        },
        prefs={
            PIXEL_RATIO_PREF: str(float(identity.pixel_ratio)),
            LANGUAGES_PREF: ", ".join(identity.languages),
            **(
                {}
                if frame_rate_pref is None
                else {frame_rate_pref: identity.refresh_rate}
            ),
        },
        environment={
            TIME_ZONE_ENV: identity.time_zone,
            WINDOW_ENV: ",".join(str(value) for value in window_placement(identity)),
        },
    )
