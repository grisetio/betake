from __future__ import annotations

import dataclasses
import errno
import itertools
import json
import tempfile
from collections.abc import Callable, Iterator, Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Final, cast
from unittest import mock

from benchmark.synthetic_identity import SYNTHETIC_IDENTITY
from betake.deadlines import DeadlineExpired
from betake.driver import LaunchConfiguration
from betake.firefox_addons import addon_id, addon_policy_arguments, enabled_addons
from betake.firefox_channel import CHANNEL_ENV
from betake.firefox_driver import (
    APPLICATION_INI,
    NONLOCAL_CONNECTIONS_ENV,
    PATCH_GATE_PREFIX,
    PATCH_GATES,
    PATCH_MANIFEST,
    SERIAL_BLOCKED_GATE,
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    FirefoxRelease,
    _Running,  # pyright: ignore[reportPrivateUsage]
    check_startup_report,
    find_app,
    plan_launch,
    pref_line,
    read_release,
    reported_graphics,
)
from betake.firefox_install import (
    LINUX,
    MACOS,
    FirefoxPlatform,
    firefox_platform,
    policies_document,
)
from betake.launch_failures import (
    LaunchCheckError,
    LaunchFailureCause,
    classify_launch_failure,
)
from betake.machine_identity import MACHINE_IDENTITY_VERSION, MachineIdentity
from betake.machine_measure import MeasuredMachine
from betake.protocol import ProtocolError
from betake.protocol.errors import (
    BROWSER_CRASHED,
    IDENTITY_INCOMPATIBLE,
    PROFILE_IN_USE,
    SECURITY_UPDATE_PENDING,
)
from betake.ublock_policy import (
    ASSETS_IN_ADDON,
    MAX_POLICY_INDEX,
    PHISHING_FILTER_LIST,
    UBLOCK_ID,
    selected_filter_lists,
    shipped_filter_lists,
    ublock_policy_arguments,
)

FIXTURE_ROOT: Final = (
    Path(__file__).resolve().parents[1] / "fixtures" / "firefox" / "launch"
)
REGENERATE: Final = "devenv shell -- uv run python -m tests.firefox_launch_vectors"
ROOT_TOKEN: Final = "$ROOT"
PLATFORMS: Final[Mapping[str, FirefoxPlatform]] = {"darwin": MACOS, "linux": LINUX}
APP_IN_BROWSER: Final[Mapping[str, str]] = {"darwin": "Firefox.app", "linux": "firefox"}
RELEASE: Final = FirefoxRelease("153.6.0", "20261022211647")
PID: Final = 4242
NOW_SECONDS: Final = 1795132800.123
CONSENT_ID: Final = "gdpr@cavi.au.dk"
CHAIN_LIMIT: Final = 16

SERVER_IDENTITY: Final = MeasuredMachine(
    display=None,
    fonts=("DejaVu Sans",),
    logical_cores=4,
    time_zone="Pacific/Chatham",
    languages=("en-NZ",),
).identity(None)
WORLDLY_IDENTITY: Final = dataclasses.replace(
    SYNTHETIC_IDENTITY,
    graphics=None,
    fonts=("Zapfino", "Noto Sans 中文", "Emoji 😀", "Égalité"),
)

PATCH_MANIFEST_WITHOUT_PATCHES: Final[dict[str, object]] = {
    "format": 1,
    "tag": "FIREFOX_159_0",
    "patches": [],
}
PATCH_MANIFEST_WITHOUT_SERIAL: Final[dict[str, object]] = {
    **PATCH_MANIFEST_WITHOUT_PATCHES,
    "patches": [{"name": "0006-capture", "gates": ["MOZ_HEADLESS_FRAME_CAPTURE"]}],
}
SERIAL_PATCH_MANIFEST: Final[dict[str, object]] = {
    **PATCH_MANIFEST_WITHOUT_PATCHES,
    "patches": [
        {"name": "0006-capture", "gates": ["MOZ_HEADLESS_FRAME_CAPTURE"]},
        {"name": "0007-serial", "gates": [SERIAL_BLOCKED_GATE]},
    ],
}
BLOCKING: Final = json.dumps(SERIAL_PATCH_MANIFEST)

UBLOCK_ASSETS: Final[dict[str, object]] = {
    "assets.json": {"content": "internal"},
    "ublock-filters": {"content": "filters"},
    "easylist": {"content": "filters"},
    "adguard-mobile": {"content": "filters", "off": True, "ua": "mobile"},
    PHISHING_FILTER_LIST: {"content": "filters", "off": True},
}
INHERITED: Final[Mapping[str, str]] = {
    "PATH": "/usr/bin",
    "LANG": "en_NZ.UTF-8",
    "TZ": "Europe/Paris",
    "MOZ_MARIONETTE": "1",
    "MOZ_REMOTE_SETTINGS_DEVTOOLS": "1",
    "MOZ_HEADLESS_DRAG": "0",
    "MOZ_HEADLESS_WIDTH": "1",
    NONLOCAL_CONNECTIONS_ENV: "0",
    "XRE_PROFILE_PATH": "/elsewhere",
    "MOZILLA_CERTIFICATE_FOLDER": "/kept",
    "HOME": "/home/someone",
    "TMPDIR": "/tmp",
    CHANNEL_ENV: "/stale",
}


def gecko(identifier: object, key: str = "browser_specific_settings") -> str:
    return json.dumps({"manifest_version": 2, key: {"gecko": {"id": identifier}}})


def ublock_files(
    assets: object = UBLOCK_ASSETS, directory: str = "addons/ublock"
) -> dict[str, str]:
    return {
        f"{directory}/manifest.json": gecko(UBLOCK_ID),
        f"{directory}/{ASSETS_IN_ADDON.as_posix()}": json.dumps(assets),
    }


CONSENT_FILES: Final[Mapping[str, str]] = {
    "addons/consent/manifest.json": gecko(CONSENT_ID, "applications")
}
BOTH_ADDONS: Final = ("addons/ublock", "addons/consent")
BOTH_ADDON_FILES: Final[Mapping[str, str]] = {**ublock_files(), **CONSENT_FILES}


def write_files(root: Path, files: Mapping[str, str]) -> None:
    for name, text in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")


def tokenised(value: object, root: Path) -> object:
    if isinstance(value, str):
        return value.replace(str(root), ROOT_TOKEN)
    if isinstance(value, Mapping):
        return {
            cast("str", tokenised(key, root)): tokenised(item, root)
            for key, item in cast("Mapping[str, object]", value).items()
        }
    if isinstance(value, list | tuple):
        return [tokenised(item, root) for item in cast("Sequence[object]", value)]
    return value


def failure(error: BaseException, root: Path | None = None) -> dict[str, object]:
    detail = error.detail if isinstance(error, ProtocolError) else str(error)
    return {
        "detail": detail if root is None else tokenised(detail, root),
        "cause": classify_launch_failure(error).value,
    }


def app_files(platform: str, browser: str = "browser") -> dict[str, str]:
    layout = PLATFORMS[platform]
    app = Path(browser) / APP_IN_BROWSER[platform]
    return {(app / layout.executable).as_posix(): ""}


def manifest_file(platform: str, text: str) -> dict[str, str]:
    layout = PLATFORMS[platform]
    app = Path("browser") / APP_IN_BROWSER[platform]
    return {(app / layout.resources / PATCH_MANIFEST).as_posix(): text}


