from __future__ import annotations

import argparse
import contextlib
import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import zipfile
from collections.abc import Iterator, Mapping, Sequence
from pathlib import Path
from typing import cast

from betake.firefox_driver import (
    EXTENSION_ID,
    FirefoxBuild,
    FirefoxDriverConfig,
    FirefoxLaunch,
    FirefoxRelease,
    pref_line,
    prepare_profile,
)
from betake.firefox_install import (
    INSTALL_SOURCE_SUFFIX,
    LINUX,
    MACOS,
    FirefoxPlatform,
    _app_identity,
    policies_document,
)
from betake.firefox_media_plugins import carry_media_plugins
from betake.firefox_private import remove_scratch
from betake.protected_fs import ProtectedPathError
from betake.protocol import ProtocolError
from betake.ublock_policy import UBLOCK_ID

Entry = dict[str, str]
Step = dict[str, object]
Scenario = dict[str, object]

REPOSITORY_ROOT = Path(__file__).resolve().parents[1]
VECTORS_DIRECTORY = REPOSITORY_ROOT / "fixtures" / "firefox" / "preparation"
TREES_PATH = VECTORS_DIRECTORY / "trees.json"
TEXT_PATH = VECTORS_DIRECTORY / "text.json"
ROOT = "{root}"
DEFAULT_MODE = "default"
DEFAULT_MODES = {"dir": ("755", "700"), "file": ("644", "600")}
OPEN_UMASK = 0o022
CLOSED_UMASK = 0o077
COPYING_PLATFORM = "darwin"
ARCHIVE_NAME = f"{EXTENSION_ID}.xpi"
CONSENT_ID = "gdpr@cavi.au.dk"
STEP_KINDS = ("prepare", "carry", "remove_scratch")
CHANGING_PREF = "termsofuse.acceptedDate"
USER_PREFS = "user.js"

PLATFORMS: Mapping[str, FirefoxPlatform] = {"macos": MACOS, "linux": LINUX}


def file(path: str, text: str = "", mode: str | None = None) -> Entry:
    entry = {"path": path, "kind": "file", "text": text}
    return entry if mode is None else {**entry, "mode": mode}


def directory(path: str, mode: str | None = None) -> Entry:
    entry = {"path": path, "kind": "dir"}
    return entry if mode is None else {**entry, "mode": mode}


def link(path: str, target: str) -> Entry:
    return {"path": path, "kind": "link", "target": target}


def manifest(identifier: str, settings: str = "browser_specific_settings") -> str:
    return json.dumps({"manifest_version": 2, settings: {"gecko": {"id": identifier}}})


def request(platform: str, **changes: object) -> dict[str, object]:
    return {
        "platform": platform,
        "profile": "profile",
        "home": "profile-home",
        "app_copy_home": None,
        "app": "app",
        "addons": [],
        "phishing_list": None,
        "prefs": [["browser.startup.page", 0], [CHANGING_PREF, "1794160023000"]],
        "policy_arguments": ["-DisableAppUpdate", "true"],
        **changes,
    }


ASSETS = """{
  "assets.json": {"content": "internal", "updateAfter": 13,
    "contentURL": ["https://ublock.invalid/assets.json", "assets/assets.json"]},
  "ublock-filters" : {"content":"filters","title":"uBlock filters – Ads",
    "off": false, "ratio": 0.5, "wide": 12345678901234567890, "zero": -0,
    "round": 1e3, "small": 1.5E-7, "tie": 5e-324},
  "curben-phishing": {"content": "filters", "group": "malware", "off": true,
    "title": "Phishing \\ud83d\\udc1f \U0001f41f \\ud83d",
    "contentURL": ["https://phishing.invalid/list.txt",
      "assets/thirdparties/phishing-filter/phishing-filter.txt"],
    "cdnURLs": null, "escapes": "\\u00e9\\"\\\\\\/\\b\\f\\n\\r\\t\\u007f\x7f"},
  "twice": 1, "empty": [[], {}, [1, [2, {"a": null}]]], "twice": [true]
}
"""

LINUX_APP = [
    file("app/firefox", "launcher", "755"),
    file("app/libxul.so", "xul"),
    file("app/application.ini", "[App]\nVersion=1.0\nBuildID=1\n"),
    file("app/browser/omni.ja", "omni"),
    file("app/distribution/policies.json", "{}"),
    file("app/distribution/extensions/langpack.xpi", "langpack"),
]


