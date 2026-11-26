from __future__ import annotations

import asyncio
import contextlib
import functools
import io
import json
import os
import stat
import subprocess
import sys
import tempfile
import unittest
from collections.abc import Callable, Iterator, Mapping
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Final
from unittest import mock

from betake import installation
from betake.firefox_addons import enabled_addons
from betake.firefox_driver import PATCH_MANIFEST, find_app, read_release
from betake.firefox_install import LINUX, MACOS, FirefoxPlatform
from betake.installation import InstallationPaths, setup_firefox_installation
from betake.launch_failures import classify_launch_failure
from betake.machine_identity import encoded_identity
from betake.machine_measure import MachineMeasureError, MeasuredMachine
from betake.machine_setup import MachineSetup
from betake.protocol import ProtocolError
from tests.test_machine_vectors import SERVER, ZONE_DIRECTORY, machine, use_zones

VECTORS_PATH: Final = (
    Path(__file__).resolve().parents[1]
    / "fixtures"
    / "installation"
    / "preparation.json"
)
WRITE_VARIABLE: Final = "BETAKE_WRITE_INSTALLATION_VECTORS"
ROOT: Final = "{root}"
UMASK: Final = 0o022
PLATFORMS: Final[Mapping[str, FirefoxPlatform]] = {"linux": LINUX, "macos": MACOS}
SYSTEMS: Final[Mapping[str, str]] = {"linux": "linux", "macos": "darwin"}
BROWSER: Final = "firefox-patched"
MAC_APP: Final = f"{BROWSER}/Nightly.app"
REPOSITORY: Final = "repository"
VERSION: Final = "159.0"
TAG: Final = "FIREFOX_159_0_RELEASE"
ESR_VERSION: Final = "140.5.0"
ESR_TAG: Final = "FIREFOX_140_5_0esr_RELEASE"
BUILD_ID: Final = "20261101031749"
PYTHON_NESTING: Final = 9994
INTEGER_DIGIT_LIMIT: Final = 4300
PREPARED_PLACES: Final = ("data", "runtime")
DIRECTORY: Final = "directory"
FILE: Final = "file"
SYMLINK: Final = "symlink"

Runs = tuple[tuple[str, int], ...]


@dataclass(frozen=True)
class Entry:
    path: str
    kind: str
    mode: int = 0o700
    content: Runs = ()
    target: str = ""

    def record(self) -> dict[str, object]:
        if self.kind == SYMLINK:
            return {"path": self.path, "kind": SYMLINK, "target": self.target}
        record: dict[str, object] = {
            "path": self.path,
            "kind": self.kind,
            "mode": f"{self.mode:04o}",
        }
        if self.kind == FILE:
            record["content"] = [[text, count] for text, count in self.content]
        return record

    def payload(self) -> bytes:
        return b"".join(text.encode("latin-1") * count for text, count in self.content)


def directory(path: str, mode: int = 0o755) -> Entry:
    return Entry(path, DIRECTORY, mode)


def file(path: str, content: bytes | Runs = b"", mode: int = 0o644) -> Entry:
    runs = ((content.decode("latin-1"), 1),) if isinstance(content, bytes) else content
    return Entry(path, FILE, mode, runs)


def symlink(path: str, target: str) -> Entry:
    return Entry(path, SYMLINK, target=target)


def manifest(tag: object = TAG, **fields: object) -> bytes:
    return json.dumps({"format": 1, "tag": tag, "patches": [], **fields}).encode()


def nested(opening: str, closing: str, depth: int) -> Runs:
    head = f'{{"format": 1, "tag": "{TAG}", "patches": [], "deep": '
    return ((head, 1), (opening, depth - 1), ("1", 1), (closing, depth - 1), ("}", 1))


def ini(version: str) -> bytes:
    return f"[App]\nVersion={version}\nBuildID={BUILD_ID}\n".encode()


def browser(
    platform: str, version: str, patch_manifest: bytes | Runs | None
) -> tuple[Entry, ...]:
    if platform == "macos":
        resources = f"{MAC_APP}/Contents/Resources"
        entries = [
            directory(BROWSER),
            directory(MAC_APP),
            directory(f"{MAC_APP}/Contents"),
            directory(f"{MAC_APP}/Contents/MacOS"),
            file(f"{MAC_APP}/Contents/MacOS/firefox", mode=0o755),
            directory(resources),
        ]
    else:
        resources = BROWSER
        entries = [directory(BROWSER), file(f"{BROWSER}/firefox", mode=0o755)]
    entries.append(file(f"{resources}/application.ini", ini(version)))
    if patch_manifest is not None:
        entries.append(file(f"{resources}/betake-patches.json", patch_manifest))
    return tuple(entries)


