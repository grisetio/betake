#!/usr/bin/env python3
from __future__ import annotations

import argparse
import base64
import hashlib
import io
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import urllib.request
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path

ENGINE_DIR = Path(__file__).resolve().parent
REPOSITORY = ENGINE_DIR.parent.parent
BUNDLE = REPOSITORY / "src" / "live_web" / "firefox_experiment" / "aria.js"
SOURCE_URL = "https://github.com/microsoft/playwright.git"
SOURCE_PATHS = ("/packages/injected/src/", "/packages/isomorphic/")
ESBUILD_URL = (
    "https://registry.npmjs.org/@esbuild/{platform}/-/{platform}-{version}.tgz"
)
ESBUILD_MEMBER = "package/bin/esbuild"
ENTRY_NAME = "entry.ts"
TSCONFIG_NAME = "live-web.tsconfig.json"
GLOBAL_NAME = "liveWebAria"
ESBUILD_FLAGS = (
    "--bundle",
    "--format=iife",
    f"--global-name={GLOBAL_NAME}",
    "--target=firefox128",
    "--legal-comments=none",
    f"--tsconfig={TSCONFIG_NAME}",
)
WHOLE_LINE_COMMENT = re.compile(
    r"^[ \t]*(?://.*|/\*(?:(?!\*/).)*\*/)[ \t]*\n", re.MULTILINE
)
ANNOTATION = re.compile(r"/\* @__[A-Z]+__ \*/ ")
HEADER = """\
/*
 * Bundled from Playwright {tag}, Copyright (c) Microsoft Corporation,
 * licensed under the Apache License, Version 2.0. UPSTREAM.md records the
 * pinned source, the bundled modules and the local changes.
 */
"""
SYSTEMS = {"darwin": "darwin", "linux": "linux"}
MACHINES = {"arm64": "arm64", "aarch64": "arm64", "x86_64": "x64", "amd64": "x64"}


class RebuildError(Exception):
    pass


@dataclass(frozen=True)
class Pins:
    tag: str
    revision: str
    esbuild_version: str
    esbuild_integrity: Mapping[str, str]

    @classmethod
    def load(cls, engine_dir: Path = ENGINE_DIR) -> Pins:
        tag, revision = (engine_dir / "REVISION").read_text().split()
        version, *platforms = (engine_dir / "ESBUILD").read_text().splitlines()
        integrity = dict(line.split() for line in platforms)
        return cls(tag, revision, version, integrity)


def header(tag: str) -> str:
    return HEADER.format(tag=tag)


def strip_comments(bundle: str) -> str:
    return ANNOTATION.sub("", WHOLE_LINE_COMMENT.sub("", bundle))


def esbuild_platform(system: str = sys.platform, machine: str | None = None) -> str:
    machine = machine or platform.machine()
    if system not in SYSTEMS or machine.lower() not in MACHINES:
        raise RebuildError(f"no pinned esbuild for {system} {machine}")
    return f"{SYSTEMS[system]}-{MACHINES[machine.lower()]}"


def verify_integrity(data: bytes, integrity: str) -> None:
    algorithm, _, expected = integrity.partition("-")
    if algorithm != "sha512":
        raise RebuildError(f"unsupported integrity algorithm {algorithm}")
    actual = base64.b64encode(hashlib.sha512(data).digest()).decode()
    if actual != expected:
        raise RebuildError(f"esbuild tarball is sha512-{actual}, pinned {integrity}")