def ublock(path: str, assets: str = ASSETS) -> list[Entry]:
    return [
        file(f"{path}/manifest.json", manifest(UBLOCK_ID)),
        file(f"{path}/assets/assets.json", assets),
        file(f"{path}/js/start.js", "start", "444"),
        link(f"{path}/linked.js", "js/start.js"),
        link(f"{path}/linked", "js"),
    ]


def macos_app(path: str, launcher: str = "launcher") -> list[Entry]:
    return [
        file(f"{path}/Contents/MacOS/firefox", launcher, "555"),
        file(f"{path}/Contents/MacOS/XUL", "xul", "555"),
        link(f"{path}/Contents/MacOS/firefox-bin", "firefox"),
        directory(f"{path}/Contents/MacOS/plugin-container.app/Contents", "555"),
        directory(f"{path}/Contents/MacOS/plugin-container.app", "555"),
        directory(f"{path}/Contents/MacOS", "555"),
        file(f"{path}/Contents/Resources/omni.ja", "omni", "444"),
        file(f"{path}/Contents/Resources/distribution/policies.json", "{}"),
        directory(f"{path}/Contents/Resources/distribution", "555"),
        directory(f"{path}/Contents/Resources", "555"),
        directory(f"{path}/Contents", "555"),
        directory(path, "555"),
    ]


OPENH264_PREFS = (
    'user_pref("media.gmp-gmpopenh264.abi", "aarch64-gcc3");',
    'user_pref("media.gmp-gmpopenh264.hashValue", "d695");',
    'user_pref("media.gmp-gmpopenh264.lastDownload", 1794160023);',
    'user_pref("media.gmp-gmpopenh264.lastInstallStart", 1794160023);',
    'user_pref("media.gmp-gmpopenh264.lastUpdate", 1794160023);',
    'user_pref("media.gmp-manager.buildID", "20261102114232");',
    '  user_pref("media.gmp-manager.lastCheck", 1794160023);\t',
    'user_pref("browser.startup.homepage", "https://mail.example/");',
    'user_pref("media.gmp-widevinecdm.version", "4.10.3112.0");',
    'user_pref("media.gmp-manager.lastCheck" , 1);',
    'user_pref("media.gmp-manager\\\\.buildID", "escaped");',
)


def openh264_version(version: str) -> str:
    return f'user_pref("media.gmp-gmpopenh264.version", "{version}");'


def main_profile(
    path: str,
    version_line: str = openh264_version("2.6.0"),
    library: str = "libgmpopenh264.dylib",
) -> list[Entry]:
    lines = ("// Mozilla User Preferences", "", *OPENH264_PREFS, version_line)
    return [
        file(f"{path}/prefs.js", "\n".join(lines) + "\n"),
        file(f"{path}/gmp-gmpopenh264/2.6.0/{library}", "library", "755"),
        file(f"{path}/gmp-gmpopenh264/2.6.0/gmpopenh264.info", "info"),
        file(f"{path}/gmp-widevinecdm/4.10.3112.0/libwidevinecdm.dylib", "widevine"),
        file(f"{path}/gmp/Darwin_aarch64-gcc3/gmp-gmpopenh264/id/salt", "storage"),
    ]


def carry(case: str) -> Step:
    return {"carry": {"source": f"main-{case}", "target": f"private-{case}"}}


CARRY_CASES: Mapping[str, list[Entry]] = {
    "installed": main_profile("main-installed"),
    "unrecorded": main_profile("main-unrecorded", ""),
    "other-version": main_profile("main-other-version", openh264_version("2.6.1")),
    "no-info": main_profile("main-no-info"),
    "linked-library": main_profile("main-linked-library"),
    "linux-library": main_profile("main-linux-library", library="libgmpopenh264.so"),
    "leaving": main_profile("main-leaving", openh264_version("../../outside")),
    "parent": main_profile("main-parent", openh264_version("..")),
    "nameless": main_profile("main-nameless", openh264_version("")),
    "numeric": main_profile(
        "main-numeric", 'user_pref("media.gmp-gmpopenh264.version", 2.6);'
    ),
    "taken": main_profile("main-taken"),
    "absent": [],
}

