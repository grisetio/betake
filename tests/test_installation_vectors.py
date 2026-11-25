from __future__ import annotations

import contextlib
import io
import json
import os
import struct
import tempfile
import unittest
from collections.abc import Iterator, Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Final
from unittest import mock

from betake import installation
from betake.installation import InstallationPaths
from betake.machine_identity import (
    MachineIdentity,
    MachineIdentityError,
    encoded_identity,
    load_machine_identity,
)
from betake.page_classifier import registrable_site
from betake.registry import PRIVATE_BROWSER_IDLE_STOP_SECONDS, SEARCH_ENGINES
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

VECTORS_DIR: Final = Path(__file__).resolve().parents[1] / "fixtures" / "installation"
SETTINGS_PATH: Final = VECTORS_DIR / "settings.json"
LAUNCH_SETTINGS_PATH: Final = VECTORS_DIR / "launch-settings.json"
WRITE_VARIABLE: Final = "BETAKE_WRITE_INSTALLATION_VECTORS"
PREFIX: Final = "BETAKE_"
LAUNCH_ROOT: Final = "/launch"
READS_LAUNCH_SETTINGS: Final = hasattr(installation, "FIREFOX_PREFS_ENV")
BASE: Final[Mapping[str, str]] = {
    "SOCKET_PATH": "/run/betake/broker.sock",
    "DATA_DIR": "/data/betake",
    "RUNTIME_DIR": "/run/betake",
    "FIREFOX_PATCHED_BROWSER_DIR": "/opt/firefox",
}
ENGINE: Final = "BROKER_ENGINE"
BROWSER: Final = "FIREFOX_PATCHED_BROWSER_DIR"
LINE: Final = "FIREFOX_RELEASE_LINE"
ADDONS: Final = "ADDON_PATHS"
NO_ADDONS: Final = "DISABLE_ADDONS"
PHISHING: Final = "UBLOCK_PHISHING_LIST"
SITES: Final = "ACCOUNT_TIER_SITES"
HELPER: Final = "TAILNET_HELPER"
LOOPBACK: Final = "SERVE_VIEW_ON_LOOPBACK"
PREFS: Final = "FIREFOX_PREFS"
REFUSE: Final = "REFUSE_NONLOCAL_CONNECTIONS"
IDENTITY: Final = "MACHINE_IDENTITY"
OUTPUT: Final = "BROWSER_OUTPUT"
IDLE: Final = "PRIVATE_IDLE_STOP_SECONDS"
START: Final = "START_BROWSER"
SEARCH: Final = "SEARCH_ENGINES"
PREFS_FILE: Final = f"{LAUNCH_ROOT}/prefs.json"
SEARCH_FILE: Final = f"{LAUNCH_ROOT}/search.json"
IDENTITY_FILE: Final = f"{LAUNCH_ROOT}/identity/machine-identity.json"
INTEGER_DIGIT_LIMIT: Final = 4300

Changes = Mapping[str, str | None]

