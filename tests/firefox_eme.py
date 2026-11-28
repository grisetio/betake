from __future__ import annotations

import re
from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final

from tests.live_engines import PROXY_PORT_PREFS

GMP_DEFAULT_URL: Final = (
    "https://aus5.mozilla.org/update/3/GMP/%VERSION%/%BUILD_ID%/%BUILD_TARGET%/"
    "%LOCALE%/%CHANNEL%/%OS_VERSION%/%DISTRIBUTION%/%DISTRIBUTION_VERSION%/"
    "update.xml"
)
GMP_SERVICE_HOSTS: Final = (
    "aus5.mozilla.org",
    "content-signature-2.cdn.mozilla.net",
    "update.googleapis.com",
)
CDM_DIRECTORY: Final = "gmp-widevinecdm"
CDM_PREF_PREFIX: Final = f"media.{CDM_DIRECTORY}."
OPENH264_DOWNLOAD_ENDED: Final = (
    "media.gmp-gmpopenh264.lastDownload",
    "media.gmp-gmpopenh264.lastDownloadFailed",
)
PREF_LINE: Final = re.compile(r'user_pref\("([^"\\]+)", (.*)\);')
WIDEVINE: Final = "com.widevine.alpha"
CLEAR_KEY: Final = "org.w3.clearkey"
BASIC_CONFIGURATION: Final = "mp4"
EME_PREF: Final = "media.eme.enabled"
DRIVER_EME_ENABLED: Final = False
DRIVER_PREFS_SOURCE: Final = (
    Path(__file__).resolve().parent.parent
    / "crates"
    / "betake-firefox"
    / "src"
    / "launch"
    / "prefs.rs"
)
DECIDED_EME: Final[Mapping[str, object]] = {EME_PREF: DRIVER_EME_ENABLED}
EME_OFF_ANSWER: Final = "NotSupportedError: EME has been preffed off"
GRANTED: Final = "granted"
EME_RUN: Final = "eme"
EME_BUDGET_MS: Final = 75000
EME_REPORT_FIELDS: Final = ("api", "systems", "session", "capabilities", "notes")
TIMING_FIELDS: Final = frozenset({"ms"})
PREFS_FILE: Final = "prefs.js"


def eme_page(run: str = EME_RUN) -> str:
    return f"eme.html?run={run}&budget={EME_BUDGET_MS}"


def eme_report_name(run: str = EME_RUN) -> str:
    return f"{run}-eme"


EME_PAGE: Final = eme_page()
EME_REPORT: Final = eme_report_name()


def media_plugin_prefs(proxy_port: int) -> dict[str, object]:
    return {
        "media.gmp-manager.url": GMP_DEFAULT_URL,
        "media.gmp-manager.updateEnabled": True,
        **dict.fromkeys(PROXY_PORT_PREFS, proxy_port),
    }


def without_timing(value: Any) -> Any:
    if isinstance(value, dict):
        return {
            key: without_timing(entry)
            for key, entry in value.items()
            if key not in TIMING_FIELDS
        }
    if isinstance(value, list):
        return [without_timing(entry) for entry in value]
    return value


def eme_outcome(report: Mapping[str, Any]) -> dict[str, Any]:
    return without_timing({field: report.get(field) for field in EME_REPORT_FIELDS})


def configuration_answers(report: Mapping[str, Any]) -> dict[str, str]:
    return {
        f"{entry['keySystem']} {entry['case']}": (
            GRANTED if entry["ok"] else f"{entry['name']}: {entry['message']}"
        )
        for entry in report["systems"]
    }


def key_system_answers(report: Mapping[str, Any], key_system: str) -> dict[str, str]:
    return {
        name: answer
        for name, answer in configuration_answers(report).items()
        if name.split(" ", 1)[0] == key_system
    }


def basic_answer(report: Mapping[str, Any], key_system: str) -> str | None:
    return configuration_answers(report).get(f"{key_system} {BASIC_CONFIGURATION}")


def cdm_files(profile: Path) -> list[str]:
    return sorted(
        path.relative_to(profile).as_posix()
        for path in profile.glob(f"{CDM_DIRECTORY}/**/*")
        if path.is_file()
    )


def saved_prefs(profile: Path) -> dict[str, str]:
    try:
        text = (profile / PREFS_FILE).read_text(encoding="utf-8")
    except (OSError, UnicodeError):
        return {}
    return {
        match.group(1): match.group(2)
        for line in text.splitlines()
        if (match := PREF_LINE.fullmatch(line.strip()))
    }


def cdm_prefs(profile: Path) -> list[str]:
    return sorted(
        name for name in saved_prefs(profile) if name.startswith(CDM_PREF_PREFIX)
    )


def openh264_download_ended(profile: Path) -> bool:
    return any(name in saved_prefs(profile) for name in OPENH264_DOWNLOAD_ENDED)