SCENARIOS: tuple[Scenario, ...] = (
    {
        "name": "a linked install and add-ons that follow the launch",
        "steps": [
            {
                "write": [
                    *LINUX_APP,
                    *ublock("addons/ublock"),
                    file(
                        "addons/consent/manifest.json",
                        manifest(CONSENT_ID, "applications"),
                    ),
                    file("lists/phishing.txt", "||phishing.invalid^\n"),
                    file("profile/extensions/driver@live-web.invalid.xpi", "former"),
                    file("profile/extensions/stale@example.org", "/gone"),
                    file("profile/extensions/other.xpi", "kept"),
                    file(f"profile/extensions/.{CONSENT_ID}.staged", "left"),
                    link("profile/extensions/kept-link", f"{ROOT}/lists/phishing.txt"),
                    file("profile/extensions/kept-directory/inside", "kept"),
                ]
            },
            {
                "prepare": request(
                    "linux",
                    addons=[
                        [UBLOCK_ID, "addons/ublock"],
                        [CONSENT_ID, "addons/consent"],
                    ],
                    phishing_list="lists/phishing.txt",
                    prefs=[
                        ["extensions.autoDisableScopes", 0],
                        ["browser.shell.checkDefaultBrowser", False],
                        ["startup.homepage_welcome_url", ""],
                        ["intl.accept_languages", 'fr-FR, "é" \\ 🐟'],
                        ["toolkit.startup.max_resumed_crashes", -1],
                    ],
                    policy_arguments=[
                        "-DisableAppUpdate",
                        "true",
                        f"-ExtensionSettings__{EXTENSION_ID}__updates_disabled",
                        "true",
                        f"-3rdparty__Extensions__{UBLOCK_ID}__toOverwrite__filterLists__1",
                        "curben-phishing",
                        f"-3rdparty__Extensions__{UBLOCK_ID}__toOverwrite__filterLists__0",
                        "user-filters",
                        "-DefaultSerialGuardSetting",
                        "<integer>3</integer>",
                    ],
                )
            },
            {"tree": []},
            {"remove": ["app/libxul.so"]},
            {
                "write": [
                    file("app/firefox", "newer launcher", "755"),
                    file("app/libmozgtk.so", "gtk"),
                    file("profile-home/install/scratch", "left over"),
                    file("profile-home/install/left/over", "left over"),
                    file("profile-home/install/distribution/old", "left over"),
                    file("lists/phishing.txt", "||newer.invalid^\n"),
                ]
            },
            {
                "prepare": request(
                    "linux",
                    addons=[[UBLOCK_ID, "addons/ublock"]],
                    phishing_list="lists/phishing.txt",
                    policy_arguments=[],
                )
            },
            {"tree": []},
            {"prepare": request("linux")},
            {"tree": []},
        ],
    },
    {
        "name": "a phishing list uBlock Origin cannot take refuses the launch",
        "steps": [
            {
                "write": [
                    *LINUX_APP,
                    *ublock("addons/ublock"),
                    *ublock("addons/unlisted", '{"ublock-filters": {}}'),
                    *ublock("addons/listless", '["curben-phishing"]'),
                    *ublock(
                        "addons/sourceless", '{"curben-phishing": {"contentURL": null}}'
                    ),
                    *ublock(
                        "addons/numbered", '{"curben-phishing": {"contentURL": [1]}}'
                    ),
                    *ublock("addons/broken", '{"curben-phishing": {},}'),
                    *ublock(
                        "addons/latin", '{"curben-phishing": {"title": "caf\\u00e9"}}'
                    ),
                    file("addons/assetless/manifest.json", manifest(UBLOCK_ID)),
                    file("lists/phishing.txt", "||phishing.invalid^\n"),
                    file("lists/blank.txt", " \x0b\x0c\t\r\n"),
                ]
            },
            *(
                {
                    "prepare": request(
                        "linux",
                        addons=[[UBLOCK_ID, f"addons/{addon}"]],
                        phishing_list=f"lists/{phishing_list}",
                    )
                }
                for addon, phishing_list in (
                    ("ublock", "absent.txt"),
                    ("ublock", "blank.txt"),
                    ("unlisted", "phishing.txt"),
                    ("listless", "phishing.txt"),
                    ("sourceless", "phishing.txt"),
                    ("numbered", "phishing.txt"),
                    ("broken", "phishing.txt"),
                    ("assetless", "phishing.txt"),
                    ("latin", "phishing.txt"),
                )
            ),
            {"tree": []},
        ],
    },
    {
        "name": "one copy of the app serves the persistent and the private install",
        "generated_on": COPYING_PLATFORM,
        "steps": [
            {"write": macos_app("browser/Firefox.app")},
            {"prepare": request("macos", app="browser/Firefox.app")},
            {"tree": []},
            {
                "prepare": request(
                    "macos",
                    app="browser/Firefox.app",
                    profile="scratch/profile",
                    home="scratch/home",
                    app_copy_home="profile-home",
                    policy_arguments=["-DisableAppUpdate", "false"],
                )
            },
            {"tree": []},
            {"write": macos_app("browser/Newer.app", "newer launcher")},
            {"remove": ["profile-home/install/Contents/MacOS/XUL"]},
            {"prepare": request("macos", app="browser/Newer.app")},
            {"tree": []},
            {"remove_scratch": "scratch"},
            {"tree": []},
        ],
    },
    {
        "name": "a copy interrupted before its directories opened blocks every launch",
        "generated_on": COPYING_PLATFORM,
        "unprivileged": True,
        "steps": [
            {
                "write": [
                    *macos_app("Firefox.app"),
                    file(
                        "profile-home/.app.staged/Contents/MacOS/firefox", "half", "555"
                    ),
                    directory("profile-home/.app.staged/Contents/MacOS", "555"),
                ]
            },
            {"prepare": request("macos", app="Firefox.app")},
            {"tree": []},
        ],
    },
    {
        "name": "an app that is a symbolic link is refused",
        "generated_on": COPYING_PLATFORM,
        "steps": [
            {
                "write": [
                    file("build/Contents/MacOS/firefox", "launcher", "755"),
                    directory("build/Contents/MacOS", "700"),
                    directory("build/Contents", "700"),
                    directory("build", "700"),
                    link("Firefox.app", f"{ROOT}/build"),
                ]
            },
            {"prepare": request("macos", app="Firefox.app")},
            {"tree": []},
        ],
    },
    {
        "name": "only OpenH264 and its install prefs reach the private profile",
        "steps": [
            {
                "write": [
                    *(entry for entries in CARRY_CASES.values() for entry in entries),
                    *(directory(f"private-{case}", "700") for case in CARRY_CASES),
                    file("private-taken/gmp-gmpopenh264/kept", "there before"),
                ]
            },
            {"remove": ["main-no-info/gmp-gmpopenh264/2.6.0/gmpopenh264.info"]},
            {
                "remove": [
                    "main-linked-library/gmp-gmpopenh264/2.6.0/libgmpopenh264.dylib"
                ]
            },
            {
                "write": [
                    link(
                        "main-linked-library/gmp-gmpopenh264/2.6.0/libgmpopenh264.dylib",
                        f"{ROOT}/main-linked-library/prefs.js",
                    )
                ]
            },
            *(carry(case) for case in CARRY_CASES),
            {"tree": []},
        ],
    },
    {
        "name": "a removed scratch leaves only what it cannot delete",
        "unprivileged": True,
        "steps": [
            {
                "write": [
                    file("outside/kept", "kept"),
                    file("scratch/profile/prefs.js", "prefs"),
                    file("scratch/home/install/firefox", "launcher", "500"),
                    link("scratch/home/outside", f"{ROOT}/outside"),
                    file("scratch/home/locked/inside", "held"),
                    directory("scratch/home/locked", "500"),
                    link("linked-scratch", "outside"),
                ]
            },
            {"remove_scratch": "scratch"},
            {"remove_scratch": "linked-scratch"},
            {"remove_scratch": "absent"},
            {"tree": []},
        ],
    },
)