def addon(name: str, gecko_id: str | None) -> tuple[Entry, ...]:
    settings = {} if gecko_id is None else {"gecko": {"id": gecko_id}}
    content = json.dumps({"browser_specific_settings": settings}).encode()
    return (directory(name), file(f"{name}/manifest.json", content))


def written_addon(name: str, content: bytes) -> tuple[Entry, ...]:
    return (directory(name), file(f"{name}/manifest.json", content))


UBLOCK: Final = addon("ublock", "uBlock0@raymondhill.net")
CONSENT: Final = addon("consent", "gdpr@cavi.au.dk")


@dataclass(frozen=True)
class Preparation:
    name: str
    platform: str = "linux"
    host: str | None = None
    version: str = VERSION
    patch_manifest: bytes | Runs | None = field(default_factory=manifest)
    line: str | None = None
    addons: tuple[str, ...] = ("ublock",)
    disable_addons: bool = False
    tree: tuple[Entry, ...] = UBLOCK
    removed: tuple[str, ...] = ()
    later: tuple[Entry, ...] = ()
    measure_error: str | None = None
    repository: str = REPOSITORY

    def entries(self) -> tuple[Entry, ...]:
        built = browser(self.platform, self.version, self.patch_manifest)
        repository = () if self.repository == "." else (directory(self.repository),)
        return (*built, *repository, *self.tree)

    def environment(self) -> dict[str, str]:
        environment = {
            "BETAKE_DATA_DIR": f"{ROOT}/data",
            "BETAKE_RUNTIME_DIR": f"{ROOT}/runtime",
            "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": f"{ROOT}/{BROWSER}",
        }
        if self.addons:
            environment["BETAKE_ADDON_PATHS"] = ":".join(
                f"{ROOT}/{name}" for name in self.addons
            )
        if self.disable_addons:
            environment["BETAKE_DISABLE_ADDONS"] = "1"
        if self.line is not None:
            environment["BETAKE_FIREFOX_RELEASE_LINE"] = self.line
        return environment


def tag_case(name: str, tag: object) -> Preparation:
    return Preparation(f"tag-{name}", patch_manifest=manifest(tag))


def release_case(
    name: str, version: str, patch_manifest: bytes | None = None
) -> Preparation:
    return Preparation(
        f"release-{name}",
        version=version,
        patch_manifest=manifest() if patch_manifest is None else patch_manifest,
    )


def manifest_case(name: str, content: bytes | Runs) -> Preparation:
    return Preparation(f"manifest-{name}", patch_manifest=content)


def addon_case(
    name: str, addons: tuple[str, ...], tree: tuple[Entry, ...], **changes: object
) -> Preparation:
    return replace(Preparation(f"addons-{name}", addons=addons, tree=tree), **changes)


LIMIT_DIGITS: Final = "9" * (INTEGER_DIGIT_LIMIT + 1)
IDENTITY_FILE: Final = "data/profile/machine-identity.json"