SETTINGS_CASES: Final[tuple[tuple[str, Changes], ...]] = (
    ("only-the-required-variables", {}),
    ("socket-path-missing", {"SOCKET_PATH": None}),
    ("socket-path-empty", {"SOCKET_PATH": ""}),
    ("socket-path-and-data-dir-missing", {"SOCKET_PATH": None, "DATA_DIR": None}),
    ("socket-path-normalised", {"SOCKET_PATH": "/run//betake/./broker.sock"}),
    ("data-dir-missing", {"DATA_DIR": None}),
    ("data-dir-empty", {"DATA_DIR": ""}),
    ("runtime-dir-missing", {"RUNTIME_DIR": None}),
    ("runtime-dir-empty", {"RUNTIME_DIR": ""}),
    ("browser-dir-missing", {BROWSER: None}),
    ("browser-dir-empty", {BROWSER: ""}),
    (
        "every-required-path-missing",
        {"DATA_DIR": None, "RUNTIME_DIR": "", BROWSER: None},
    ),
    ("engine-patched", {ENGINE: "firefox-patched"}),
    ("engine-empty", {ENGINE: ""}),
    ("engine-unknown", {ENGINE: "camoufox"}),
    ("engine-other-case", {ENGINE: "Firefox-Patched"}),
    ("engine-retired", {ENGINE: "firefox-signed"}),
    ("engine-unknown-before-missing-paths", {ENGINE: "chrome", "DATA_DIR": None}),
    ("release-line-rapid", {LINE: "rapid"}),
    ("release-line-esr", {LINE: "esr"}),
    ("release-line-empty", {LINE: ""}),
    ("release-line-unknown", {LINE: "beta"}),
    ("release-line-other-case", {LINE: "ESR"}),
    ("release-line-padded", {LINE: " esr"}),
    ("addon-paths-empty", {ADDONS: ""}),
    ("addon-paths-single", {ADDONS: "/addons/ublock"}),
    ("addon-paths-keep-their-order", {ADDONS: "/addons/z:/addons/a:/addons/m"}),
    ("addon-paths-relative", {ADDONS: "addons/ublock:./addons/consent"}),
    ("addon-paths-leading-empty-entry", {ADDONS: ":/addons/a"}),
    ("addon-paths-trailing-empty-entry", {ADDONS: "/addons/a:"}),
    ("addon-paths-inner-empty-entry", {ADDONS: "/addons/a::/addons/b"}),
    ("addon-paths-only-a-separator", {ADDONS: ":"}),
    ("addon-paths-repeated", {ADDONS: "/addons/a:/addons/b:/addons/a"}),
    ("addon-paths-repeated-behind-a-trailing-slash", {ADDONS: "/addons/a:/addons/a/"}),
    ("addon-paths-repeated-behind-a-dot", {ADDONS: "/addons/a:/addons/./a"}),
    ("addon-paths-repeated-behind-slashes", {ADDONS: "/addons//a:/addons/a"}),
    ("addon-paths-repeated-relative", {ADDONS: "./a:a"}),
    ("addon-paths-repeated-current-directory", {ADDONS: ".:./"}),
    (
        "addon-paths-two-and-one-leading-slashes-differ",
        {ADDONS: "//addons/a:/addons/a"},
    ),
    ("addon-paths-three-leading-slashes-are-one", {ADDONS: "///addons/a:/addons/a"}),
    ("addon-paths-parent-steps-are-kept", {ADDONS: "/addons/x/../a:/addons/a"}),
    ("addon-paths-empty-entry-before-a-repeat", {ADDONS: "/a:/a:"}),
    ("disable-addons-off", {NO_ADDONS: "0"}),
    ("disable-addons-on", {NO_ADDONS: "1", ADDONS: "/addons/a"}),
    ("disable-addons-empty", {NO_ADDONS: ""}),
    ("disable-addons-word", {NO_ADDONS: "true"}),
    ("disable-addons-padded", {NO_ADDONS: " 1"}),
    ("disable-addons-two-digits", {NO_ADDONS: "01"}),
    ("phishing-list", {PHISHING: "/lists//phishing.txt"}),
    ("phishing-list-empty", {PHISHING: ""}),
    ("account-sites-empty", {SITES: ""}),
    ("account-sites-single", {SITES: "example.com"}),
    (
        "account-sites-are-trimmed-and-lowered",
        {SITES: " Example.COM ,\tExample.Co.UK\n"},
    ),
    ("account-sites-keep-order-and-repeats", {SITES: "b.example,a.example,b.example"}),
    ("account-sites-trailing-comma", {SITES: "example.com,"}),
    ("account-sites-only-spaces", {SITES: "  "}),
    ("account-sites-only-a-comma", {SITES: ","}),
    ("account-sites-top-level-domain", {SITES: "com"}),
    ("account-sites-inner-space", {SITES: "a b"}),
    ("account-sites-subdomain", {SITES: "www.example.com"}),
    ("account-sites-public-suffix", {SITES: "co.uk"}),
    ("account-sites-below-a-public-suffix", {SITES: "example.co.uk"}),
    ("account-sites-url", {SITES: "https://example.com"}),
    ("account-sites-with-a-path", {SITES: "example.com/login"}),
    ("account-sites-with-a-port", {SITES: "example.com:8443"}),
    ("account-sites-trailing-dot", {SITES: "example.com."}),
    ("account-sites-localhost", {SITES: "localhost"}),
    ("account-sites-single-label", {SITES: "intranet"}),
    ("account-sites-public-address", {SITES: "8.8.8.8"}),
    ("account-sites-private-address", {SITES: "192.168.1.10"}),
    ("account-sites-international-name", {SITES: "b\u00fccher.de"}),
    ("account-sites-punycode-name", {SITES: "xn--bcher-kva.de"}),
    ("account-sites-separator-control-is-trimmed", {SITES: "\x1cexample.com\x1f"}),
    ("account-sites-no-break-space-is-trimmed", {SITES: "\u00a0example.com\u3000"}),
    ("account-sites-second-entry-refused", {SITES: "example.com,www.example.org"}),
    ("tailnet-helper", {HELPER: "/opt/betake/bin/betake-tailnet"}),
    ("tailnet-helper-empty", {HELPER: ""}),
    ("tailnet-helper-under-a-relative-data-dir", {HELPER: "helper", "DATA_DIR": "."}),
    ("serve-view-on-loopback-off", {LOOPBACK: "0"}),
    ("serve-view-on-loopback-on", {LOOPBACK: "1"}),
    ("serve-view-on-loopback-empty", {LOOPBACK: ""}),
    ("serve-view-on-loopback-word", {LOOPBACK: "yes"}),
    (
        "paths-normalised",
        {
            "DATA_DIR": "/data//betake/./state/",
            "RUNTIME_DIR": "/run/betake/../betake",
            BROWSER: "///opt/firefox",
        },
    ),
    (
        "paths-with-two-leading-slashes",
        {"DATA_DIR": "//data", "RUNTIME_DIR": "//", BROWSER: "//opt//firefox/"},
    ),
    (
        "paths-relative",
        {"DATA_DIR": "state/data", "RUNTIME_DIR": "./", BROWSER: "./firefox"},
    ),
    ("paths-at-the-root", {"DATA_DIR": "/", "RUNTIME_DIR": "/"}),
    (
        "errors-release-line-first",
        {LINE: "nightly", ADDONS: "/a:/a", NO_ADDONS: "x", SITES: "a.b.c.example"},
    ),
    (
        "errors-addon-paths-second",
        {ADDONS: "/a:/a", NO_ADDONS: "x", SITES: "www.example.com", LOOPBACK: "x"},
    ),
    (
        "errors-disable-addons-third",
        {NO_ADDONS: "x", SITES: "www.example.com", LOOPBACK: "x"},
    ),
    ("errors-account-sites-fourth", {SITES: "www.example.com", LOOPBACK: "x"}),
    (
        "errors-missing-paths-before-release-line",
        {"RUNTIME_DIR": None, LINE: "nightly"},
    ),
)