@dataclass(frozen=True)
class Plan:
    name: str
    platform: str = "darwin"
    build: FirefoxBuild = FirefoxBuild.PATCHED
    identity: MachineIdentity | None = None
    addon_paths: tuple[str, ...] = ()
    disable_addons: bool = False
    patch_gates: Mapping[str, str] | None = None
    refuse_nonlocal_connections: bool = False
    extra_prefs: Mapping[str, object] = field(default_factory=dict[str, object])
    environ: Mapping[str, str] = field(default_factory=dict[str, str])
    browser_dir: str = "browser"
    profile_dir: str = "profile"
    home_dir: str | None = None
    files: Mapping[str, str] | None = None
    more_files: Mapping[str, str] = field(default_factory=dict[str, str])

    def tree(self) -> dict[str, str]:
        files = app_files(self.platform) if self.files is None else self.files
        return {**files, **self.more_files}

    def config(self, root: Path) -> FirefoxDriverConfig:
        return FirefoxDriverConfig(
            profile_dir=root / self.profile_dir,
            browser_dir=root / self.browser_dir,
            build=self.build,
            release=RELEASE,
            profile_authority_path=root / "authority.json",
            home_dir=None if self.home_dir is None else root / self.home_dir,
            extra_prefs=self.extra_prefs,
            patch_gates=dict(PATCH_GATES)
            if self.patch_gates is None
            else self.patch_gates,
            refuse_nonlocal_connections=self.refuse_nonlocal_connections,
            addon_paths=tuple(root / path for path in self.addon_paths),
            disable_addons=self.disable_addons,
            machine_identity=self.identity,
            platform=PLATFORMS[self.platform],
        )


def matrix() -> Iterator[Plan]:
    presented: tuple[tuple[str, FirefoxBuild, MachineIdentity | None], ...] = (
        ("signed", FirefoxBuild.SIGNED, None),
        ("patched", FirefoxBuild.PATCHED, None),
        ("patched-identity", FirefoxBuild.PATCHED, SYNTHETIC_IDENTITY),
    )
    for platform, (
        label,
        build,
        identity,
    ), addons, serial, refusing in itertools.product(
        PLATFORMS, presented, (False, True), (True, False), (False, True)
    ):
        yield Plan(
            name="-".join(
                (
                    platform,
                    label,
                    "addons" if addons else "bare",
                    "serial-gate-on" if serial else "serial-gate-off",
                    "local-only" if refusing else "any-host",
                )
            ),
            platform=platform,
            build=build,
            identity=identity,
            addon_paths=BOTH_ADDONS if addons else (),
            patch_gates=None if serial else {**PATCH_GATES, SERIAL_BLOCKED_GATE: "0"},
            refuse_nonlocal_connections=refusing,
            environ=INHERITED,
            more_files={
                **manifest_file(platform, BLOCKING),
                **(BOTH_ADDON_FILES if addons else {}),
            },
        )


PATCHED_WITH_SERIAL_MANIFEST: Final = manifest_file("darwin", BLOCKING)
MANY_LISTS: Final = {
    f"list-{index}": {"content": "filters"} for index in range(MAX_POLICY_INDEX)
}

NAMED_PLANS: Final[tuple[Plan, ...]] = (
    Plan(name="no-inherited-environment", build=FirefoxBuild.SIGNED),
    Plan(
        name="linux-no-inherited-environment",
        platform="linux",
        more_files=manifest_file("linux", BLOCKING),
    ),
    Plan(
        name="browser-directory-is-the-app",
        browser_dir="browser/Firefox.app",
        more_files=PATCHED_WITH_SERIAL_MANIFEST,
    ),
    Plan(name="home-set-apart-from-the-profile", home_dir="elsewhere/home"),
    Plan(
        name="serial-manifest-without-the-serial-patch",
        more_files=manifest_file("darwin", json.dumps(PATCH_MANIFEST_WITHOUT_SERIAL)),
    ),
    Plan(
        name="serial-manifest-unreadable",
        more_files=manifest_file("darwin", "{not json"),
    ),
    Plan(name="serial-manifest-missing"),
    Plan(
        name="serial-manifest-is-a-list",
        more_files=manifest_file("darwin", json.dumps([SERIAL_PATCH_MANIFEST])),
    ),
    Plan(
        name="serial-manifest-gates-are-not-a-list",
        more_files=manifest_file(
            "darwin",
            json.dumps(
                {
                    "format": 1,
                    "patches": [
                        "0007-serial",
                        {"name": "0007-serial", "gates": SERIAL_BLOCKED_GATE},
                    ],
                }
            ),
        ),
    ),
    Plan(
        name="serial-manifest-of-another-format-still-names-the-gate",
        more_files=manifest_file(
            "darwin", json.dumps({**SERIAL_PATCH_MANIFEST, "format": 2})
        ),
    ),
    Plan(
        name="serial-manifest-repeated-key-keeps-its-last-value",
        more_files=manifest_file(
            "darwin",
            '{"format": 1, "patches": [], "patches": '
            + json.dumps(SERIAL_PATCH_MANIFEST["patches"])
            + "}",
        ),
    ),
    Plan(
        name="serial-manifest-repeated-key-drops-its-first-value",
        more_files=manifest_file(
            "darwin",
            '{"format": 1, "patches": '
            + json.dumps(SERIAL_PATCH_MANIFEST["patches"])
            + ', "patches": []}',
        ),
    ),
    Plan(
        name="serial-no-gates-at-all",
        patch_gates={},
        more_files=PATCHED_WITH_SERIAL_MANIFEST,
    ),
    Plan(
        name="serial-one-other-gate",
        patch_gates={"MOZ_HEADLESS_DRAG": "0"},
        more_files=PATCHED_WITH_SERIAL_MANIFEST,
    ),
    Plan(
        name="serial-signed-build-ignores-the-manifest",
        build=FirefoxBuild.SIGNED,
        more_files=PATCHED_WITH_SERIAL_MANIFEST,
    ),
    Plan(
        name="signed-build-never-looks-for-its-app",
        build=FirefoxBuild.SIGNED,
        files={},
    ),
    Plan(
        name="identity-of-a-machine-without-a-display",
        platform="linux",
        identity=SERVER_IDENTITY,
    ),
    Plan(
        name="identity-of-a-machine-without-a-display-on-macos",
        identity=SERVER_IDENTITY,
    ),
    Plan(
        name="identity-replaces-the-inherited-time-zone",
        identity=SYNTHETIC_IDENTITY,
        environ={"TZ": "Europe/Paris", "BETAKE_FIREFOX_WINDOW": "1,2,3,4"},
    ),
    Plan(
        name="no-identity-keeps-the-inherited-time-zone",
        environ={"TZ": "Europe/Paris", "BETAKE_FIREFOX_WINDOW": "1,2,3,4"},
    ),
    Plan(
        name="identity-gates-win-over-custom-gates",
        identity=SYNTHETIC_IDENTITY,
        patch_gates={"MOZ_HEADLESS_REFRESH_RATE": "30", "MOZ_HEADLESS_WIDTH": "1"},
    ),
    Plan(
        name="extra-prefs-of-each-kind-follow-the-driver-prefs",
        extra_prefs={
            "media.navigator.streams.fake": True,
            "network.proxy.type": 0,
            "browser.startup.page": 3,
            "toolkit.startup.max_resumed_crashes": -2,
            "network.proxy.no_proxies_on": "",
            "intl.locale.requested": 'fr "ça" \\ naïve 中文 😀\n',
            'name with "quotes" and é': False,
            "termsofuse.acceptedDate": "0",
        },
    ),
    Plan(
        name="identity-prefs-win-over-extra-prefs-in-their-place",
        platform="linux",
        identity=SYNTHETIC_IDENTITY,
        extra_prefs={
            "intl.accept_languages": "fr",
            "layout.frame_rate": 30,
            "layout.css.devPixelsPerPx": "1.0",
            "zz.last": True,
        },
    ),
    Plan(
        name="addons-consent-only",
        addon_paths=("addons/consent",),
        more_files=CONSENT_FILES,
    ),
    Plan(
        name="addons-disabled-are-not-read",
        addon_paths=("addons/missing", "addons/consent"),
        disable_addons=True,
        more_files=CONSENT_FILES,
    ),
    Plan(
        name="addons-ublock-already-ships-the-phishing-list-on",
        addon_paths=("addons/ublock",),
        more_files=ublock_files(
            {
                PHISHING_FILTER_LIST: {"content": "filters"},
                "easylist": {"content": "filters"},
            }
        ),
    ),
    Plan(
        name="addons-ublock-with-the-most-lists-a-policy-carries",
        addon_paths=("addons/ublock",),
        more_files=ublock_files(dict(itertools.islice(MANY_LISTS.items(), 49))),
    ),
    Plan(
        name="addons-ublock-list-keys-read-as-policy-values",
        addon_paths=("addons/ublock",),
        more_files=ublock_files(
            {
                "true": {"content": "filters"},
                "false": {"content": "filters"},
                "<integer>-7</integer>": {"content": "filters"},
                "<integer>x</integer>": {"content": "filters"},
                "off-is-not-true": {"content": "filters", "off": 1},
                "off-is-true": {"content": "filters", "off": True},
                "content-is-other": {"content": "internal"},
                "not-an-asset": "filters",
                "é 中文 😀": {"content": "filters"},
            }
        ),
    ),
    Plan(
        name="addons-id-with-the-policy-delimiter-nests",
        addon_paths=("addons/odd", "addons/digits", "addons/consent"),
        more_files={
            "addons/odd/manifest.json": gecko("odd__name@example.invalid"),
            "addons/digits/manifest.json": gecko("12345"),
            **CONSENT_FILES,
        },
    ),
    Plan(
        name="addons-first-settings-key-wins-unless-it-is-empty",
        addon_paths=("addons/both", "addons/empty-first"),
        more_files={
            "addons/both/manifest.json": json.dumps(
                {
                    "browser_specific_settings": {"gecko": {"id": "first@a.invalid"}},
                    "applications": {"gecko": {"id": "second@a.invalid"}},
                }
            ),
            "addons/empty-first/manifest.json": json.dumps(
                {
                    "browser_specific_settings": {},
                    "applications": {"gecko": {"id": "second@b.invalid"}},
                }
            ),
        },
    ),
    Plan(
        name="error-two-apps-in-the-browser-directory",
        more_files=app_files("darwin")
        | {"browser/Other.app/Contents/MacOS/firefox": ""},
    ),
    Plan(name="error-no-app-in-the-browser-directory", files={}),
    Plan(
        name="error-addon-directory-missing",
        addon_paths=("addons/missing",),
    ),
    Plan(
        name="error-addon-manifest-is-not-json",
        addon_paths=("addons/broken",),
        more_files={"addons/broken/manifest.json": "{"},
    ),
    Plan(
        name="error-addon-names-no-gecko-id",
        addon_paths=("addons/anonymous",),
        more_files={"addons/anonymous/manifest.json": '{"manifest_version": 3}'},
    ),
    Plan(
        name="error-addon-gecko-id-is-empty",
        addon_paths=("addons/empty",),
        more_files={"addons/empty/manifest.json": gecko("")},
    ),
    Plan(
        name="error-addon-gecko-id-is-not-text",
        addon_paths=("addons/number",),
        more_files={"addons/number/manifest.json": gecko(7)},
    ),
    Plan(
        name="error-addon-settings-are-not-an-object",
        addon_paths=("addons/listed",),
        more_files={
            "addons/listed/manifest.json": json.dumps(
                {"browser_specific_settings": ["gecko"]}
            )
        },
    ),
    Plan(
        name="error-two-addons-share-a-gecko-id",
        addon_paths=("addons/ublock", "addons/twin"),
        more_files={
            **ublock_files(),
            "addons/twin/manifest.json": gecko(UBLOCK_ID, "applications"),
        },
    ),
    Plan(
        name="error-ublock-has-no-asset-list",
        addon_paths=("addons/ublock",),
        more_files={"addons/ublock/manifest.json": gecko(UBLOCK_ID)},
    ),
    Plan(
        name="error-ublock-asset-list-is-not-json",
        addon_paths=("addons/ublock",),
        more_files={
            "addons/ublock/manifest.json": gecko(UBLOCK_ID),
            f"addons/ublock/{ASSETS_IN_ADDON.as_posix()}": "assets",
        },
    ),
    Plan(
        name="error-ublock-asset-list-is-not-an-object",
        addon_paths=("addons/ublock",),
        more_files=ublock_files(["easylist"]),
    ),
    Plan(
        name="error-ublock-selects-more-lists-than-a-policy-carries",
        addon_paths=("addons/ublock",),
        more_files=ublock_files(MANY_LISTS),
    ),
    Plan(
        name="error-the-app-is-checked-before-the-addons",
        addon_paths=("addons/missing",),
        files={},
    ),
)