PREPARATIONS: Final[tuple[Preparation, ...]] = (
    Preparation("good-manifest"),
    Preparation("good-manifest-on-macos", platform="macos"),
    Preparation(
        "good-manifest-for-esr-on-the-esr-line",
        version=ESR_VERSION,
        patch_manifest=manifest(ESR_TAG),
        line="esr",
    ),
    Preparation("manifest-missing", patch_manifest=None),
    Preparation("manifest-missing-on-macos", platform="macos", patch_manifest=None),
    Preparation("manifest-for-linux-on-a-macos-host", host="macos"),
    Preparation("manifest-for-macos-on-a-linux-host", platform="macos", host="linux"),
    Preparation(
        "manifest-where-a-macos-host-looks",
        host="macos",
        patch_manifest=None,
        tree=(
            *UBLOCK,
            directory(f"{BROWSER}/Contents"),
            directory(f"{BROWSER}/Contents/Resources"),
            file(f"{BROWSER}/Contents/Resources/betake-patches.json", manifest()),
        ),
    ),
    Preparation(
        "manifest-where-a-linux-host-looks",
        platform="macos",
        host="linux",
        patch_manifest=None,
        tree=(*UBLOCK, file(f"{MAC_APP}/betake-patches.json", manifest())),
    ),
    Preparation(
        "tag-for-another-version", patch_manifest=manifest("FIREFOX_159_0_1_RELEASE")
    ),
    Preparation(
        "tag-for-an-older-version", patch_manifest=manifest("FIREFOX_158_0_RELEASE")
    ),
    Preparation(
        "tag-for-the-esr-line", patch_manifest=manifest("FIREFOX_159_0esr_RELEASE")
    ),
    Preparation(
        "tag-for-the-rapid-line",
        version=ESR_VERSION,
        patch_manifest=manifest("FIREFOX_140_5_0_RELEASE"),
        line="esr",
    ),
    Preparation(
        "esr-build-on-the-rapid-line",
        version=ESR_VERSION,
        patch_manifest=manifest(ESR_TAG),
    ),
    tag_case("with-trailing-zeros", "FIREFOX_159_0_0_RELEASE"),
    tag_case("without-a-minor-number", "FIREFOX_159_RELEASE"),
    tag_case("with-leading-zeros", "FIREFOX_0159_00_RELEASE"),
    tag_case("in-arabic-indic-digits", "FIREFOX_١٥٩_٠_RELEASE"),
    tag_case("in-fullwidth-digits", "FIREFOX_１５９_RELEASE"),
    tag_case("in-superscript-digits", "FIREFOX_¹⁵⁹_RELEASE"),
    tag_case("in-lower-case", "firefox_159_0_release"),
    tag_case("with-a-trailing-newline", f"{TAG}\n"),
    tag_case("with-dots", "FIREFOX_159.0_RELEASE"),
    tag_case("with-a-doubled-underscore", "FIREFOX_159__0_RELEASE"),
    tag_case("without-numbers", "FIREFOX__RELEASE"),
    tag_case("esr-without-numbers", "FIREFOX_esr_RELEASE"),
    tag_case("with-esr-twice", "FIREFOX_159_0esresr_RELEASE"),
    tag_case("with-a-lone-surrogate", "FIREFOX_159_0\ud800_RELEASE"),
    tag_case("not-text", 159),
    tag_case("null", None),
    tag_case("with-a-number-over-the-digit-limit", f"FIREFOX_{LIMIT_DIGITS}_RELEASE"),
    tag_case(
        "with-a-later-number-over-the-digit-limit",
        f"FIREFOX_158_{LIMIT_DIGITS}_RELEASE",
    ),
    release_case("with-esr-in-its-version", "159.0esr"),
    release_case("padded", " 159.0\t"),
    release_case("with-trailing-zeros", "159.0.0"),
    release_case("in-arabic-indic-digits", "١٥٩.٠"),
    release_case("of-a-nightly-build", "160.0a1"),
    release_case("of-a-nightly-build-without-a-manifest", "160.0a1", b"{"),
    release_case(
        "of-a-nightly-build-with-another-format", "160.0a1", manifest(format=2)
    ),
    release_case("over-the-digit-limit", LIMIT_DIGITS),
    manifest_case("of-another-format", manifest(format=2)),
    manifest_case("with-format-true", manifest(format=True)),
    manifest_case("with-format-one-point-zero", manifest(format=1.0)),
    manifest_case(
        "with-format-in-an-exponent",
        b'{"format": 1e0, "tag": "' + TAG.encode() + b'", "patches": []}',
    ),
    manifest_case("with-format-as-text", manifest(format="1")),
    manifest_case(
        "without-a-format", b'{"tag": "' + TAG.encode() + b'", "patches": []}'
    ),
    manifest_case("without-patches", b'{"format": 1, "tag": "' + TAG.encode() + b'"}'),
    manifest_case("with-patches-in-an-object", manifest(patches={})),
    manifest_case("with-patches-null", manifest(patches=None)),
    manifest_case("without-a-tag", b'{"format": 1, "patches": []}'),
    manifest_case(
        "repeated-field-keeps-its-last-value",
        b'{"format": 2, "format": 1, "tag": "' + TAG.encode() + b'", "patches": []}',
    ),
    manifest_case(
        "repeated-field-ends-wrong",
        b'{"format": 1, "format": 2, "tag": "' + TAG.encode() + b'", "patches": []}',
    ),
    manifest_case(
        "with-an-unknown-field-of-each-kind",
        manifest(extra=[None, True, -0.5, "x", {"a": []}]),
    ),
    manifest_case(
        "with-a-not-a-number-elsewhere",
        b'{"format": 1, "tag": "'
        + TAG.encode()
        + b'", "patches": [NaN, Infinity, -Infinity]}',
    ),
    manifest_case(
        "with-a-long-integer-elsewhere",
        b'{"format": 1, "tag": "'
        + TAG.encode()
        + b'", "patches": ['
        + LIMIT_DIGITS.encode()
        + b"]}",
    ),
    manifest_case(
        "with-a-long-float-elsewhere",
        b'{"format": 1, "tag": "'
        + TAG.encode()
        + b'", "patches": ['
        + LIMIT_DIGITS.encode()
        + b".5]}",
    ),
    manifest_case("a-list", b"[]"),
    manifest_case("text", b'"' + TAG.encode() + b'"'),
    manifest_case("null", b"null"),
    manifest_case("not-json", b"{not json"),
    manifest_case("empty", b""),
    manifest_case("with-trailing-text", manifest() + b" x"),
    manifest_case("with-surrounding-whitespace", b" \r\n\t" + manifest() + b"\n "),
    manifest_case("with-a-byte-order-mark", b"\xef\xbb\xbf" + manifest()),
    manifest_case("not-utf8", b'{"format": 1, "tag": "\xff", "patches": []}'),
    manifest_case(
        "with-an-encoded-surrogate",
        b'{"format": 1, "tag": "\xed\xa0\x80", "patches": []}',
    ),
    manifest_case(
        "with-a-control-character-in-text", b'{"format": 1, "tag": "\t", "patches": []}'
    ),
    manifest_case("deeply-nested-arrays", nested("[", "]", 5000)),
    manifest_case("arrays-at-the-nesting-limit", nested("[", "]", PYTHON_NESTING)),
    manifest_case(
        "arrays-past-the-nesting-limit", nested("[", "]", PYTHON_NESTING + 1)
    ),
    manifest_case(
        "objects-at-the-nesting-limit", nested('{"a": ', "}", PYTHON_NESTING)
    ),
    manifest_case(
        "objects-past-the-nesting-limit", nested('{"a": ', "}", PYTHON_NESTING + 1)
    ),
    manifest_case(
        "malformed-before-the-nesting-limit",
        (("[", PYTHON_NESTING - 2), ("x", 1), ("[", 10)),
    ),
    manifest_case(
        "past-the-nesting-limit-before-a-malformed-end",
        (("[", PYTHON_NESTING + 1), ("x", 1)),
    ),
    manifest_case(
        "past-the-nesting-limit-in-a-list",
        (("[", PYTHON_NESTING + 1), ("]", PYTHON_NESTING + 1)),
    ),
    manifest_case(
        "not-utf8-past-the-nesting-limit", (("[", PYTHON_NESTING + 1), ("\xff", 1))
    ),
    Preparation(
        "manifest-is-a-directory",
        patch_manifest=None,
        tree=(*UBLOCK, directory(f"{BROWSER}/betake-patches.json")),
    ),
    Preparation(
        "manifest-is-a-link-to-a-good-one",
        patch_manifest=None,
        tree=(
            *UBLOCK,
            file("good.json", manifest()),
            symlink(f"{BROWSER}/betake-patches.json", "../good.json"),
        ),
    ),
    Preparation("build-missing", removed=(f"{BROWSER}/firefox",)),
    Preparation(
        "build-missing-on-macos",
        platform="macos",
        removed=(f"{MAC_APP}/Contents/MacOS/firefox",),
    ),
    Preparation(
        "build-in-one-subdirectory",
        patch_manifest=None,
        removed=(f"{BROWSER}/firefox",),
        tree=(
            *UBLOCK,
            directory(f"{BROWSER}/firefox-159"),
            file(f"{BROWSER}/firefox-159/firefox", mode=0o755),
            file(f"{BROWSER}/firefox-159/betake-patches.json", manifest()),
        ),
    ),
    Preparation(
        "build-in-two-subdirectories",
        removed=(f"{BROWSER}/firefox",),
        tree=(
            *UBLOCK,
            directory(f"{BROWSER}/a"),
            file(f"{BROWSER}/a/firefox", mode=0o755),
            directory(f"{BROWSER}/b"),
            file(f"{BROWSER}/b/firefox", mode=0o755),
        ),
    ),
    Preparation(
        "build-in-two-apps-on-macos",
        platform="macos",
        later=(
            directory(f"{BROWSER}/Firefox.app"),
            directory(f"{BROWSER}/Firefox.app/Contents"),
            directory(f"{BROWSER}/Firefox.app/Contents/MacOS"),
            file(f"{BROWSER}/Firefox.app/Contents/MacOS/firefox", mode=0o755),
        ),
    ),
    Preparation(
        "build-in-a-directory-that-is-not-an-app-on-macos",
        platform="macos",
        removed=(f"{MAC_APP}/Contents/MacOS/firefox",),
        later=(
            directory(f"{BROWSER}/Nightly"),
            directory(f"{BROWSER}/Nightly/Contents"),
            directory(f"{BROWSER}/Nightly/Contents/MacOS"),
            file(f"{BROWSER}/Nightly/Contents/MacOS/firefox", mode=0o755),
        ),
    ),
    Preparation(
        "build-missing-before-a-missing-manifest",
        patch_manifest=None,
        removed=(f"{BROWSER}/firefox",),
    ),
    Preparation(
        "browser-directory-missing",
        removed=(
            f"{BROWSER}/firefox",
            f"{BROWSER}/application.ini",
            f"{BROWSER}/betake-patches.json",
            BROWSER,
        ),
    ),
    addon_case("two-in-their-order", ("consent", "ublock"), (*UBLOCK, *CONSENT)),
    addon_case("none", (), ()),
    addon_case("directory-missing", ("ublock", "missing"), UBLOCK),
    addon_case(
        "directory-without-a-manifest", ("ublock", "bare"), (*UBLOCK, directory("bare"))
    ),
    addon_case("path-is-a-file", ("ublock/manifest.json",), UBLOCK),
    addon_case(
        "manifest-is-a-directory",
        ("odd",),
        (directory("odd"), directory("odd/manifest.json")),
    ),
    addon_case(
        "path-is-a-link-to-an-add-on",
        ("linked",),
        (*UBLOCK, symlink("linked", "ublock")),
    ),
    addon_case(
        "path-is-a-dangling-link", ("dangling",), (symlink("dangling", "nowhere"),)
    ),
    addon_case("path-is-a-link-loop", ("loop",), (symlink("loop", "loop"),)),
    addon_case("path-below-a-file", ("ublock/manifest.json/below",), UBLOCK),
    addon_case(
        "missing-before-one-without-an-id",
        ("missing", "anonymous"),
        addon("anonymous", None),
    ),
    addon_case(
        "without-a-gecko-id",
        ("ublock", "anonymous"),
        (*UBLOCK, *addon("anonymous", None)),
    ),
    addon_case(
        "manifest-not-json",
        ("broken",),
        (directory("broken"), file("broken/manifest.json", b"{")),
    ),
    addon_case(
        "manifest-with-an-unrelated-nan",
        ("odd",),
        written_addon(
            "odd",
            b'{"browser_specific_settings": {"gecko": {"id": "odd@a.invalid"}},'
            b' "version": NaN}',
        ),
    ),
    addon_case(
        "manifest-with-nan-settings-before-applications",
        ("odd",),
        written_addon(
            "odd",
            b'{"browser_specific_settings": NaN,'
            b' "applications": {"gecko": {"id": "odd@a.invalid"}}}',
        ),
    ),
    addon_case("manifest-is-a-list", ("odd",), written_addon("odd", b"[]")),
    addon_case("manifest-is-null", ("odd",), written_addon("odd", b"null")),
    addon_case("manifest-is-nan", ("odd",), written_addon("odd", b"NaN")),
    addon_case(
        "sharing-a-gecko-id",
        ("ublock", "copy"),
        (*UBLOCK, *addon("copy", "uBlock0@raymondhill.net")),
    ),
    addon_case("missing-but-disabled", ("missing", "absent"), (), disable_addons=True),
    addon_case(
        "sharing-a-gecko-id-but-disabled",
        ("ublock", "copy"),
        (*UBLOCK, *addon("copy", "uBlock0@raymondhill.net")),
        disable_addons=True,
    ),
    addon_case(
        "missing-before-a-missing-build",
        ("missing",),
        (),
        removed=(f"{BROWSER}/firefox",),
    ),
    Preparation(
        "directories-are-made-owner-only",
        tree=(
            *UBLOCK,
            directory("data", 0o755),
            directory("runtime", 0o750),
            directory("data/firefox-profile", 0o777),
        ),
    ),
    Preparation(
        "profile-directory-is-a-file",
        tree=(
            *UBLOCK,
            directory("data"),
            file("data/firefox-profile", b"not a directory"),
        ),
    ),
    Preparation("data-directory-is-a-file", tree=(*UBLOCK, file("data", b""))),
    Preparation(
        "runtime-directory-is-a-link",
        tree=(*UBLOCK, directory("elsewhere"), symlink("runtime", "elsewhere")),
    ),
    Preparation(
        "profile-directory-is-unsafe-before-a-missing-manifest",
        patch_manifest=None,
        tree=(*UBLOCK, directory("data"), file("data/firefox-profile", b"")),
    ),
    Preparation(
        "add-on-missing-before-an-unsafe-directory",
        addons=("missing",),
        tree=(file("data", b""),),
    ),
    Preparation(
        "identity-stored-as-measured",
        tree=(
            *UBLOCK,
            directory("data", 0o700),
            directory("data/profile", 0o700),
            file(
                IDENTITY_FILE, encoded_identity(machine(SERVER).identity(None)), 0o600
            ),
        ),
    ),
    Preparation(
        "identity-stored-for-a-machine-that-changed",
        tree=(
            *UBLOCK,
            directory("data", 0o700),
            directory("data/profile", 0o700),
            file(
                IDENTITY_FILE,
                encoded_identity(
                    replace(machine(SERVER), logical_cores=8).identity(None)
                ),
                0o600,
            ),
        ),
    ),
    Preparation(
        "identity-stored-unusable",
        tree=(
            *UBLOCK,
            directory("data", 0o700),
            directory("data/profile", 0o700),
            file(IDENTITY_FILE, b"{}", 0o600),
        ),
    ),
    Preparation(
        "identity-unusable-after-a-missing-manifest",
        patch_manifest=None,
        tree=(
            *UBLOCK,
            directory("data", 0o700),
            directory("data/profile", 0o700),
            file(IDENTITY_FILE, b"{}", 0o600),
        ),
    ),
    Preparation(
        "measurement-fails",
        measure_error="system_profiler did not answer, so betake cannot measure this machine; run betake machine identity again",
    ),
    Preparation("data-directory-inside-the-repository", repository="."),
)