@dataclass(frozen=True)
class LaunchCase:
    name: str
    changes: Changes
    files: Mapping[str, bytes] = field(default_factory=dict)
    identities: Mapping[str, bytes] = field(default_factory=dict)


def prefs(name: str, content: bytes, **changes: str | None) -> LaunchCase:
    return LaunchCase(name, {PREFS: PREFS_FILE, **changes}, {PREFS_FILE: content})


def search(name: str, content: bytes, **changes: str | None) -> LaunchCase:
    return LaunchCase(name, {SEARCH: SEARCH_FILE, **changes}, {SEARCH_FILE: content})


def idle(name: str, value: str) -> LaunchCase:
    return LaunchCase(f"idle-stop-{name}", {IDLE: value})


BING: Final = (
    b'{"host":"127.0.0.1:8001","url_template":"http://127.0.0.1:8001/?q={query}"}'
)
DUCK: Final = b'{"url_template":"http://ddg.test/s?{query}","host":"ddg.test"}'

LAUNCH_CASES: Final[tuple[LaunchCase, ...]] = (
    LaunchCase("no-launch-settings", {}),
    LaunchCase(
        "launch-settings-empty",
        {PREFS: "", IDENTITY: "", OUTPUT: "", IDLE: "", SEARCH: ""},
    ),
    prefs(
        "prefs-of-each-kind-in-file-order",
        b'{"z.flag":true,"a.flag":false,"count":7,"below":-12,"zero":-0,'
        b'"wide":123456789012345678901234567890,"name":"betake","empty":"",'
        b'"accent":"caf\xc3\xa9 \\ud83d\\ude00 \\u00e9"}',
    ),
    prefs("prefs-empty-object", b" {\r\n} \n"),
    prefs("prefs-repeated-name-keeps-its-place", b'{"a":1,"b":2,"a":"last"}'),
    prefs("prefs-repeated-name-refused-by-its-last-value", b'{"a":1,"a":1.5}'),
    prefs(
        "prefs-lone-surrogate-replaced-by-a-repeated-name",
        b'{"pref":"\\ud800","pref":true}',
    ),
    prefs(
        "prefs-path-normalised", b'{"a":1}', **{PREFS: f"{LAUNCH_ROOT}//./prefs.json"}
    ),
    LaunchCase("prefs-file-missing", {PREFS: f"{LAUNCH_ROOT}/absent.json"}),
    LaunchCase("prefs-file-is-a-directory", {PREFS: LAUNCH_ROOT}),
    prefs("prefs-not-utf8", b'{"a":"\xff"}'),
    prefs("prefs-empty-file", b""),
    prefs("prefs-byte-order-mark", b'\xef\xbb\xbf{"a":1}'),
    prefs("prefs-trailing-comma", b'{"a":1,}'),
    prefs("prefs-single-quotes", b"{'a':1}"),
    prefs("prefs-unquoted-name", b"{a:1}"),
    prefs("prefs-two-documents", b'{"a":1}{"b":2}'),
    prefs("prefs-unfinished", b'{"a":1'),
    prefs("prefs-control-character-in-text", b'{"a":"\t"}'),
    prefs("prefs-unknown-escape", b'{"a":"\\x41"}'),
    prefs("prefs-leading-zero", b'{"a":01}'),
    prefs("prefs-bare-minus", b'{"a":-}'),
    prefs("prefs-fraction-without-digits", b'{"a":1.}'),
    prefs("prefs-exponent-without-digits", b'{"a":1e}'),
    prefs("prefs-capitalised-literal", b'{"a":True}'),
    prefs(
        "prefs-integer-over-the-digit-limit",
        b'{"a":' + b"9" * (INTEGER_DIGIT_LIMIT + 1) + b"}",
    ),
    prefs(
        "prefs-float-over-the-integer-digit-limit",
        b'{"a":' + b"9" * (INTEGER_DIGIT_LIMIT + 1) + b".0}",
    ),
    prefs("prefs-list", b"[]"),
    prefs("prefs-text", b'"prefs"'),
    prefs("prefs-number", b"7"),
    prefs("prefs-null", b"null"),
    prefs("prefs-float-value", b'{"a":1.0}'),
    prefs("prefs-exponent-value", b'{"a":1e2}'),
    prefs("prefs-null-value", b'{"a":null}'),
    prefs("prefs-list-value", b'{"a":[1,"x",{"b":[]}]}'),
    prefs("prefs-object-value", b'{"a":{"b":1}}'),
    prefs("prefs-not-a-number-value", b'{"a":NaN}'),
    prefs("prefs-infinite-values", b'{"a":[Infinity,-Infinity]}'),
    prefs("prefs-bad-value-after-good-ones", b'{"a":1,"b":"x","c":null}'),
    LaunchCase("refuse-nonlocal-off", {REFUSE: "0"}),
    LaunchCase("refuse-nonlocal-on", {REFUSE: "1"}),
    LaunchCase("refuse-nonlocal-empty", {REFUSE: ""}),
    LaunchCase("refuse-nonlocal-word", {REFUSE: "on"}),
    LaunchCase(
        "identity-pinned",
        {IDENTITY: f"{LAUNCH_ROOT}/identity//machine-identity.json"},
        identities={IDENTITY_FILE: encoded_identity(SYNTHETIC_IDENTITY)},
    ),
    LaunchCase("identity-file-missing", {IDENTITY: IDENTITY_FILE}),
    LaunchCase(
        "identity-file-not-an-object",
        {IDENTITY: IDENTITY_FILE},
        identities={IDENTITY_FILE: b"[]"},
    ),
    LaunchCase("browser-output", {OUTPUT: f"{LAUNCH_ROOT}/browser.log"}),
    idle("whole", "30"),
    idle("fraction", "0.5"),
    idle("leading-point", ".5"),
    idle("trailing-point", "5."),
    idle("exponent", "1E3"),
    idle("signed", "+5"),
    idle("padded", " \t7\n"),
    idle("underscores-between-digits", "1_0.2_5e0_1"),
    idle("underscores-between-arabic-indic-digits", "\u0661_\u0662.\u0665"),
    idle("smallest", "5e-324"),
    idle("largest", "1.7976931348623157e308"),
    idle("many-digits", "0.1000000000000000055511151231257827021181583404541015625"),
    idle("zero", "0"),
    idle("negative-zero", "-0.0"),
    idle("negative", "-1"),
    idle("underflow-to-zero", "1e-400"),
    idle("infinite", "inf"),
    idle("infinite-word", "Infinity"),
    idle("overflow-to-infinite", "1e400"),
    idle("not-a-number", "nan"),
    idle("word", "soon"),
    idle("hexadecimal", "0x10"),
    idle("two-numbers", "1 2"),
    idle("doubled-underscore", "1__0"),
    idle("leading-underscore", "_1"),
    idle("trailing-underscore", "1_"),
    idle("underscore-beside-the-point", "1_.5"),
    idle("separator-control-in-ascii-text", "\x1c5"),
    idle("separator-control-beside-a-no-break-space", "\x1c5\u00a0"),
    idle("no-break-spaces", "\u00a05\u3000"),
    idle("bare-point", "."),
    idle("bare-exponent", "e5"),
    LaunchCase("start-browser-off", {START: "0"}),
    LaunchCase("start-browser-on", {START: "1"}),
    LaunchCase("start-browser-empty", {START: ""}),
    LaunchCase("start-browser-word", {START: "now"}),
    search("search-one-engine", b'{"bing":' + BING + b"}"),
    search(
        "search-engines-in-file-order",
        b'{"bing":' + BING + b',"duckduckgo":' + DUCK + b"}",
    ),
    search(
        "search-repeated-engine-keeps-its-place",
        b'{"bing":{},"duckduckgo":' + DUCK + b',"bing":' + BING + b"}",
    ),
    LaunchCase("search-file-missing", {SEARCH: f"{LAUNCH_ROOT}/absent.json"}),
    search("search-not-json", b"bing"),
    search("search-empty-object", b"{}"),
    search("search-list", b'["bing"]'),
    search("search-null", b"null"),
    search("search-unknown-engine", b'{"altavista":' + BING + b"}"),
    search("search-unknown-engine-with-an-apostrophe", b'{"it\'s":1}'),
    search("search-unknown-engine-with-both-quotes", b'{"\\"it\'s\\"":1}'),
    search(
        "search-unknown-engine-with-controls",
        b'{"a\\\\b\\n\\t\\r\\u0001\\u007f\\u0085":1}',
    ),
    search("search-unknown-engine-zero-width-space", b'{"\\u200b":1}'),
    search("search-unknown-engine-lone-surrogate", b'{"\\ud800":1}'),
    search("search-unknown-engine-empty-name", b'{"":1}'),
    search("search-unknown-engine-other-case", b'{"Bing":' + BING + b"}"),
    search("search-unknown-engine-after-a-good-one", b'{"bing":' + BING + b',"x":1}'),
    search("search-bad-place-before-an-unknown-engine", b'{"bing":1,"x":1}'),
    search("search-place-not-an-object", b'{"bing":"127.0.0.1"}'),
    search(
        "search-place-without-a-host", b'{"bing":{"url_template":"http://a/{query}"}}'
    ),
    search(
        "search-place-with-an-extra-part",
        b'{"bing":{"host":"a","url_template":"http://a/{query}","name":"b"}}',
    ),
    search(
        "search-place-empty-host",
        b'{"bing":{"host":"","url_template":"http://a/{query}"}}',
    ),
    search(
        "search-place-host-not-text",
        b'{"bing":{"host":1,"url_template":"http://a/{query}"}}',
    ),
    search(
        "search-place-template-not-text", b'{"bing":{"host":"a","url_template":null}}'
    ),
    search(
        "search-place-without-the-query",
        b'{"bing":{"host":"a","url_template":"http://a/"}}',
    ),
    search(
        "search-place-of-a-not-a-number",
        b'{"bing":{"host":NaN,"url_template":"http://a/{query}"}}',
    ),
    prefs("errors-loopback-flag-before-prefs", b"[]", **{LOOPBACK: "x"}),
    prefs("errors-prefs-before-refuse-nonlocal", b"[]", **{REFUSE: "x"}),
    LaunchCase(
        "errors-refuse-nonlocal-before-identity", {REFUSE: "x", IDENTITY: IDENTITY_FILE}
    ),
    LaunchCase(
        "errors-identity-before-idle-stop", {IDENTITY: IDENTITY_FILE, IDLE: "0"}
    ),
    LaunchCase("errors-idle-stop-before-start-browser", {IDLE: "0", START: "x"}),
    search("errors-start-browser-before-search", b"[]", **{START: "x"}),
    search("errors-socket-path-before-search", b"[]", SOCKET_PATH=None),
)