def planned(case: Plan) -> dict[str, object]:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        write_files(root, case.tree())
        config = case.config(root)
        recorded: dict[str, object] = {
            "name": case.name,
            "files": case.tree(),
            "config": {
                "platform": case.platform,
                "build": case.build.value,
                "browser_dir": case.browser_dir,
                "profile_dir": case.profile_dir,
                "browser_home": config.browser_home.relative_to(root).as_posix(),
                "patch_gates": case.patch_gates,
                "identity": None if case.identity is None else case.identity.record(),
                "addon_paths": list(case.addon_paths),
                "disable_addons": case.disable_addons,
                "refuse_nonlocal_connections": case.refuse_nonlocal_connections,
                "extra_prefs": [
                    [name, value] for name, value in case.extra_prefs.items()
                ],
            },
            "environ": dict(case.environ),
        }
        with mock.patch("betake.firefox_driver.time.time", return_value=NOW_SECONDS):
            try:
                launch = plan_launch(config, root / "channel" / "socket", case.environ)
            except ProtocolError as error:
                return {**recorded, "error": failure(error, root)}
        return {
            **recorded,
            "launch": tokenised(
                {
                    "arguments": list(launch.arguments),
                    "environment": dict(launch.environment),
                    "user_js": [
                        pref_line(name, value) for name, value in launch.prefs.items()
                    ],
                    "web_serial": launch.web_serial,
                    "policies": launch.policies,
                },
                root,
            ),
        }


def plan_vectors() -> dict[str, object]:
    return {
        "root_token": ROOT_TOKEN,
        "channel": "channel/socket",
        "now_ms": int(NOW_SECONDS * 1000),
        "default_patch_gates": dict(PATCH_GATES),
        "patch_gate_prefix": PATCH_GATE_PREFIX,
        "patch_gate_names": [
            {"name": name, "accepted": accepted_gate(name)}
            for name in (
                "MOZ_HEADLESS_DRAG",
                "MOZ_HEADLESS_",
                "MOZ_MARIONETTE",
                "MOZ_HEADLES",
                "moz_headless_drag",
                "",
            )
        ],
        "cases": [planned(case) for case in (*matrix(), *NAMED_PLANS)],
    }


def accepted_gate(name: str) -> bool:
    try:
        FirefoxDriverConfig(
            profile_dir=Path("profile"),
            browser_dir=Path("browser"),
            build=FirefoxBuild.PATCHED,
            release=RELEASE,
            profile_authority_path=Path("authority.json"),
            patch_gates={name: "1"},
        )
    except ValueError:
        return False
    return True