JSON_TEXTS = (
    ASSETS,
    '{"a": 1.0, "b": 1e16, "c": 1e-5, "d": 123456789.123456789, "e": -0.0}',
    "[NaN, Infinity, -Infinity, 1e999, -1E+999, 0.1, 100, 1E2, 2.5e-10]",
    '"\\ud83d\\ude00 \\ude00\\ud83d \\u00E9"',
    "  [ ]  ",
    '{"": {"": []}}',
    "null",
    "-0",
    "[1,]",
    "{'a': 1}",
    '{"a" 1}',
    '{"a": 1,}',
    "01",
    "1.",
    "1e",
    "[1 2]",
    '"\t"',
    '"\\x"',
    '"\\u12g4"',
    '"open',
    "﻿[]",
    "",
    "[] []",
    "tru",
    "+1",
    ".5",
)

POLICY_ARGUMENTS: tuple[tuple[str, ...], ...] = (
    (),
    ("-DisableAppUpdate", "true", "-DefaultSerialGuardSetting", "<integer>3</integer>"),
    ("-A__b__0", "x", "-A__b__2", "false", "-A__c", "<integer>-007</integer>"),
    ("-A__0__b", "x", "-A__0__c", "y", "-A__1__b", "z", "-Z", "<integer>-0</integer>"),
    ("-é", 'ü"\\\n', "-\U0001f41f", "", "-￿", "1", "-A", "<integer>3</integer> "),
    (
        "-A",
        "x",
        "-A",
        "true",
        "-B__c",
        "x",
        "-B__c",
        "y",
        "-B__d",
        "<integer></integer>",
    ),
    ("-ExtensionSettings__a__7__b@example.org__updates_disabled", "true"),
    ("-A__b", "x", "-A__0", "y", "-A__00", "z"),
    ("-", "bare"),
    ("-____", "blank", "-__0__", "first", "-A__", "", "-A____b", "x"),
    ("-A__0", "x", "-A__2", "y", "-A__1__0__0", "<integer>+1</integer>"),
    ("-A__0", "x", "-A__0__b", "y"),
    ("-A__0__b", "x", "-A__0", "y", "-A__1", "false"),
    ("-DisableAppUpdate",),
    ("DisableAppUpdate", "true"),
    ("it's", "true"),
    ("-A__0", "x", "-A__b", "y"),
    ("-A", "x", "-A__b", "y"),
    ("-A", "true", "-A__0", "y"),
    ("-A__0", "x", "-A__1", "y", "-A__-1", "last"),
    ("-A__0__b", "x", "-A__-1__c", "y", "-A__1", "z", "-A__-2__d", "w"),
    ("-A__0", "x", "-A__-0", "first", "-B__-1", "named"),
    ("-A__0", "x", "-A__-2", "y"),
)