def environment_of(changes: Changes) -> dict[str, str]:
    values = {**BASE, **changes}
    return {
        f"{PREFIX}{name}": value for name, value in values.items() if value is not None
    }


def text(path: Path | None) -> str | None:
    return None if path is None else str(path)


def shown(paths: InstallationPaths) -> dict[str, object]:
    tailnet = paths.tailnet
    return {
        "data_dir": str(paths.data_dir),
        "runtime_dir": str(paths.runtime_dir),
        "browser_dir": str(paths.browser_dir),
        "engine": paths.engine.value,
        "release_line": paths.release_line.value,
        "addon_paths": [str(path) for path in paths.addon_paths],
        "disable_addons": paths.disable_addons,
        "phishing_list": text(paths.phishing_list),
        "account_sites": list(paths.account_sites),
        "tailnet_helper": text(paths.tailnet_helper),
        "serve_view_on_loopback": paths.serve_view_on_loopback,
        "journal_dir": str(paths.journal_dir),
        "capture_dir": str(paths.capture_dir),
        "look_dir": str(paths.look_dir),
        "download_dir": str(paths.download_dir),
        "firefox_profile_dir": str(paths.firefox_profile_dir),
        "firefox_profile_authority_path": str(paths.firefox_profile_authority_path),
        "machine_identity_path": str(paths.machine_identity_path),
        "tailnet": None
        if tailnet is None
        else {"helper": str(tailnet.helper), "state_dir": str(tailnet.state_dir)},
    }