def layout(platform: FirefoxPlatform) -> dict[str, object]:
    app = Path("APP")
    return {
        "executable": (app / platform.executable).as_posix(),
        "resources": (app / platform.resources).as_posix(),
        "distribution": (app / platform.distribution).as_posix(),
        "application_ini": (app / platform.resources / APPLICATION_INI).as_posix(),
        "patch_manifest": (app / platform.resources / PATCH_MANIFEST).as_posix(),
        "user_defaults_in_arguments": platform.user_defaults_in_arguments,
        "copies_app": platform.copies_app,
        "frame_rate_pref": platform.frame_rate_pref,
    }


FOUND_APPS: Final[tuple[tuple[str, str, str, Mapping[str, str]], ...]] = (
    ("macos-app-in-the-directory", "darwin", "browser", app_files("darwin")),
    ("macos-the-app-itself", "darwin", "browser/Firefox.app", app_files("darwin")),
    (
        "macos-another-name",
        "darwin",
        "browser",
        {"browser/Nightly.app/Contents/MacOS/firefox": "", "browser/notes.txt": ""},
    ),
    (
        "macos-an-app-without-an-executable-does-not-count",
        "darwin",
        "browser",
        {**app_files("darwin"), "browser/Empty.app/Contents/Info.plist": ""},
    ),
    (
        "macos-a-directory-that-is-not-an-app-does-not-count",
        "darwin",
        "browser",
        {"browser/Firefox/Contents/MacOS/firefox": ""},
    ),
    (
        "macos-the-suffix-is-matched-by-case",
        "darwin",
        "browser",
        {"browser/Firefox.APP/Contents/MacOS/firefox": ""},
    ),
    (
        "macos-two-apps",
        "darwin",
        "browser",
        {**app_files("darwin"), "browser/Other.app/Contents/MacOS/firefox": ""},
    ),
    ("macos-no-directory", "darwin", "browser", {}),
    ("linux-app-in-the-directory", "linux", "browser", app_files("linux")),
    ("linux-the-app-itself", "linux", "browser/firefox", app_files("linux")),
    (
        "linux-a-hidden-directory-counts",
        "linux",
        "browser",
        {"browser/.firefox-153/firefox": ""},
    ),
    (
        "linux-two-apps",
        "linux",
        "browser",
        {"browser/a/firefox": "", "browser/b/firefox": ""},
    ),
    (
        "linux-the-executable-is-a-directory",
        "linux",
        "browser",
        {"browser/a/firefox/readme": ""},
    ),
)


def found_app(
    name: str, platform: str, browser_dir: str, files: Mapping[str, str]
) -> dict[str, object]:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        write_files(root, files)
        recorded: dict[str, object] = {
            "name": name,
            "platform": platform,
            "browser_dir": browser_dir,
            "files": dict(files),
        }
        try:
            app = find_app(root / browser_dir, PLATFORMS[platform])
        except ProtocolError as error:
            return {**recorded, "error": failure(error, root)}
        return {**recorded, "app": tokenised(str(app), root)}


REAL_INI: Final = (
    "; This file is not used. If you modify it and want the application to use\n"
    "; your modifications, move it under the browser/ subdirectory.\n"
    "\n"
    "[App]\n"
    "Vendor=Mozilla\n"
    "Name=Firefox\n"
    f"Version={RELEASE.version}\n"
    f"BuildID={RELEASE.build_id}\n"
    "ID={ec8030f7-c20a-464f-9b0e-13a3a9e97384}\n"
    "\n"
    "[Gecko]\n"
    "MinVersion=153.6.0\n"
    "MaxVersion=153.6.0\n"
    "\n"
    "[XRE]\n"
    "EnableProfileMigrator=1\n"
)
RELEASE_INIS: Final[tuple[tuple[str, bytes | None], ...]] = (
    ("as-firefox-ships-it", REAL_INI.encode()),
    ("minimal", b"[App]\nVersion=153.6.0\nBuildID=20261022211647\n"),
    ("carriage-returns", b"[App]\r\nVersion=1.0\r\nBuildID=2\r\n"),
    ("old-mac-line-ends", b"[App]\rVersion=1.0\rBuildID=2\r"),
    ("no-final-line-end", b"[App]\nVersion=1.0\nBuildID=2"),
    ("names-in-any-case", b"[App]\nVERSION=1.0\nbuildid=2\n"),
    ("colon-delimiter", b"[App]\nVersion: 1.0\nBuildID:2\n"),
    (
        "spaces-around-names-and-values",
        b"  [App]  \n  Version  =  1.0  \n BuildID\t=\t2 \n",
    ),
    ("value-with-delimiters", b"[App]\nVersion=1.0=beta:2\nBuildID==2\n"),
    ("empty-values", b"[App]\nVersion=\nBuildID=\n"),
    (
        "comments",
        b"# first\n[App]\n; note\n  # indented\nVersion=1.0 ; kept\nBuildID=2\n",
    ),
    ("defaults-fill-the-section", b"[DEFAULT]\nVersion=1.0\n[App]\nBuildID=2\n"),
    (
        "section-values-win-over-defaults",
        b"[DEFAULT]\nVersion=0\n[App]\nVersion=1.0\nBuildID=2\n",
    ),
    ("defaults-after-the-section", b"[App]\nBuildID=2\n[DEFAULT]\nVersion=1.0\n"),
    ("continued-value", b"[App]\nVersion=1.0\n  beta\n\n  two\nBuildID=2\n"),
    ("continuation-needs-a-deeper-indent", b"[App]\n  Version=1.0\n  BuildID=2\n"),
    ("blank-line-inside-a-value-is-trimmed", b"[App]\nVersion=1.0\n\n\nBuildID=2\n"),
    (
        "comment-inside-a-continued-value",
        b"[App]\nVersion=1.0\n  ; note\n  beta\nBuildID=2\n",
    ),
    ("text-after-the-section-header", b"[App] trailing\nVersion=1.0\nBuildID=2\n"),
    (
        "bracket-inside-the-section-header",
        b"[App]]\nVersion=1.0\nBuildID=2\n[App]\nVersion=3\nBuildID=4\n",
    ),
    (
        "section-reopened-after-defaults",
        b"[App]\nVersion=1.0\n[DEFAULT]\nx=1\n[DEFAULT]\nBuildID=2\n",
    ),
    ("non-ascii-values", "[App]\nVersion=1.0 é 中文 😀\nBuildID=2\n".encode()),
    (
        "other-white-space-is-trimmed",
        "[App]\nVersion=  1.0\x1f\x0b\nBuildID=\x0c2\x1c\n".encode(),
    ),
    ("missing-file", None),
    ("empty-file", b""),
    ("no-app-section", b"[Gecko]\nVersion=1.0\nBuildID=2\n"),
    ("section-name-in-another-case", b"[app]\nVersion=1.0\nBuildID=2\n"),
    ("no-version", b"[App]\nBuildID=2\n"),
    ("no-build-id", b"[App]\nVersion=1.0\n"),
    ("no-section-header", b"Version=1.0\nBuildID=2\n"),
    ("byte-order-mark", b"\xef\xbb\xbf[App]\nVersion=1.0\nBuildID=2\n"),
    ("line-without-a-delimiter", b"[App]\nVersion=1.0\nBuildID=2\nstray\n"),
    ("line-without-a-name", b"[App]\nVersion=1.0\nBuildID=2\n=3\n"),
    ("duplicate-name", b"[App]\nVersion=1.0\nversion=2.0\nBuildID=2\n"),
    ("duplicate-section", b"[App]\nVersion=1.0\n[App]\nBuildID=2\n"),
    (
        "duplicate-name-in-defaults",
        b"[DEFAULT]\nx=1\nX=2\n[App]\nVersion=1.0\nBuildID=2\n",
    ),
    ("empty-section-header", b"[]\nVersion=1.0\nBuildID=2\n"),
    ("not-utf8", b"[App]\nVersion=\xff\nBuildID=2\n"),
)