PREFS: tuple[list[list[object]], ...] = (
    [],
    [
        ["xpinstall.signatures.required", False],
        ["extensions.autoDisableScopes", 0],
        ["toolkit.startup.max_resumed_crashes", -1],
        ["startup.homepage_welcome_url", ""],
        ["intl.accept_languages", 'fr-FR, "é" \\ 🐟\x7f\n'],
        ['nä"me', True],
        ["dom.max_script_run_time", 9007199254740993],
    ],
)


def apply_write(root: Path, entries: Sequence[Entry]) -> None:
    for entry in entries:
        path = root / entry["path"]
        if entry["kind"] == "dir":
            path.mkdir(parents=True, exist_ok=True)
            continue
        path.parent.mkdir(parents=True, exist_ok=True)
        if entry["kind"] == "link":
            path.symlink_to(entry["target"].replace(ROOT, str(root)))
        else:
            path.write_bytes(entry["text"].replace(ROOT, str(root)).encode())
    for entry in reversed(entries):
        if "mode" in entry:
            (root / entry["path"]).chmod(int(entry["mode"], 8))


def apply_remove(root: Path, paths: Sequence[str]) -> None:
    for name in paths:
        path = root / name
        if path.is_dir() and not path.is_symlink():
            shutil.rmtree(path)
        else:
            path.unlink()


def driver_config(root: Path, asked: Mapping[str, object]) -> FirefoxDriverConfig:
    copy_home = asked["app_copy_home"]
    phishing_list = asked["phishing_list"]
    addons = cast("list[list[str]]", asked["addons"])
    return FirefoxDriverConfig(
        profile_dir=root / cast("str", asked["profile"]),
        browser_dir=root / cast("str", asked["app"]),
        build=FirefoxBuild.SIGNED,
        release=FirefoxRelease("1.0", "1"),
        profile_authority_path=root / "authority.json",
        home_dir=root / cast("str", asked["home"]),
        app_copy_home=None if copy_home is None else root / cast("str", copy_home),
        addon_paths=tuple(root / path for _, path in addons),
        phishing_list=(
            None if phishing_list is None else root / cast("str", phishing_list)
        ),
        platform=PLATFORMS[cast("str", asked["platform"])],
    )