@dataclass(frozen=True)
class Leftover:
    name: str
    tree: tuple[Entry, ...]


KEPT: Final = file("data/kept.json", b"{}", 0o600)
ADMIN: Final = file("data/admin.credential", b"leftover\n", 0o600)
AUTHORITY: Final = file("data/administrator-authority.json", b"leftover\n", 0o600)

LEFTOVERS: Final[tuple[Leftover, ...]] = (
    Leftover(
        "both-leftovers-removed", (directory("data", 0o700), ADMIN, AUTHORITY, KEPT)
    ),
    Leftover("first-leftover-removed", (directory("data", 0o700), ADMIN, KEPT)),
    Leftover("second-leftover-removed", (directory("data", 0o700), AUTHORITY)),
    Leftover("no-leftovers", (directory("data", 0o700), KEPT)),
    Leftover("leftovers-in-a-missing-data-directory", ()),
    Leftover("leftovers-in-a-data-directory-that-is-a-file", (file("data", b""),)),
    Leftover(
        "leftovers-behind-a-linked-data-directory",
        (
            directory("elsewhere", 0o700),
            file("elsewhere/admin.credential", b"leftover\n"),
            symlink("data", "elsewhere"),
        ),
    ),
    Leftover(
        "first-leftover-is-a-directory",
        (directory("data", 0o700), directory("data/admin.credential"), AUTHORITY),
    ),
    Leftover(
        "second-leftover-is-a-directory",
        (
            directory("data", 0o700),
            ADMIN,
            directory("data/administrator-authority.json"),
        ),
    ),
    Leftover(
        "first-leftover-is-a-link",
        (directory("data", 0o700), KEPT, symlink("data/admin.credential", "kept.json")),
    ),
    Leftover(
        "first-leftover-is-a-dangling-link",
        (
            directory("data", 0o700),
            symlink("data/admin.credential", "nowhere"),
            AUTHORITY,
        ),
    ),
)