def release_read(name: str, content: bytes | None) -> dict[str, object]:
    with tempfile.TemporaryDirectory() as directory:
        app = Path(directory) / "app"
        app.mkdir()
        if content is not None:
            (app / APPLICATION_INI).write_bytes(content)
        recorded: dict[str, object] = {
            "name": name,
            "ini_hex": None if content is None else content.hex(),
        }
        try:
            release = read_release(app, LINUX)
        except ProtocolError as error:
            return {**recorded, "error": failure(error, Path(directory))}
        return {
            **recorded,
            "release": {"version": release.version, "build_id": release.build_id},
        }


def platform_vectors() -> dict[str, object]:
    return {
        "root_token": ROOT_TOKEN,
        "layouts": {name: layout(platform) for name, platform in PLATFORMS.items()},
        "named": {
            name: next(
                known
                for known, platform in PLATFORMS.items()
                if platform is firefox_platform(name)
            )
            for name in ("darwin", "linux", "freebsd14", "win32")
        },
        "apps": [found_app(*case) for case in FOUND_APPS],
        "release_app": "app",
        "releases": [release_read(*case) for case in RELEASE_INIS],
    }


CLEAN_REPORT: Final[dict[str, object]] = {
    "pid": PID,
    "version": RELEASE.version,
    "buildId": RELEASE.build_id,
    "experimentsEnabled": True,
    "updaterDisabled": True,
    "updatesCheckable": False,
    "marionetteRunning": False,
    "remoteAgentRunning": False,
    "inAutomation": False,
    "headless": True,
    "patches": None,
}
SIGNED: Final = FirefoxBuild.SIGNED
PATCHED: Final = FirefoxBuild.PATCHED


def changed(**changes: object) -> dict[str, object]:
    return {**CLEAN_REPORT, **changes}


def without(key: str) -> dict[str, object]:
    return {name: value for name, value in CLEAN_REPORT.items() if name != key}


@dataclass(frozen=True)
class Report:
    name: str
    build: FirefoxBuild
    report: object
    web_serial: bool = False
    expected_pid: int = PID


STARTUP_REPORTS: Final[tuple[Report, ...]] = (
    Report("signed-clean", SIGNED, CLEAN_REPORT),
    Report(
        "patched-returns-its-manifest",
        PATCHED,
        changed(patches=PATCH_MANIFEST_WITHOUT_PATCHES),
    ),
    Report(
        "patched-web-serial-blocked",
        PATCHED,
        changed(patches=SERIAL_PATCH_MANIFEST),
        web_serial=True,
    ),
    Report(
        "patched-web-serial-not-blocked",
        PATCHED,
        changed(patches=PATCH_MANIFEST_WITHOUT_SERIAL),
        web_serial=True,
    ),
    Report(
        "patched-web-serial-off-needs-no-block",
        PATCHED,
        changed(patches=PATCH_MANIFEST_WITHOUT_SERIAL),
    ),
    Report(
        "patched-web-serial-gate-among-others",
        PATCHED,
        changed(
            patches={
                "format": 1,
                "patches": [
                    "0001",
                    {"name": "0002"},
                    {"name": "0003", "gates": "MOZ_HEADLESS_SERIAL_BLOCKED"},
                    {"name": "0004", "gates": ["A", SERIAL_BLOCKED_GATE]},
                ],
            }
        ),
        web_serial=True,
    ),
    Report(
        "signed-web-serial-is-not-checked",
        SIGNED,
        CLEAN_REPORT,
        web_serial=True,
    ),
    Report("report-is-a-list", SIGNED, ["not", "a", "report"]),
    Report("report-is-null", SIGNED, None),
    Report("report-is-text", SIGNED, "report"),
    Report("report-is-empty", SIGNED, {}),
    Report("pid-of-another-process", SIGNED, changed(pid=PID + 1)),
    Report("pid-as-text", SIGNED, changed(pid=str(PID))),
    Report("pid-as-a-whole-float", SIGNED, changed(pid=float(PID))),
    Report("pid-as-a-fraction", SIGNED, changed(pid=PID + 0.5)),
    Report("pid-true-equals-one", SIGNED, changed(pid=True), expected_pid=1),
    Report("pid-missing", SIGNED, without("pid")),
    Report("experiments-disabled", SIGNED, changed(experimentsEnabled=False)),
    Report("experiments-enabled-as-one", SIGNED, changed(experimentsEnabled=1)),
    Report("experiments-missing", SIGNED, without("experimentsEnabled")),
    Report("updater-enabled", SIGNED, changed(updaterDisabled=False)),
    Report("updater-disabled-missing", SIGNED, without("updaterDisabled")),
    Report("updates-checkable", SIGNED, changed(updatesCheckable=True)),
    Report("updates-checkable-null", SIGNED, changed(updatesCheckable=None)),
    Report("updates-checkable-zero", SIGNED, changed(updatesCheckable=0)),
    Report("marionette-running", SIGNED, changed(marionetteRunning=True)),
    Report("marionette-missing", SIGNED, without("marionetteRunning")),
    Report("remote-agent-running", SIGNED, changed(remoteAgentRunning=True)),
    Report("remote-agent-missing", SIGNED, without("remoteAgentRunning")),
    Report("in-automation", SIGNED, changed(inAutomation=True)),
    Report("in-automation-missing", SIGNED, without("inAutomation")),
    Report("not-headless", SIGNED, changed(headless=False)),
    Report("headless-as-text", SIGNED, changed(headless="true")),
    Report("headless-missing", SIGNED, without("headless")),
    Report("another-version", SIGNED, changed(version="160.0")),
    Report("version-as-a-number", SIGNED, changed(version=153.6)),
    Report("version-missing", SIGNED, without("version")),
    Report("another-build-id", SIGNED, changed(buildId="0")),
    Report("build-id-as-a-number", SIGNED, changed(buildId=int(RELEASE.build_id))),
    Report("build-id-missing", SIGNED, without("buildId")),
    Report(
        "signed-with-a-manifest",
        SIGNED,
        changed(patches=PATCH_MANIFEST_WITHOUT_PATCHES),
    ),
    Report("signed-with-false-for-a-manifest", SIGNED, changed(patches=False)),
    Report("signed-without-the-patches-key", SIGNED, without("patches")),
    Report("patched-without-a-manifest", PATCHED, CLEAN_REPORT),
    Report("patched-without-the-patches-key", PATCHED, without("patches")),
    Report(
        "patched-manifest-unreadable", PATCHED, changed(patches={"unreadable": True})
    ),
    Report(
        "patched-manifest-of-another-format",
        PATCHED,
        changed(patches={**PATCH_MANIFEST_WITHOUT_PATCHES, "format": 2}),
    ),
    Report(
        "patched-manifest-format-as-text",
        PATCHED,
        changed(patches={**PATCH_MANIFEST_WITHOUT_PATCHES, "format": "1"}),
    ),
    Report(
        "patched-manifest-format-as-a-whole-float",
        PATCHED,
        changed(patches={**PATCH_MANIFEST_WITHOUT_PATCHES, "format": 1.0}),
    ),
    Report(
        "patched-manifest-format-true-equals-one",
        PATCHED,
        changed(patches={**PATCH_MANIFEST_WITHOUT_PATCHES, "format": True}),
    ),
    Report(
        "patched-manifest-patches-are-not-a-list",
        PATCHED,
        changed(patches={**PATCH_MANIFEST_WITHOUT_PATCHES, "patches": "all"}),
    ),
    Report("patched-manifest-is-a-list", PATCHED, changed(patches=[1])),
    Report(
        "first-failed-check-wins",
        PATCHED,
        changed(pid=PID + 1, experimentsEnabled=False, headless=False, version="0"),
    ),
    Report(
        "checks-run-in-order-after-the-pid",
        PATCHED,
        changed(headless=False, inAutomation=True, version="0"),
    ),
)