def python_prepare(root: Path, asked: Mapping[str, object]) -> dict[str, object]:
    config = driver_config(root, asked)
    launch = FirefoxLaunch(
        arguments=(),
        environment={},
        prefs=dict(cast("list[tuple[str, object]]", asked["prefs"])),
        policies=policies_document(cast("list[str]", asked["policy_arguments"])),
    )
    addons = cast("list[list[str]]", asked["addons"])
    try:
        if [identifier for identifier, _ in addons] != list(config.addons):
            raise ValueError("the request names other add-ons than their manifests")
        prepare_profile(config, launch)
    except ProtocolError as error:
        return {"refused": error.detail.replace(str(root), ROOT)}
    except ProtectedPathError as error:
        return {"unsafe": str(error).replace(str(root), ROOT)}
    except OSError as error:
        return {"os_error": type(error).__name__}
    return {"executable": str(config.executable.relative_to(root))}


def python_step(root: Path, step: Step) -> dict[str, object]:
    if "prepare" in step:
        return python_prepare(root, cast("dict[str, object]", step["prepare"]))
    if "carry" in step:
        asked = cast("dict[str, str]", step["carry"])
        carried = carry_media_plugins(root / asked["source"], root / asked["target"])
        return {"carried": list(carried)}
    remove_scratch(root / cast("str", step["remove_scratch"]))
    return {}


def rust_step(binary: Path, root: Path, step: Step) -> dict[str, object]:
    asked = {kind: step[kind] for kind in STEP_KINDS if kind in step}
    ran = subprocess.run(
        [str(binary), str(root)],
        input=json.dumps(asked),
        capture_output=True,
        text=True,
        check=False,
    )
    if ran.returncode != 0:
        raise RuntimeError(f"{binary} failed: {ran.stderr.strip()}")
    return cast("dict[str, object]", json.loads(ran.stdout))


def last_prepare(steps: Sequence[Step]) -> Mapping[str, object] | None:
    asked = [step["prepare"] for step in steps if "prepare" in step]
    return cast("dict[str, object]", asked[-1]) if asked else None


def identity_executable(
    root: Path, path: Path, prepared: Sequence[Mapping[str, object]]
) -> str | None:
    if not path.name.endswith(INSTALL_SOURCE_SUFFIX):
        return None
    for asked in prepared:
        platform = PLATFORMS[cast("str", asked["platform"])]
        app = root / cast("str", asked["app"])
        with contextlib.suppress(OSError):
            if path.read_bytes() == _app_identity(app, platform):
                return f"{ROOT}/{asked['app']}/{platform.executable}"
    return None


def snapshot(
    root: Path, prepared: Sequence[Mapping[str, object]], *, as_bytes: bool = False
) -> list[Entry]:
    entries: list[Entry] = []
    for path in sorted(root.rglob("*")):
        found = path.lstat()
        entry = {"path": str(path.relative_to(root))}
        mode = format(found.st_mode & 0o7777, "03o")
        executable = identity_executable(root, path, prepared)
        if path.is_symlink():
            entry |= {
                "kind": "link",
                "target": os.readlink(path).replace(str(root), ROOT),
            }
        elif path.is_dir():
            entry |= {"kind": "dir", "mode": mode}
        elif path.name == ARCHIVE_NAME:
            entry |= {"kind": "archive", "mode": mode}
        elif executable is not None:
            entry |= {"kind": "identity", "mode": mode, "executable": executable}
        elif as_bytes:
            content = path.read_bytes().replace(os.fsencode(root), ROOT.encode())
            digest = hashlib.sha256(content).hexdigest()
            entry |= {"kind": "file", "mode": mode, "sha256": digest}
        else:
            text = path.read_bytes().decode().replace(str(root), ROOT)
            entry |= {"kind": "file", "mode": mode, "text": text}
        entries.append(entry)
    return entries