@contextlib.contextmanager
def umask(mask: int) -> Iterator[None]:
    previous = os.umask(mask)
    try:
        yield
    finally:
        os.umask(previous)


def build(root: Path, entries: tuple[Entry, ...]) -> None:
    for entry in entries:
        path = root / entry.path
        if entry.kind == DIRECTORY:
            path.mkdir()
        elif entry.kind == FILE:
            path.write_bytes(entry.payload())
        else:
            path.symlink_to(entry.target)
    for entry in reversed(entries):
        if entry.kind != SYMLINK:
            (root / entry.path).chmod(entry.mode)


def listed(
    root: Path, directory_path: Path | None = None
) -> Iterator[dict[str, object]]:
    for path in sorted((directory_path or root).iterdir()):
        name = path.relative_to(root).as_posix()
        metadata = path.lstat()
        mode = f"{stat.S_IMODE(metadata.st_mode):04o}"
        if stat.S_ISLNK(metadata.st_mode):
            yield {"path": name, "kind": SYMLINK, "target": os.readlink(path)}
        elif stat.S_ISDIR(metadata.st_mode):
            yield {"path": name, "kind": DIRECTORY, "mode": mode}
            yield from listed(root, path)
        else:
            record: dict[str, object] = {"path": name, "kind": FILE, "mode": mode}
            if name.startswith("data/"):
                record["content"] = path.read_bytes().decode("latin-1")
            yield record