def report_config(build: FirefoxBuild) -> FirefoxDriverConfig:
    root = Path("/nonexistent")
    return FirefoxDriverConfig(
        profile_dir=root / "profile",
        browser_dir=root,
        build=build,
        release=RELEASE,
        profile_authority_path=root / "authority.json",
    )


def checked(case: Report) -> dict[str, object]:
    recorded: dict[str, object] = {
        "name": case.name,
        "build": case.build.value,
        "expected_pid": case.expected_pid,
        "web_serial": case.web_serial,
        "report_json": json.dumps(case.report),
    }
    try:
        patches = check_startup_report(
            case.report, report_config(case.build), case.expected_pid, case.web_serial
        )
    except LaunchCheckError as error:
        return {**recorded, "error": failure(error)}
    return {**recorded, "patches": patches}


def startup_report_vectors() -> dict[str, object]:
    return {
        "release": {"version": RELEASE.version, "build_id": RELEASE.build_id},
        "cases": [checked(case) for case in STARTUP_REPORTS],
    }


GRAPHICS_REPORTS: Final[tuple[tuple[str, object], ...]] = (
    ("named", {"vendor": "Apple", "renderer": "Apple M1"}),
    ("with-other-keys", {"vendor": "Mesa", "renderer": "llvmpipe", "version": 2}),
    ("non-ascii", {"vendor": "供应商", "renderer": "Rendu é 😀"}),
    ("longest", {"vendor": "v" * 256, "renderer": "😀" * 256}),
    ("null", None),
    ("list", ["Mesa", "llvmpipe"]),
    ("vendor-only", {"vendor": "Mesa"}),
    ("renderer-only", {"renderer": "llvmpipe"}),
    ("renderer-is-a-number", {"vendor": "Mesa", "renderer": 7}),
    ("vendor-is-null", {"vendor": None, "renderer": "llvmpipe"}),
    ("line-break-in-the-vendor", {"vendor": "x\n", "renderer": "y"}),
    ("delete-in-the-renderer", {"vendor": "x", "renderer": "y\x7f"}),
    ("nul-in-the-renderer", {"vendor": "x", "renderer": "\x00"}),
    ("empty-vendor", {"vendor": "", "renderer": "y"}),
    ("empty-renderer", {"vendor": "x", "renderer": ""}),
    ("too-long", {"vendor": "v" * 257, "renderer": "y"}),
)


def graphics_vectors() -> dict[str, object]:
    return {
        "cases": [
            {
                "name": name,
                "report_json": json.dumps(report),
                "graphics": None
                if (graphics := reported_graphics(report)) is None
                else dataclasses.asdict(graphics),
            }
            for name, report in GRAPHICS_REPORTS
        ]
    }


@dataclass(frozen=True)
class Configuration:
    name: str
    build: FirefoxBuild = PATCHED
    release: FirefoxRelease = RELEASE
    identity: MachineIdentity | None = None
    addons: bool = False
    disable_addons: bool = False
    running: bool = False
    patches: object = None


UNSORTED_MANIFEST: Final[dict[str, object]] = {
    "tag": "FIREFOX_159_0",
    "patches": [
        {"name": "0007-serial", "gates": [SERIAL_BLOCKED_GATE], "applied": True},
        {"gates": [], "name": "0001"},
    ],
    "format": 1,
}
TEXTUAL_MANIFEST: Final[dict[str, object]] = {
    "format": 1,
    "patches": [],
    "é": 'quote " backslash \\ slash / tab \t line \n delete \x7f nul \x00',
    "中文": "😀 \uffff \ud7ff \ue000",
    "😀": "sorts after \\uffff by code point",
    "\uffff": None,
    "": [],
    "Z": {},
    "a": [[], {}, [None, True, False]],
}
NUMERIC_MANIFEST: Final[dict[str, object]] = {
    "format": 1,
    "patches": [],
    "numbers": [
        0,
        -1,
        123456789012345678901234567890,
        1.0,
        -0.0,
        0.1,
        1e16,
        1e-7,
        123456789.125,
        5e-324,
        1.7976931348623157e308,
        0.30000000000000004,
    ],
}
CONFIGURATIONS: Final[tuple[Configuration, ...]] = (
    Configuration("stopped"),
    Configuration("stopped-signed", build=SIGNED),
    Configuration("stopped-with-an-identity", identity=SYNTHETIC_IDENTITY),
    Configuration("running-signed", build=SIGNED, running=True),
    Configuration(
        "running-patched", running=True, patches=PATCH_MANIFEST_WITHOUT_PATCHES
    ),
    Configuration(
        "running-patched-serial", running=True, patches=SERIAL_PATCH_MANIFEST
    ),
    Configuration(
        "running-patched-with-an-identity",
        running=True,
        patches=SERIAL_PATCH_MANIFEST,
        identity=SYNTHETIC_IDENTITY,
    ),
    Configuration(
        "running-patched-on-a-machine-without-a-display",
        running=True,
        patches=SERIAL_PATCH_MANIFEST,
        identity=SERVER_IDENTITY,
    ),
    Configuration(
        "running-patched-with-non-ascii-fonts-and-no-graphics",
        running=True,
        patches=SERIAL_PATCH_MANIFEST,
        identity=WORLDLY_IDENTITY,
    ),
    Configuration("keys-are-sorted", running=True, patches=UNSORTED_MANIFEST),
    Configuration("text-is-escaped", running=True, patches=TEXTUAL_MANIFEST),
    Configuration("numbers-print-as-python", running=True, patches=NUMERIC_MANIFEST),
    Configuration(
        "addons-are-named-in-order",
        addons=True,
        running=True,
        patches=SERIAL_PATCH_MANIFEST,
    ),
    Configuration("addons-disabled-are-not-named", addons=True, disable_addons=True),
    Configuration(
        "another-release",
        build=SIGNED,
        release=FirefoxRelease("160.0a1", "20270101000000"),
        running=True,
    ),
)


def configured(case: Configuration) -> dict[str, object]:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        write_files(root, BOTH_ADDON_FILES)
        config = FirefoxDriverConfig(
            profile_dir=root / "profile",
            browser_dir=root / "browser",
            build=case.build,
            release=case.release,
            profile_authority_path=root / "authority.json",
            addon_paths=tuple(root / path for path in BOTH_ADDONS)
            if case.addons
            else (),
            disable_addons=case.disable_addons,
            machine_identity=case.identity,
        )
        driver = FirefoxDriver(config)
        if case.running:
            driver._running = _Running(  # pyright: ignore[reportPrivateUsage]
                cast("object", None),  # pyright: ignore[reportArgumentType]
                cast("object", None),  # pyright: ignore[reportArgumentType]
                cast("Mapping[str, object] | None", case.patches),
            )
        configuration = cast("LaunchConfiguration", driver.launch_configuration())
        return {
            "name": case.name,
            "build": case.build.value,
            "release": {
                "version": case.release.version,
                "build_id": case.release.build_id,
            },
            "addon_ids": list(config.addons),
            "identity": None if case.identity is None else case.identity.record(),
            "running": case.running,
            "patches_json": json.dumps(case.patches),
            "configuration": {
                "browser_mode": configuration.browser_mode.value,
                "browser_build": configuration.browser_build,
                "addons": list(configuration.addons),
                "identity_digest": configuration.identity_digest,
            },
        }


def configuration_vectors() -> dict[str, object]:
    return {
        "identity_version": MACHINE_IDENTITY_VERSION,
        "cases": [configured(case) for case in CONFIGURATIONS],
    }