def shown_pref(value: object) -> dict[str, object]:
    if isinstance(value, bool):
        return {"boolean": value}
    if isinstance(value, int):
        return {"integer": str(value)}
    return {"text": value}


def float_bits(seconds: float) -> str:
    return struct.pack(">d", seconds).hex()


def shown_search_engines(engines: Any) -> list[dict[str, object]]:
    return [
        {
            "name": engine.name,
            "host": engine.host,
            "url_template": engine.url_template,
        }
        for engine in engines
    ]


def shown_launch(paths: InstallationPaths, pinned: str | None) -> dict[str, object]:
    held: dict[str, Any] = vars(paths)
    return {
        **shown(paths),
        "firefox_prefs": [
            [name, shown_pref(value)] for name, value in held["firefox_prefs"].items()
        ],
        "refuse_nonlocal_connections": held["refuse_nonlocal_connections"],
        "machine_identity": pinned if held["machine_identity"] is not None else None,
        "browser_output": text(held["browser_output"]),
        "private_idle_stop_seconds": float_bits(held["private_idle_stop_seconds"]),
        "start_browser": held["start_browser"],
        "search_engines": shown_search_engines(held["search_engines"]),
    }


class Launched(Exception):
    def __init__(self, socket_path: Path, paths: InstallationPaths) -> None:
        super().__init__()
        self.socket_path = socket_path
        self.paths = paths