def rooted(text: str, root: Path) -> str:
    return text.replace(ROOT, str(root))


def unrooted(text: str, root: Path) -> str:
    return text.replace(str(root), ROOT)


def failure(error: Exception, root: Path) -> dict[str, object]:
    protocol = isinstance(error, ProtocolError)
    text = error.detail if isinstance(error, ProtocolError) else str(error)
    return {
        "code": error.code if protocol else None,
        "cause": classify_launch_failure(error).value,
        "text": unrooted(text, root),
    }


def measure(case: Preparation) -> Callable[[], MeasuredMachine]:
    def measured() -> MeasuredMachine:
        if case.measure_error is not None:
            raise MachineMeasureError(case.measure_error)
        return machine(SERVER)

    return measured


def prepared(case: Preparation, root: Path) -> dict[str, object]:
    platform = PLATFORMS[case.platform]
    environment = {
        name: rooted(value, root) for name, value in case.environment().items()
    }
    paths = InstallationPaths.from_environment(environment)
    with (
        mock.patch.object(
            installation, "find_app", functools.partial(find_app, platform=platform)
        ),
        mock.patch.object(
            installation,
            "read_release",
            functools.partial(read_release, platform=platform),
        ),
    ):
        config = replace(installation.firefox_driver_config(paths), platform=platform)
    for removed in case.removed:
        path = root / removed
        if path.is_dir():
            path.rmdir()
        else:
            path.unlink()
    build(root, case.later)
    setup = MachineSetup(
        paths.data_dir,
        measure=measure(case),
        repository=(root / case.repository).resolve(),
    )
    manifest_in_app = (
        mock.patch.object(
            installation, "PATCH_MANIFEST_IN_APP", platform.resources / PATCH_MANIFEST
        )
        if case.host is None
        else contextlib.nullcontext()
    )
    try:
        with manifest_in_app:
            asyncio.run(
                asyncio.to_thread(
                    functools.partial(setup_firefox_installation, paths, config, setup)
                )
            )
    except Exception as error:  # noqa: BLE001
        outcome: dict[str, object] = {"error": failure(error, root)}
    else:
        app = find_app(config.browser_dir, platform)
        addons = enabled_addons(paths.addon_paths, disabled=paths.disable_addons)
        outcome = {
            "prepared": {
                "app": unrooted(str(app), root),
                "addons": [
                    [name, unrooted(str(path), root)] for name, path in addons.items()
                ],
                "reports": len(setup.take_reports()),
            }
        }
    return {
        "release": {
            "version": config.release.version,
            "build_id": config.release.build_id,
        },
        "outcome": outcome,
    }