Link = Mapping[str, object]
ERRNO_NAMES: Final = (
    "EROFS",
    "EACCES",
    "EPERM",
    "ENOENT",
    "ENOTDIR",
    "ENOSPC",
    "EDQUOT",
    "EMFILE",
    "ENFILE",
    "ENOMEM",
    "EAGAIN",
    "EADDRINUSE",
    "ETIMEDOUT",
    "EIO",
    "EEXIST",
    "EINVAL",
)
OS_KINDS: Final[Mapping[str, Callable[[], OSError]]] = {
    "permission_denied": lambda: PermissionError("denied"),
    "not_found": lambda: FileNotFoundError("missing"),
    "not_a_directory": lambda: NotADirectoryError("missing"),
    "timed_out": lambda: TimeoutError("timed out"),
    "already_exists": lambda: FileExistsError("exists"),
    "other": lambda: OSError("other"),
}
EngineTimeoutError: Final = type("TimeoutError", (Exception,), {})
TIMEOUTS: Final[Mapping[str, Callable[[], BaseException]]] = {
    "builtin": lambda: TimeoutError("timed out"),
    "deadline": DeadlineExpired,
    "engine": lambda: EngineTimeoutError("engine launch timed out"),
}
REFUSALS: Final = (PROFILE_IN_USE, IDENTITY_INCOMPATIBLE, SECURITY_UPDATE_PENDING)


def os_link(name: str) -> Link:
    return {"os": name}


def kind_link(kind: str) -> Link:
    return {"os_kind": kind}


FAILED: Final[Link] = {"failed": BROWSER_CRASHED}


def raised(link: Link) -> BaseException:
    if "os" in link:
        number = getattr(errno, cast("str", link["os"]))
        return OSError(number, "private detail", "/private/path")
    if "os_kind" in link:
        return OS_KINDS[cast("str", link["os_kind"])]()
    if "check" in link:
        return LaunchCheckError(LaunchFailureCause(link["check"]), "check failed")
    if "refused" in link:
        return ProtocolError(cast("str", link["refused"]), "refused")
    if "timeout" in link:
        return TIMEOUTS[cast("str", link["timeout"])]()
    return ProtocolError(cast("str", link["failed"]), "the browser failed to start")


def chained(links: Sequence[Link]) -> BaseException:
    errors = [raised(link) for link in links]
    for outer, inner in itertools.pairwise(errors):
        outer.__cause__ = inner
    return errors[0]


def failure_chains() -> Iterator[tuple[str, list[Link]]]:
    for name in ERRNO_NAMES:
        yield f"errno-{name}", [os_link(name)]
    for kind in OS_KINDS:
        yield f"os-error-without-errno-{kind.replace('_', '-')}", [kind_link(kind)]
    for cause in LaunchFailureCause:
        yield f"check-{cause.value.replace('_', '-')}", [{"check": cause.value}]
    for code in REFUSALS:
        yield f"refused-{code.replace('_', '-')}", [{"refused": code}]
    for kind in TIMEOUTS:
        yield f"timeout-{kind}", [{"timeout": kind}]
    yield "failure-without-a-source", [FAILED]
    yield "failure-from-a-read-only-file-system", [FAILED, os_link("EROFS")]
    yield "failure-from-a-missing-file", [FAILED, os_link("ENOENT")]
    yield "failure-from-an-unnamed-os-error", [FAILED, os_link("EIO")]
    yield "failure-from-a-failure-from-a-full-disk", [FAILED, FAILED, os_link("ENOSPC")]
    yield "failure-from-a-check", [FAILED, {"check": "not_headless"}]
    yield "failure-from-a-refusal", [FAILED, {"refused": PROFILE_IN_USE}]
    yield "failure-from-a-timeout", [FAILED, {"timeout": "deadline"}]
    yield (
        "specific-os-error-under-a-generic-one",
        [kind_link("other"), os_link("EACCES")],
    )
    yield (
        "specific-os-error-two-under-a-generic-one",
        [os_link("EIO"), kind_link("other"), os_link("ENOSPC")],
    )
    yield (
        "generic-os-error-over-a-generic-one",
        [kind_link("other"), os_link("EIO")],
    )
    yield "first-specific-cause-wins", [os_link("ENOENT"), os_link("EROFS")]
    yield (
        "failure-over-generic-over-specific-os-errors",
        [FAILED, kind_link("other"), os_link("EMFILE")],
    )
    yield (
        "sixteenth-link-is-read",
        [*([FAILED] * (CHAIN_LIMIT - 1)), os_link("EROFS")],
    )
    yield (
        "seventeenth-link-is-not-read",
        [*([FAILED] * CHAIN_LIMIT), os_link("EROFS")],
    )
    yield (
        "os-errors-count-towards-the-sixteen-links",
        [FAILED, *([kind_link("other")] * (CHAIN_LIMIT - 1)), os_link("EROFS")],
    )


def failure_vectors() -> dict[str, object]:
    return {
        "causes": [cause.value for cause in LaunchFailureCause],
        "chains": [
            {
                "name": name,
                "links": links,
                "cause": classify_launch_failure(chained(links)).value,
            }
            for name, links in failure_chains()
        ],
    }


POLICY_ARGUMENTS: Final[tuple[tuple[str, tuple[str, ...]], ...]] = (
    ("none", ()),
    ("flag", ("-DisableAppUpdate", "true")),
    ("false-flag", ("-DisableTelemetry", "false")),
    ("text", ("-Homepage", "about:blank")),
    ("capitalised-true-is-text", ("-Flag", "True")),
    ("integer", ("-DefaultSerialGuardSetting", "<integer>3</integer>")),
    ("negative-integer", ("-Level", "<integer>-12</integer>")),
    ("leading-zeros", ("-Level", "<integer>007</integer>")),
    ("integer-with-text-around-is-text", ("-Level", "x<integer>3</integer>")),
    ("empty-integer-is-text", ("-Level", "<integer></integer>")),
    ("plus-sign-is-text", ("-Level", "<integer>+3</integer>")),
    ("nested", ("-A__b__c", "true", "-A__b__d", "x", "-A__e", "false")),
    ("later-value-replaces", ("-A__b", "1", "-A__b", "2")),
    ("list", ("-L__0", "a", "-L__1", "b")),
    ("list-with-gaps", ("-L__2", "c", "-L__0", "a")),
    ("list-of-objects", ("-L__1__name", "b", "-L__0__name", "a", "-L__1__on", "true")),
    ("list-of-lists", ("-L__0__1", "x", "-L__0__0", "y")),
    ("index-into-an-object", ("-M__key", "x", "-M__0", "y")),
    ("empty-segments", ("-A____b", "x", "-__", "y")),
    ("key-without-a-name", ("-", "x")),
    ("index-with-leading-zeros", ("-L__00", "a", "-L__01", "b")),
    (
        "add-on-settings",
        (
            "-ExtensionSettings__driver@betake.invalid__updates_disabled",
            "true",
            *addon_policy_arguments((UBLOCK_ID, "odd__name@example.invalid", "123")),
        ),
    ),
)


def policy_vectors() -> dict[str, object]:
    return {
        "cases": [
            {
                "name": name,
                "arguments": [
                    [argument.removeprefix("-"), value]
                    for argument, value in itertools.batched(arguments, 2)
                ],
                "document": policies_document(arguments),
            }
            for name, arguments in POLICY_ARGUMENTS
        ]
    }


def ublock_lists(assets_text: str | None) -> dict[str, object]:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        ublock = root / "ublock"
        ublock.mkdir()
        if assets_text is not None:
            write_files(ublock, {ASSETS_IN_ADDON.as_posix(): assets_text})
        try:
            return {
                "shipped": list(shipped_filter_lists(ublock)),
                "selected": list(selected_filter_lists(ublock)),
                "arguments": [
                    [argument.removeprefix("-"), value]
                    for argument, value in itertools.batched(
                        ublock_policy_arguments({UBLOCK_ID: ublock}), 2
                    )
                ],
            }
        except ProtocolError as error:
            return {"error": failure(error, root)}