def make_removable(root: Path) -> None:
    root.chmod(0o700)
    for directory_path, names, _ in os.walk(root):
        for name in names:
            path = Path(directory_path) / name
            if not path.is_symlink():
                path.chmod(0o700)


@contextlib.contextmanager
def scenario_root() -> Iterator[Path]:
    root = Path(tempfile.mkdtemp(prefix="betake-preparation-")).resolve()
    try:
        yield root
    finally:
        make_removable(root)
        shutil.rmtree(root)


@contextlib.contextmanager
def umask(mask: int) -> Iterator[None]:
    previous = os.umask(mask)
    try:
        yield
    finally:
        os.umask(previous)


def replay(scenario: Scenario, mask: int) -> list[Step]:
    steps: list[Step] = []
    prepared: list[Mapping[str, object]] = []
    with umask(mask), scenario_root() as root:
        for step in cast("list[Step]", scenario["steps"]):
            if "write" in step:
                apply_write(root, cast("list[Entry]", step["write"]))
                steps.append(step)
            elif "remove" in step:
                apply_remove(root, cast("list[str]", step["remove"]))
                steps.append(step)
            elif "tree" in step:
                steps.append({"tree": snapshot(root, prepared)})
            else:
                if "prepare" in step:
                    prepared.append(cast("dict[str, object]", step["prepare"]))
                steps.append({**step, "result": python_step(root, step)})
    return steps


def with_default_modes(open_steps: list[Step], closed_steps: list[Step]) -> list[Step]:
    merged: list[Step] = []
    for opened, closed in zip(open_steps, closed_steps, strict=True):
        if "tree" not in opened:
            if opened != closed:
                raise ValueError(f"a step depends on the umask: {opened} {closed}")
            merged.append(opened)
            continue
        tree: list[Entry] = []
        for one, other in zip(
            cast("list[Entry]", opened["tree"]),
            cast("list[Entry]", closed["tree"]),
            strict=True,
        ):
            modes = DEFAULT_MODES["dir" if one["kind"] == "dir" else "file"]
            if one == other:
                tree.append(one)
            elif (one.get("mode"), other.get("mode")) == modes and (
                {**one, "mode": other["mode"]} == other
            ):
                tree.append({**one, "mode": DEFAULT_MODE})
            else:
                raise ValueError(f"an entry depends on the umask: {one} {other}")
        merged.append({"tree": tree})
    return merged


def generated_here(scenario: Scenario) -> bool:
    return scenario.get("generated_on", sys.platform) == sys.platform and not (
        scenario.get("unprivileged") and os.geteuid() == 0
    )


def tree_vectors(recorded: Mapping[str, Scenario]) -> dict[str, object]:
    scenarios: list[Scenario] = []
    for scenario in SCENARIOS:
        if generated_here(scenario):
            steps = with_default_modes(
                replay(scenario, OPEN_UMASK), replay(scenario, CLOSED_UMASK)
            )
            scenarios.append({**scenario, "steps": steps})
        else:
            scenarios.append(recorded[cast("str", scenario["name"])])
    return {"scenarios": scenarios}


def json_vector(text: str) -> dict[str, object]:
    try:
        return {"text": text, "dumps": json.dumps(json.loads(text))}
    except ValueError:
        return {"text": text, "dumps": None}


def policy_vector(arguments: Sequence[str]) -> dict[str, object]:
    try:
        document = policies_document(arguments)
    except ValueError as error:
        intended = "policy argument" in str(error)
        return {"arguments": list(arguments), "error": str(error) if intended else None}
    except (AttributeError, IndexError, TypeError):
        return {"arguments": list(arguments), "error": None}
    payload = json.dumps(document, indent=2, sort_keys=True) + "\n"
    return {"arguments": list(arguments), "payload": payload}


def text_vectors() -> dict[str, object]:
    return {
        "json": [json_vector(text) for text in JSON_TEXTS],
        "policies": [policy_vector(arguments) for arguments in POLICY_ARGUMENTS],
        "user_js": [
            {
                "prefs": prefs,
                "text": "".join(
                    f"{pref_line(cast('str', name), value)}\n" for name, value in prefs
                ),
            }
            for prefs in PREFS
        ],
    }