def launch(socket_path: Path, paths: InstallationPaths, **_options: object) -> None:
    raise Launched(socket_path, paths)


class Joins:
    def __init__(self) -> None:
        self.sites: dict[str, str | None] = {}
        self.identities: dict[str, str | None] = {}
        self.pinned: str | None = None

    def registrable_site(self, url: str) -> str | None:
        site = registrable_site(url)
        self.sites[url] = site
        return site

    def load_machine_identity(self, path: Path) -> MachineIdentity:
        try:
            identity = load_machine_identity(path)
        except MachineIdentityError as error:
            self.identities[str(path)] = str(error)
            raise
        self.identities[str(path)] = None
        self.pinned = str(path)
        return identity

    @contextlib.contextmanager
    def joined(self, *, launch_settings: bool) -> Iterator[None]:
        with contextlib.ExitStack() as patches:
            patches.enter_context(
                mock.patch.object(
                    installation, "registrable_site", self.registrable_site
                )
            )
            if launch_settings:
                patches.enter_context(
                    mock.patch.object(
                        installation,
                        "load_machine_identity",
                        self.load_machine_identity,
                    )
                )
            yield


def served(environment: Mapping[str, str]) -> Launched | str:
    refusal = io.StringIO()
    with (
        mock.patch.dict(os.environ, environment, clear=True),
        mock.patch.object(installation, "remove_leftover_credentials"),
        mock.patch.object(installation, "firefox_driver_config"),
        mock.patch.object(installation, "create_production_broker", launch),
        contextlib.redirect_stderr(refusal),
    ):
        try:
            status = installation.serve_installation_from_environment([])
        except Launched as launched:
            return launched
    prefix = f"{installation.BROKER_PROGRAM}: "
    shown = refusal.getvalue()
    if status != 1 or not shown.startswith(prefix) or not shown.endswith("\n"):
        raise AssertionError(f"the broker neither launched nor refused: {shown!r}")
    return shown.removeprefix(prefix).removesuffix("\n")


