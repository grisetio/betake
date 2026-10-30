from __future__ import annotations

import random
from collections.abc import Mapping
from datetime import UTC, datetime

IDENTITY_VERSION = 3
DEVICE_OS = "macos"

SCREEN_WIDTH = 1920
SCREEN_HEIGHT = 1080
MENU_BAR_HEIGHT = 25
STOCK_MACOS_RESERVED_SCREEN_HEIGHT = 76
WINDOW_WIDTH = 1440
WINDOW_HEIGHT = 900
BROWSER_CHROME_HEIGHT = 86
HARDWARE_CONCURRENCY = 8
LANGUAGES = ("en-US", "en", "fr-FR")
TIME_ZONE = "Europe/Paris"
DISPLAY_REFRESH_RATE = 60

MICROPHONE_LABEL = "MacBook Pro Microphone"
CAMERA_LABEL = "FaceTime HD Camera"
SPEAKER_LABEL = "MacBook Pro Speakers"

DEVICE_PREFERENCES: Mapping[str, object] = {
    "dom.webgpu.enabled": False,
    "layout.frame_rate": DISPLAY_REFRESH_RATE,
}

_WEBGL_ENABLED_FLAG = "webGl2Enabled"
_SEED_LIMIT = 2**32 - 1

_NAVIGATOR_FINGERPRINT: Mapping[str, str] = {
    "userAgent": (
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:156.0) "
        "Gecko/20100101 Firefox/156.0"
    ),
    "appVersion": "5.0 (Macintosh)",
    "oscpu": "Intel Mac OS X 10.15",
    "platform": "MacIntel",
}


def _screen_and_window_config() -> dict[str, object]:
    available_height = SCREEN_HEIGHT - STOCK_MACOS_RESERVED_SCREEN_HEIGHT
    return {
        "navigator.hardwareConcurrency": HARDWARE_CONCURRENCY,
        "navigator.maxTouchPoints": 0,
        "screen.width": SCREEN_WIDTH,
        "screen.height": SCREEN_HEIGHT,
        "screen.availLeft": 0,
        "screen.availTop": MENU_BAR_HEIGHT,
        "screen.availWidth": SCREEN_WIDTH,
        "screen.availHeight": available_height,
        "window.outerWidth": WINDOW_WIDTH,
        "window.outerHeight": WINDOW_HEIGHT,
        "window.innerWidth": WINDOW_WIDTH,
        "window.innerHeight": WINDOW_HEIGHT - BROWSER_CHROME_HEIGHT,
        "window.screenX": (SCREEN_WIDTH - WINDOW_WIDTH) // 2,
        "window.screenY": (SCREEN_HEIGHT - WINDOW_HEIGHT) // 2,
        "window.devicePixelRatio": 1.0,
    }


def _media_device_config() -> dict[str, object]:
    return {
        "mediaDevices:enabled": True,
        "mediaDevices:micros": 1,
        "mediaDevices:webcams": 1,
        "mediaDevices:speakers": 1,
        "mediaDevices:microphoneLabels": [MICROPHONE_LABEL],
        "mediaDevices:microphoneGroups": ["hw-1"],
        "mediaDevices:webcamLabels": [CAMERA_LABEL],
        "mediaDevices:webcamGroups": ["hw-2"],
        "mediaDevices:speakerLabels": [SPEAKER_LABEL],
        "mediaDevices:speakerGroups": ["hw-1"],
    }


def _locale_config() -> dict[str, object]:
    from camoufox.locales import handle_locales

    config: dict[str, object] = {"timezone": TIME_ZONE}
    handle_locales(list(LANGUAGES), config)
    return config


def _webgl_config(seed: int) -> dict[str, object]:
    from camoufox.webgl import sample_webgl_for_screen

    sampled = sample_webgl_for_screen(
        "mac",
        SCREEN_WIDTH,
        SCREEN_HEIGHT,
        seed=seed,
        cores=HARDWARE_CONCURRENCY,
    )
    return {key: value for key, value in sampled.items() if key != _WEBGL_ENABLED_FLAG}


def new_identity(*, native_fonts: bool) -> dict[str, object]:
    from camoufox.fingerprints import (
        _generate_random_font_subset,
        _generate_random_voice_subset,
    )

    draws = random.SystemRandom()
    config: dict[str, object] = {
        **_screen_and_window_config(),
        **_locale_config(),
        **_media_device_config(),
        **_webgl_config(draws.randint(1, _SEED_LIMIT)),
        "audio:seed": draws.randint(1, _SEED_LIMIT),
        "fonts": _generate_random_font_subset(
            DEVICE_OS, seed=draws.randint(1, _SEED_LIMIT), native=native_fonts
        ),
        "voices": _generate_random_voice_subset(
            DEVICE_OS, LANGUAGES[0], seed=draws.randint(1, _SEED_LIMIT)
        ),
    }
    return {
        "version": IDENTITY_VERSION,
        "created_at": datetime.now(UTC).isoformat(),
        "os": DEVICE_OS,
        "fingerprint": {"navigator": dict(_NAVIGATOR_FINGERPRINT)},
        "config": config,
    }