def gecko_id(manifest_text: str | None) -> dict[str, object]:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        addon = root / "addon"
        addon.mkdir()
        if manifest_text is not None:
            (addon / "manifest.json").write_text(manifest_text, encoding="utf-8")
        try:
            return {"id": addon_id(addon)}
        except ProtocolError as error:
            return {"error": failure(error, root)}


MANIFESTS: Final[tuple[tuple[str, str | None], ...]] = (
    ("browser-specific-settings", gecko(UBLOCK_ID)),
    ("applications", gecko(CONSENT_ID, "applications")),
    (
        "first-key-wins",
        json.dumps(
            {
                "browser_specific_settings": {"gecko": {"id": "first@a.invalid"}},
                "applications": {"gecko": {"id": "second@a.invalid"}},
            }
        ),
    ),
    *(
        (
            f"empty-first-key-{label}-falls-to-applications",
            json.dumps(
                {
                    "browser_specific_settings": empty,
                    "applications": {"gecko": {"id": "second@b.invalid"}},
                }
            ),
        )
        for label, empty in (
            ("object", {}),
            ("list", []),
            ("null", None),
            ("false", False),
            ("zero", 0),
            ("float-zero", 0.0),
            ("text", ""),
        )
    ),
    (
        "first-key-that-is-not-empty-is-not-skipped",
        json.dumps(
            {
                "browser_specific_settings": {"gecko": {}},
                "applications": {"gecko": {"id": "second@c.invalid"}},
            }
        ),
    ),
    ("non-ascii-id", gecko("é中文😀@example.invalid")),
    (
        "repeated-key-keeps-its-last-value",
        (
            '{"applications": {"gecko": {"id": "first@d.invalid"}}, '
            '"applications": {"gecko": {"id": "second@d.invalid"}}}'
        ),
    ),
    (
        "repeated-first-key-that-ends-empty-falls-to-applications",
        (
            '{"browser_specific_settings": {"gecko": {"id": "first@e.invalid"}}, '
            '"applications": {"gecko": {"id": "second@e.invalid"}}, '
            '"browser_specific_settings": {}}'
        ),
    ),
    (
        "repeated-nested-id-keeps-its-last-value",
        '{"applications": {"gecko": {"id": "first@f.invalid", "id": ""}}}',
    ),
    ("missing-manifest", None),
    ("not-json", "{"),
    ("empty-object", "{}"),
    ("no-gecko", json.dumps({"browser_specific_settings": {"chrome": {}}})),
    ("gecko-is-text", json.dumps({"browser_specific_settings": {"gecko": "id"}})),
    ("settings-are-text", json.dumps({"browser_specific_settings": "gecko"})),
    ("settings-are-a-list", json.dumps({"browser_specific_settings": ["gecko"]})),
    ("settings-are-a-number", json.dumps({"applications": 7})),
    ("no-id", json.dumps({"browser_specific_settings": {"gecko": {}}})),
    ("empty-id", gecko("")),
    ("id-is-a-number", gecko(7)),
    ("id-is-null", gecko(None)),
    ("id-is-a-list", gecko(["a"])),
)
ASSET_LISTS: Final[tuple[tuple[str, str | None], ...]] = (
    ("as-ublock-ships-them", json.dumps(UBLOCK_ASSETS)),
    (
        "phishing-list-already-on",
        json.dumps(
            {
                PHISHING_FILTER_LIST: {"content": "filters"},
                "easylist": {"content": "filters"},
            }
        ),
    ),
    ("no-lists", "{}"),
    (
        "only-lists-with-filters-that-are-not-off",
        json.dumps(
            {
                "a": {"content": "filters", "off": False},
                "b": {"content": "filters", "off": 1},
                "c": {"content": "filters", "off": "true"},
                "d": {"content": "filters", "off": True},
                "e": {"content": "internal"},
                "f": {},
                "g": "filters",
                "h": None,
                "i": ["filters"],
                "j": {"content": ["filters"]},
            }
        ),
    ),
    (
        "fifty-one-selected-is-the-most",
        json.dumps(dict(itertools.islice(MANY_LISTS.items(), 49))),
    ),
    ("fifty-two-selected-is-too-many", json.dumps(MANY_LISTS)),
    (
        "fifty-one-shipped-with-the-phishing-list",
        json.dumps({**MANY_LISTS, PHISHING_FILTER_LIST: {"content": "filters"}}),
    ),
    (
        "a-repeated-list-keeps-its-first-place-and-its-last-value",
        (
            '{"x": {"content": "internal"}, "y": {"content": "filters"}, '
            '"z": {"content": "filters"}, "x": {"content": "filters"}, '
            '"z": {"content": "filters", "off": true}}'
        ),
    ),
    ("missing-file", None),
    ("not-json", "assets"),
    ("a-list", "[]"),
    ("null", "null"),
)


def addon_vectors() -> dict[str, object]:
    return {
        "root_token": ROOT_TOKEN,
        "addon_directory": "addon",
        "ublock_directory": "ublock",
        "assets_in_addon": ASSETS_IN_ADDON.as_posix(),
        "ublock_id": UBLOCK_ID,
        "phishing_filter_list": PHISHING_FILTER_LIST,
        "manifests": [
            {"name": name, "manifest": text, **gecko_id(text)}
            for name, text in MANIFESTS
        ],
        "asset_lists": [
            {"name": name, "assets": text, **ublock_lists(text)}
            for name, text in ASSET_LISTS
        ],
        "enabled": enabled_vectors(),
    }


def enabled_vectors() -> list[dict[str, object]]:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        files = {
            **BOTH_ADDON_FILES,
            "addons/twin/manifest.json": gecko(UBLOCK_ID, "applications"),
        }
        write_files(root, files)
        recorded: list[dict[str, object]] = []
        for name, paths, disabled in (
            ("in-the-order-given", BOTH_ADDONS, False),
            ("reversed", BOTH_ADDONS[::-1], False),
            ("disabled", BOTH_ADDONS, True),
            ("disabled-and-missing", ("addons/missing",), True),
            ("none", (), False),
            ("twins", ("addons/ublock", "addons/consent", "addons/twin"), False),
            ("missing", ("addons/consent", "addons/missing"), False),
        ):
            case: dict[str, object] = {
                "name": name,
                "files": files,
                "paths": list(paths),
                "disabled": disabled,
            }
            try:
                addons = enabled_addons(
                    tuple(root / path for path in paths), disabled=disabled
                )
            except ProtocolError as error:
                recorded.append({**case, "error": failure(error, root)})
            else:
                recorded.append(
                    {
                        **case,
                        "addons": [
                            [identifier, path.relative_to(root).as_posix()]
                            for identifier, path in addons.items()
                        ],
                    }
                )
        return recorded


def fixtures() -> dict[str, object]:
    return {
        "plans.json": plan_vectors(),
        "platforms.json": platform_vectors(),
        "startup-reports.json": startup_report_vectors(),
        "graphics.json": graphics_vectors(),
        "launch-configurations.json": configuration_vectors(),
        "failure-causes.json": failure_vectors(),
        "policies.json": policy_vectors(),
        "addons.json": addon_vectors(),
    }


def render(content: object) -> str:
    return json.dumps(content, indent=2) + "\n"


def write(root: Path = FIXTURE_ROOT) -> None:
    root.mkdir(parents=True, exist_ok=True)
    for name, content in fixtures().items():
        (root / name).write_text(render(content), encoding="utf-8")


if __name__ == "__main__":
    write()