def read(
    name: str, environment: Mapping[str, str], *, launch_settings: bool
) -> dict[str, object]:
    joins = Joins()

    def settings(paths: InstallationPaths) -> dict[str, object]:
        return shown_launch(paths, joins.pinned) if launch_settings else shown(paths)

    with joins.joined(launch_settings=launch_settings):
        try:
            installed: dict[str, object] = {
                "settings": settings(InstallationPaths.from_environment(environment))
            }
        except RuntimeError as error:
            installed = {"error": str(error)}
        launched = served(environment)
    if isinstance(launched, Launched):
        if installed != {"settings": settings(launched.paths)}:
            raise AssertionError(f"{name}: the broker read other settings")
        broker: dict[str, object] = {"socket_path": str(launched.socket_path)}
    else:
        broker = {"error": launched}
    record: dict[str, object] = {
        "name": name,
        "environment": dict(environment),
        "registrable_sites": joins.sites,
        "installation": installed,
        "broker": broker,
    }
    if launch_settings:
        record["identities"] = joins.identities
    return record


def settings_vectors() -> dict[str, object]:
    return {
        "cases": [
            read(name, environment_of(changes), launch_settings=False)
            for name, changes in SETTINGS_CASES
        ]
    }


def written(root: Path, placed: Mapping[str, bytes]) -> None:
    for place, content in placed.items():
        path = root / Path(place).relative_to(LAUNCH_ROOT)
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        path.write_bytes(content)
        path.chmod(0o600)


def launch_vectors() -> dict[str, object]:
    cases: list[object] = []
    for case in LAUNCH_CASES:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            written(root, {**case.files, **case.identities})
            environment = {
                name: value.replace(LAUNCH_ROOT, str(root))
                for name, value in environment_of(case.changes).items()
            }
            record = read(case.name, environment, launch_settings=True)
            record["files"] = {
                place: content.decode("latin-1")
                for place, content in case.files.items()
            }
            cases.append(json.loads(json.dumps(record).replace(str(root), LAUNCH_ROOT)))
    return {
        "private_idle_stop_seconds": float_bits(PRIVATE_BROWSER_IDLE_STOP_SECONDS),
        "search_engines": shown_search_engines(SEARCH_ENGINES),
        "cases": cases,
    }


def rendered(vectors: Mapping[str, object]) -> str:
    return json.dumps(vectors, indent=1) + "\n"


class InstallationVectorTests(unittest.TestCase):
    def check(self, path: Path, vectors: Mapping[str, object]) -> None:
        if os.environ.get(WRITE_VARIABLE) == "1":
            path.write_text(rendered(vectors), encoding="utf-8")
        self.assertEqual(
            rendered(vectors),
            path.read_text(encoding="utf-8"),
            f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
            "unittest tests.test_installation_vectors",
        )

    def test_the_recorded_settings_are_what_python_reads(self) -> None:
        self.check(SETTINGS_PATH, settings_vectors())

    @unittest.skipUnless(
        READS_LAUNCH_SETTINGS,
        "this Python does not read the launch settings of #614 yet",
    )
    def test_the_recorded_launch_settings_are_what_python_reads(self) -> None:
        self.check(LAUNCH_SETTINGS_PATH, launch_vectors())

    def test_names_are_unique(self) -> None:
        names = [name for name, _ in SETTINGS_CASES]
        names.extend(case.name for case in LAUNCH_CASES)

        self.assertEqual(len(names), len(set(names)))


if __name__ == "__main__":
    unittest.main()