def recorded_scenarios() -> dict[str, Scenario]:
    if not TREES_PATH.exists():
        return {}
    recorded = json.loads(TREES_PATH.read_text(encoding="utf-8"))
    return {scenario["name"]: scenario for scenario in recorded["scenarios"]}


def rendered(vectors: object) -> str:
    return json.dumps(vectors, ensure_ascii=False, indent=1, sort_keys=True) + "\n"


def archive_members(path: Path) -> list[tuple[str, bytes]]:
    with zipfile.ZipFile(io.BytesIO(path.read_bytes())) as archive:
        return [(name, archive.read(name)) for name in archive.namelist()]


def archives(root: Path) -> dict[str, list[tuple[str, bytes]]]:
    return {
        str(path.relative_to(root)): archive_members(path)
        for path in sorted(root.rglob(ARCHIVE_NAME))
    }


def identities(root: Path) -> dict[str, tuple[int, int]]:
    return {
        str(path.relative_to(root)): (path.lstat().st_ino, path.lstat().st_mtime_ns)
        for path in sorted(root.rglob("*"))
        if not path.is_dir() or path.is_symlink()
    }


def later(asked: Mapping[str, object]) -> dict[str, object]:
    prefs = [
        [name, "1794160099000" if name == CHANGING_PREF else value]
        for name, value in cast("list[list[object]]", asked["prefs"])
    ]
    return {**asked, "prefs": prefs}


def rewritten(before: Mapping[str, object], after: Mapping[str, object]) -> list[str]:
    return sorted(
        name
        for name in before.keys() | after.keys()
        if before.get(name) != after.get(name)
    )


def compare(binary: Path, scenario: Scenario) -> list[str]:
    name = cast("str", scenario["name"])
    problems: list[str] = []
    prepared: list[Mapping[str, object]] = []
    succeeded = False
    with scenario_root() as python_root, scenario_root() as rust_root:
        compared = 0
        for number, step in enumerate(cast("list[Step]", scenario["steps"]), start=1):
            if "write" in step or "remove" in step:
                for root in (python_root, rust_root):
                    if "write" in step:
                        apply_write(root, cast("list[Entry]", step["write"]))
                    else:
                        apply_remove(root, cast("list[str]", step["remove"]))
                continue
            if "tree" in step:
                continue
            by_python = python_step(python_root, step)
            by_rust = rust_step(binary, rust_root, step)
            if "prepare" in step:
                prepared.append(cast("dict[str, object]", step["prepare"]))
                succeeded = "executable" in by_python
            compared += 1
            if by_python != by_rust:
                problems.append(f"step {number}: Python {by_python}, Rust {by_rust}")
            if snapshot(python_root, prepared, as_bytes=True) != snapshot(
                rust_root, prepared, as_bytes=True
            ):
                problems.append(f"step {number}: the trees differ")
            if archives(python_root) != archives(rust_root):
                problems.append(f"step {number}: the archives differ by member")
        print(f"{name}: {compared} steps, {len(problems)} differences")
        asked = last_prepare(cast("list[Step]", scenario["steps"]))
        if asked is not None and succeeded:
            again: Step = {"prepare": later(asked)}
            for label, root, run in (
                (
                    "Python over its own tree",
                    python_root,
                    lambda root: python_step(root, again),
                ),
                (
                    "Rust over its own tree",
                    rust_root,
                    lambda root: rust_step(binary, root, again),
                ),
            ):
                before = identities(root)
                result = run(root)
                changed = rewritten(before, identities(root))
                print(f"  {label} rewrote {changed}")
                if "executable" not in result:
                    problems.append(f"{label} failed to prepare again: {result}")
                elif changed != [f"{asked['profile']}/{USER_PREFS}"]:
                    problems.append(f"{label} rewrote {changed}")
    return [f"{name}: {problem}" for problem in problems]


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m tests.firefox_preparation")
    parser.add_argument("rust", type=Path, help="the built preparation_step example")
    binary = parser.parse_args(argv).rust.resolve()
    problems = [
        problem
        for scenario in SCENARIOS
        if generated_here(scenario)
        for problem in compare(binary, scenario)
    ]
    for problem in problems:
        print(problem)
    return 1 if problems else 0


if __name__ == "__main__":
    raise SystemExit(main())
