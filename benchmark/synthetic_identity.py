from __future__ import annotations

import copy
from typing import Any, Final

from live_web.machine_identity import MachineIdentity
from live_web.machine_measure import MeasuredDisplay, MeasuredMachine

CAPTURED_ONLY: Final = (
    "SYNTHETIC-USER-AGENT",
    "SYNTHETIC-LABEL",
    "SYNTHETIC-PLATFORM",
    "SYNTHETIC-LOCALE",
    "SYNTHETIC-POINTER",
    "SYNTHETIC-DOUBLE-AGENT",
    "SYNTHETIC-GPU-ADAPTER",
    "SYNTHETIC-PHRASE",
)

SYNTHETIC_CAPTURE: Final[dict[str, Any]] = {
    "schema": 1,
    "config": {"mode": "human", "label": "SYNTHETIC-LABEL", "seed": 7},
    "startedAt": "2001-02-03T04:05:06.000Z",
    "timeOrigin": 981173106000.5,
    "device": {
        "browser": {
            "userAgent": "SYNTHETIC-USER-AGENT",
            "firefoxToken": "1.0",
            "buildID": "20010203040506",
        },
        "screen": {
            "width": 1440,
            "height": 900,
            "availWidth": 1440,
            "availHeight": 824,
            "availLeft": 0,
            "availTop": 25,
            "colorDepth": 30,
            "pixelDepth": 30,
            "orientation": "landscape-primary",
        },
        "window": {
            "screenX": 37,
            "screenY": 41,
            "outerWidth": 1001,
            "outerHeight": 701,
            "innerWidth": 1001,
            "innerHeight": 616,
            "devicePixelRatio": 2,
            "visualViewport": {"width": 1001, "height": 616, "scale": 1},
        },
        "frames": {"medianMs": 10.0, "p10Ms": 9.98, "p90Ms": 10.02, "frames": 120},
        "webgl": {
            "version": "WebGL 2.0",
            "vendor": "Mozilla",
            "renderer": "Mozilla",
            "unmaskedVendor": "Synthetic Graphics Vendor",
            "unmaskedRenderer": "Synthetic Renderer 0",
            "maxTextureSize": 4096,
        },
        "webgpu": {"available": True, "adapter": {"vendor": "SYNTHETIC-GPU-ADAPTER"}},
        "audio": {"sampleRate": 44100, "baseLatency": 0.01},
        "intl": {
            "timeZone": "Pacific/Chatham",
            "locale": "SYNTHETIC-LOCALE",
            "offsetMinutes": -825,
        },
        "navigator": {
            "languages": ["en-NZ", "mi"],
            "language": "en-NZ",
            "platform": "SYNTHETIC-PLATFORM",
            "userAgent": "SYNTHETIC-USER-AGENT",
            "hardwareConcurrency": 10,
            "maxTouchPoints": 0,
            "webdriver": False,
        },
        "fonts": ["Synthetic Sans", "Synthetic Mono"],
        "media": {
            "(prefers-color-scheme: dark)": True,
            "(color-gamut: p3)": True,
            "(dynamic-range: high)": False,
            "(video-dynamic-range: high)": True,
            "(min-resolution: 2dppx)": True,
            "(-moz-platform: macos)": True,
        },
        "events": {"pointerRawUpdate": True, "coalesced": True, "predicted": True},
    },
    "sections": [{"name": "targets", "at": 1.0}],
    "pointer": [
        [
            "pointermove",
            1.0,
            2.0,
            3.0,
            0,
            1,
            0,
            1,
            1,
            "mouse",
            1,
            1,
            0,
            85,
            0.1,
            "SYNTHETIC-POINTER",
            0,
            0,
        ]
    ],
    "keys": [["down", 1.0, 0, 0, "char", 0, 1]],
    "phrases": ["SYNTHETIC-PHRASE"],
    "frames": [16.6, 33.3],
    "doubleAgent": {"verdict": "SYNTHETIC-DOUBLE-AGENT"},
    "received": {"userAgentHeader": "SYNTHETIC-USER-AGENT"},
}


def synthetic_capture() -> dict[str, Any]:
    return copy.deepcopy(SYNTHETIC_CAPTURE)


SYNTHETIC_IDENTITY: Final = MachineIdentity.from_capture(SYNTHETIC_CAPTURE)


def measured_as(identity: MachineIdentity) -> MeasuredMachine:
    return MeasuredMachine(
        display=MeasuredDisplay(
            screen=identity.screen,
            available=identity.available,
            pixel_ratio=identity.pixel_ratio,
            colour_depth=identity.colour_depth,
            hdr=identity.hdr,
            refresh_rate=identity.refresh_rate,
        ),
        fonts=identity.fonts,
        logical_cores=identity.logical_cores,
        time_zone=identity.time_zone,
        languages=identity.languages,
    )