def git(source: Path, *arguments: str) -> str:
    return subprocess.run(
        ["git", "-C", str(source), *arguments],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()


def fetch_source(work: Path, pins: Pins) -> Path:
    source = work / "playwright"
    if not (source / ".git").is_dir():
        source.mkdir(parents=True, exist_ok=True)
        git(source, "init", "-q")
        git(source, "remote", "add", "origin", SOURCE_URL)
    git(source, "sparse-checkout", "set", "--no-cone", *SOURCE_PATHS)
    git(
        source,
        "fetch",
        "-q",
        "--depth",
        "1",
        "--filter=blob:none",
        "origin",
        f"refs/tags/{pins.tag}",
    )
    fetched = git(source, "rev-parse", "FETCH_HEAD^{commit}")
    if fetched != pins.revision:
        raise RebuildError(f"{pins.tag} is {fetched} but REVISION pins {pins.revision}")
    git(source, "checkout", "-q", "--force", "--detach", pins.revision)
    git(source, "clean", "-q", "-fdx")
    for patch in sorted((ENGINE_DIR / "patches").glob("*.patch")):
        git(source, "apply", str(patch))
    shutil.copyfile(ENGINE_DIR / ENTRY_NAME, source / ENTRY_NAME)
    shutil.copyfile(ENGINE_DIR / "tsconfig.json", source / TSCONFIG_NAME)
    return source


def fetch_esbuild(work: Path, pins: Pins) -> Path:
    name = esbuild_platform()
    integrity = pins.esbuild_integrity.get(name)
    if integrity is None:
        raise RebuildError(f"ESBUILD pins no tarball for {name}")
    directory = work / "esbuild" / f"{name}-{pins.esbuild_version}"
    tarball = directory / "esbuild.tgz"
    if not tarball.is_file():
        directory.mkdir(parents=True, exist_ok=True)
        url = ESBUILD_URL.format(platform=name, version=pins.esbuild_version)
        with urllib.request.urlopen(url) as response:
            tarball.write_bytes(response.read())
    data = tarball.read_bytes()
    verify_integrity(data, integrity)
    with tarfile.open(fileobj=io.BytesIO(data)) as archive:
        member = archive.extractfile(ESBUILD_MEMBER)
        if member is None:
            raise RebuildError(f"esbuild tarball has no {ESBUILD_MEMBER}")
        binary = directory / "esbuild"
        binary.write_bytes(member.read())
    binary.chmod(0o755)
    reported = run_esbuild(binary, directory, "--version")
    if reported.strip() != pins.esbuild_version:
        raise RebuildError(f"esbuild reports {reported.strip()}")
    return binary


def run_esbuild(binary: Path, cwd: Path, *arguments: str, stdin: str = "") -> str:
    return subprocess.run(
        [str(binary), *arguments],
        cwd=cwd,
        input=stdin,
        capture_output=True,
        text=True,
        check=True,
    ).stdout


def rebuild(work: Path, pins: Pins) -> str:
    source = fetch_source(work, pins)
    esbuild = fetch_esbuild(work, pins)
    bundled = run_esbuild(esbuild, source, ENTRY_NAME, *ESBUILD_FLAGS)
    stripped = strip_comments(bundled)
    minify = ("--minify", "--legal-comments=none", "--loader=js")
    if run_esbuild(esbuild, source, *minify, stdin=stripped) != run_esbuild(
        esbuild, source, *minify, stdin=bundled
    ):
        raise RebuildError("stripping comments changed the bundled code")
    return header(pins.tag) + stripped


def tracked_work_dir(work: Path) -> bool:
    resolved = work.resolve()
    if not resolved.is_relative_to(REPOSITORY):
        return False
    ignored = subprocess.run(
        ["git", "-C", str(REPOSITORY), "check-ignore", "-q", str(resolved)],
        check=False,
    )
    return ignored.returncode != 0


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="rebuild.py")
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--output", type=Path, default=BUNDLE)
    arguments = parser.parse_args(argv)
    work = arguments.work.resolve()
    if tracked_work_dir(work):
        print(f"--work {work} lies inside the tracked tree", file=sys.stderr)
        return 2
    try:
        arguments.output.write_text(rebuild(work, Pins.load()))
    except (RebuildError, subprocess.CalledProcessError) as error:
        detail = getattr(error, "stderr", "") or ""
        print(f"{error}\n{detail}".rstrip(), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