def hosted(case: Preparation) -> dict[str, object]:
    assert case.host is not None
    script = (
        "import ctypes, fcntl, json, shutil, sys\n"
        "import betake.protected_fs\n"
        f"system, sys.platform = sys.platform, {SYSTEMS[case.host]!r}\n"
        "import betake.firefox_install\n"
        "sys.platform = system\n"
        "from tests.test_launch_preparation_vectors import named, recorded\n"
        "from tests.test_machine_vectors import ZONE_DIRECTORY, use_zones\n"
        "use_zones([str(ZONE_DIRECTORY)])\n"
        f"print(json.dumps(recorded(named({case.name!r}))))\n"
    )
    ran = subprocess.run(
        [sys.executable, "-c", script],
        cwd=Path(__file__).resolve().parents[1],
        capture_output=True,
        check=True,
        text=True,
    )
    return json.loads(ran.stdout)


def named(name: str) -> Preparation:
    return next(case for case in PREPARATIONS if case.name == name)


def on_its_host(case: Preparation) -> bool:
    host_manifest = PLATFORMS[case.host or case.platform].resources / PATCH_MANIFEST
    return case.host is None or installation.PATCH_MANIFEST_IN_APP == host_manifest


def preparation(case: Preparation) -> dict[str, object]:
    return recorded(case) if on_its_host(case) else hosted(case)


