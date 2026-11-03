from __future__ import annotations

from collections.abc import Iterable, Mapping
from pathlib import Path
from typing import Any, Final

from tests.live_engines import PROXY_PORT_PREFS
from tests.outside_requests import OutsideRequest

GMP_DEFAULT_URL: Final = (
    "https://aus5.mozilla.org/update/3/GMP/%VERSION%/%BUILD_ID%/%BUILD_TARGET%/"
    "%LOCALE%/%CHANNEL%/%OS_VERSION%/%DISTRIBUTION%/%DISTRIBUTION_VERSION%/"
    "update.xml"
)
CDM_HOSTS: Final = (
    "aus5.mozilla.org",
    "content-signature-2.cdn.mozilla.net",
    "update.googleapis.com",
    "dl.google.com",
    "www.google.com",
    ".gvt1.com",
)
REFUSED_PLUGIN_HOSTS: Final = frozenset({"ciscobinary.openh264.org:443"})
CDM_DIRECTORY: Final = "gmp-widevinecdm"
CDM_LIBRARY: Final = "libwidevinecdm.dylib"
WIDEVINE: Final = "com.widevine.alpha"
BASIC_CONFIGURATION: Final = "mp4"
EME_RUN: Final = "eme"
EME_REPORT: Final = f"{EME_RUN}-eme"
EME_BUDGET_MS: Final = 75000
EME_PAGE: Final = f"eme.html?run={EME_RUN}&budget={EME_BUDGET_MS}"
EME_REPORT_FIELDS: Final = ("api", "systems", "session", "capabilities", "notes")
TIMING_FIELDS: Final = frozenset({"ms"})
EME_SETTINGS: Final[Mapping[str, Mapping[str, object]]] = {
    "widevine-on": {},
    "eme-off": {"media.eme.enabled": False},
    "widevine-off": {"media.gmp-widevinecdm.enabled": False},
}
WIDEVINE_ON: Final = "widevine-on"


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
            "granted" if entry["ok"] else f"{entry['name']}: {entry['message']}"
        )
        for entry in report["systems"]
    }


def basic_widevine_answer(report: Mapping[str, Any]) -> str | None:
    return configuration_answers(report).get(f"{WIDEVINE} {BASIC_CONFIGURATION}")


def cdm_files(profile: Path) -> list[str]:
    return sorted(
        path.relative_to(profile).as_posix()
        for path in profile.glob(f"{CDM_DIRECTORY}/*/*")
        if path.is_file()
    )


def cdm_installed(profile: Path) -> bool:
    return any(Path(path).name == CDM_LIBRARY for path in cdm_files(profile))


def unexpected_requests(requests: Iterable[OutsideRequest]) -> list[str]:
    return sorted(
        f"{request.method} {request.host}"
        for request in requests
        if not request.tunnelled and request.host not in REFUSED_PLUGIN_HOSTS
    )