def recorded(case: Preparation) -> dict[str, object]:
    assert on_its_host(case)
    with tempfile.TemporaryDirectory() as scratch, umask(UMASK):
        root = Path(scratch).resolve() / "root"
        root.mkdir()
        entries = case.entries()
        build(root, entries)
        result = prepared(case, root)
        return {
            "name": case.name,
            "platform": case.platform,
            "host": case.host or case.platform,
            "environment": case.environment(),
            "repository": case.repository,
            "measure_error": case.measure_error,
            "tree": [entry.record() for entry in entries],
            "removed": list(case.removed),
            "later": [entry.record() for entry in case.later],
            **result,
            "after": [
                entry
                for entry in listed(root)
                if str(entry["path"]).startswith(PREPARED_PLACES)
            ],
        }


class Served(Exception):
    pass


def serve(*_arguments: object, **_options: object) -> None:
    raise Served


def leftover(case: Leftover) -> dict[str, object]:
    with tempfile.TemporaryDirectory() as scratch, umask(UMASK):
        root = Path(scratch).resolve() / "root"
        root.mkdir()
        build(root, case.tree)
        environment = {
            "BETAKE_SOCKET_PATH": str(root / "broker.sock"),
            "BETAKE_DATA_DIR": str(root / "data"),
            "BETAKE_RUNTIME_DIR": str(root / "runtime"),
            "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": str(root / BROWSER),
        }
        refusal = io.StringIO()
        with (
            mock.patch.dict(os.environ, environment, clear=True),
            mock.patch.object(installation, "firefox_driver_config"),
            mock.patch.object(installation, "create_production_broker", serve),
            contextlib.redirect_stderr(refusal),
        ):
            try:
                status = installation.serve_installation_from_environment([])
            except Served:
                outcome: dict[str, object] = {"removed": True}
            else:
                prefix = f"{installation.BROKER_PROGRAM}: "
                shown = refusal.getvalue()
                if status != 1 or not shown.startswith(prefix):
                    raise AssertionError(f"{case.name}: neither served nor refused")
                outcome = {
                    "refused": unrooted(
                        shown.removeprefix(prefix).removesuffix("\n"), root
                    )
                }
        return {
            "name": case.name,
            "tree": [entry.record() for entry in case.tree],
            "outcome": outcome,
            "after": list(listed(root)),
        }


def vectors() -> dict[str, object]:
    return {
        "root": ROOT,
        "umask": f"{UMASK:04o}",
        "measured": SERVER,
        "leftover_credential_files": list(installation.LEFTOVER_CREDENTIAL_FILES),
        "preparations": [preparation(case) for case in PREPARATIONS],
        "leftovers": [leftover(case) for case in LEFTOVERS],
    }


def rendered(recorded: Mapping[str, object]) -> str:
    return json.dumps(recorded, indent=1) + "\n"


class LaunchPreparationVectorTests(unittest.TestCase):
    def setUp(self) -> None:
        use_zones([str(ZONE_DIRECTORY)])
        self.addCleanup(use_zones, None)

    def test_the_recorded_preparations_are_what_python_does(self) -> None:
        recorded = rendered(vectors())
        if os.environ.get(WRITE_VARIABLE) == "1":
            VECTORS_PATH.write_text(recorded, encoding="utf-8")
        self.assertEqual(
            recorded,
            VECTORS_PATH.read_text(encoding="utf-8"),
            f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
            "unittest tests.test_launch_preparation_vectors",
        )

    def test_names_are_unique(self) -> None:
        names = [case.name for case in PREPARATIONS]
        names.extend(case.name for case in LEFTOVERS)

        self.assertEqual(len(names), len(set(names)))


if __name__ == "__main__":
    unittest.main()
