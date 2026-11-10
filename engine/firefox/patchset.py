#!/usr/bin/env python3
from __future__ import annotations

import argparse
import hashlib
import itertools
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from collections.abc import Callable, Iterable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

ENGINE_DIR = Path(__file__).resolve().parent
SOURCE_RAW_URL = (
    "https://raw.githubusercontent.com/mozilla-firefox/firefox/{ref}/{path}"
)
PRODUCT_DETAILS_URL = "https://product-details.mozilla.org/1.0/firefox_versions.json"
MANIFEST_NAME = "live-web-patches.json"
MANIFEST_FORMAT = 1
LINUX_EXECUTABLE = "firefox"
MACOS_BUNDLE_SUFFIX = ".app"
GATE_TRAILER = "Live-Web-Gate"
BUGZILLA_TRAILER = "Bugzilla"
DIFF_HEADER = re.compile(r"^diff --git a/(\S+) b/(\S+)$")
HUNK_HEADER = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+\d+(?:,\d+)? @@")
TRAILER = re.compile(r"^([A-Za-z][A-Za-z-]*): (.+)$")
VERSION_TAG = re.compile(r"^(\d+)\.(\d+)(?:\.(\d+))?((?:a|b)\d+|esr)?$")

FetchSource = Callable[[str, str], bytes | None]


class PatchSetError(Exception):
    pass


@dataclass(frozen=True)
class Hunk:
    path: str
    old_start: int
    old_length: int

    def touches(self, other: Hunk) -> bool:
        if self.path != other.path:
            return False
        return (
            self.old_start < other.old_start + other.old_length
            and other.old_start < self.old_start + self.old_length
        )


@dataclass(frozen=True)
class Patch:
    path: Path
    subject: str
    gates: tuple[str, ...]
    bugzilla: str | None
    paths: tuple[str, ...]
    created: tuple[str, ...]
    hunks: tuple[Hunk, ...]
    added_lines: tuple[str, ...]
    sha256: str

    @property
    def name(self) -> str:
        return self.path.stem

    @classmethod
    def load(cls, path: Path) -> Patch:
        data = path.read_bytes()
        text = data.decode()
        message, separator, body = text.partition("\n---\n")
        if not separator:
            raise PatchSetError(f"{path.name}: not git format-patch output")
        subject_lines: list[str] = []
        trailers: list[tuple[str, str]] = []
        in_subject = False
        for line in message.splitlines():
            if line.startswith("Subject: "):
                subject_lines = [re.sub(r"^\[PATCH[^\]]*\]\s*", "", line[9:])]
                in_subject = True
            elif in_subject and line.startswith(" "):
                subject_lines.append(line.strip())
            else:
                in_subject = False
                match = TRAILER.match(line)
                if match:
                    trailers.append((match.group(1), match.group(2).strip()))
        paths: list[str] = []
        created: list[str] = []
        hunks: list[Hunk] = []
        added: list[str] = []
        current: str | None = None
        for line in body.splitlines():
            header = DIFF_HEADER.match(line)
            if header:
                current = str(header.group(2))
                paths.append(current)
                continue
            if line.startswith("new file mode") and current is not None:
                created.append(current)
                continue
            hunk = HUNK_HEADER.match(line)
            if hunk and current is not None:
                length = 1 if hunk.group(2) is None else int(hunk.group(2))
                hunks.append(Hunk(current, int(hunk.group(1)), length))
                continue
            if line.startswith("+") and not line.startswith("+++"):
                added.append(line[1:])
        if not paths:
            raise PatchSetError(f"{path.name}: changes no file")
        return cls(
            path=path,
            subject=" ".join(subject_lines),
            gates=tuple(value for key, value in trailers if key == GATE_TRAILER),
            bugzilla=next(
                (value for key, value in trailers if key == BUGZILLA_TRAILER), None
            ),
            paths=tuple(paths),
            created=tuple(created),
            hunks=tuple(hunks),
            added_lines=tuple(added),
            sha256=hashlib.sha256(data).hexdigest(),
        )


@dataclass(frozen=True)
class PatchSet:
    engine_dir: Path
    patches: tuple[Patch, ...]

    @classmethod
    def load(cls, engine_dir: Path = ENGINE_DIR) -> PatchSet:
        names = [
            line.strip()
            for line in (engine_dir / "series").read_text().splitlines()
            if line.strip()
        ]
        if len(set(names)) != len(names):
            raise PatchSetError("series lists a patch twice")
        listed = {engine_dir / "patches" / name for name in names}
        unlisted = sorted(
            path.name
            for path in (engine_dir / "patches").glob("*.patch")
            if path not in listed
        )
        if unlisted:
            raise PatchSetError(f"patches missing from series: {', '.join(unlisted)}")
        return cls(
            engine_dir,
            tuple(Patch.load(engine_dir / "patches" / name) for name in names),
        )

    def pinned(self) -> tuple[str, str]:
        tag, revision = (self.engine_dir / "REVISION").read_text().split()
        return tag, revision

    def touched_paths(self) -> list[str]:
        return sorted({path for patch in self.patches for path in patch.paths})

    def rule_violations(self) -> list[str]:
        violations: list[str] = []
        for patch in self.patches:
            if not patch.gates:
                violations.append(f"{patch.name}: declares no {GATE_TRAILER} trailer")
            for gate in patch.gates:
                if not gate.startswith("MOZ_HEADLESS_"):
                    violations.append(
                        f"{patch.name}: gate {gate} is not MOZ_HEADLESS_*"
                    )
                if not any(gate in line for line in patch.added_lines):
                    violations.append(f"{patch.name}: never reads its gate {gate}")
        for left, right in itertools.combinations(self.patches, 2):
            for a, b in itertools.product(left.hunks, right.hunks):
                if a.touches(b):
                    violations.append(
                        f"{left.name} and {right.name}: share context in {a.path}"
                        f" near line {max(a.old_start, b.old_start)}"
                    )
        return violations


@dataclass(frozen=True)
class Outcome:
    ref: str
    case: str
    error: str | None

    @property
    def ok(self) -> bool:
        return self.error is None


def apply_cases(patches: Sequence[Patch]) -> list[tuple[str, list[Patch]]]:
    cases: list[tuple[str, list[Patch]]] = [
        (f"{patch.name} alone", [patch]) for patch in patches
    ]
    cases += [
        (f"{first.name} then {second.name}", [first, second])
        for first, second in itertools.permutations(patches, 2)
    ]
    if len(patches) > 2:
        cases.append(("all in series order", list(patches)))
        cases.append(("all in reverse order", list(reversed(patches))))
    return cases


def apply_patch(tree: Path, patch: Patch, *options: str) -> str | None:
    environment = {**os.environ, "GIT_CEILING_DIRECTORIES": str(tree.parent)}
    result = subprocess.run(
        ["git", "apply", *options, "--whitespace=nowarn", "-p1", str(patch.path)],
        cwd=tree,
        env=environment,
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode == 0:
        return None
    return "; ".join(result.stderr.split("\n")).strip("; ") or (
        f"git apply exited {result.returncode}"
    )


def fetch_from_github(ref: str, path: str) -> bytes | None:
    url = SOURCE_RAW_URL.format(ref=ref, path=path)
    try:
        with urllib.request.urlopen(url, timeout=60) as response:
            return response.read()
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return None
        raise


def fetch_from_directory(directory: Path) -> FetchSource:
    def fetch(_ref: str, path: str) -> bytes | None:
        source = directory / path
        return source.read_bytes() if source.is_file() else None

    return fetch


def check_ref(patch_set: PatchSet, ref: str, fetch: FetchSource) -> list[Outcome]:
    created = {path for patch in patch_set.patches for path in patch.created}
    with tempfile.TemporaryDirectory(prefix="live-web-patches-") as scratch:
        base = Path(scratch) / "base"
        base.mkdir()
        missing: set[str] = set()
        for path in patch_set.touched_paths():
            if path in created:
                continue
            content = fetch(ref, path)
            if content is None:
                missing.add(path)
                continue
            (base / path).parent.mkdir(parents=True, exist_ok=True)
            (base / path).write_bytes(content)
        outcomes: list[Outcome] = []
        for index, (case, patches) in enumerate(apply_cases(patch_set.patches)):
            absent = sorted(
                path for patch in patches for path in patch.paths if path in missing
            )
            if absent:
                outcomes.append(Outcome(ref, case, f"missing at {ref}: {absent[0]}"))
                continue
            tree = Path(scratch) / f"case-{index}"
            shutil.copytree(base, tree)
            error = None
            for patch in patches:
                error = apply_patch(tree, patch)
                if error is not None:
                    error = f"{patch.name}: {error}"
                    break
            outcomes.append(Outcome(ref, case, error))
            shutil.rmtree(tree)
        return outcomes


def version_tag(version: str) -> str:
    match = VERSION_TAG.match(version)
    if not match:
        raise PatchSetError(f"unrecognised Firefox version {version!r}")
    return f"FIREFOX_{version.replace('.', '_')}_RELEASE"


def canary_refs(product_details: dict[str, str]) -> list[str]:
    beta = product_details.get("LATEST_FIREFOX_DEVEL_VERSION") or ""
    esr = (
        product_details.get("FIREFOX_ESR_NEXT")
        or product_details.get("FIREFOX_ESR")
        or ""
    )
    if not beta or not esr:
        raise PatchSetError("product details name no beta or ESR version")
    return [version_tag(beta), version_tag(esr)]


def fetch_product_details() -> dict[str, str]:
    with urllib.request.urlopen(PRODUCT_DETAILS_URL, timeout=60) as response:
        return json.load(response)


def report(patch_set: PatchSet, refs: Iterable[str], fetch: FetchSource) -> int:
    failed = False
    for violation in patch_set.rule_violations():
        failed = True
        print(f"rule\t{violation}")
    for ref in refs:
        for outcome in check_ref(patch_set, ref, fetch):
            failed = failed or not outcome.ok
            status = "ok" if outcome.ok else f"FAILED\t{outcome.error}"
            print(f"{ref}\t{outcome.case}\t{status}")
    return 1 if failed else 0


def git(source: Path, *arguments: str, stdin: bytes | None = None) -> bytes:
    return subprocess.run(
        ["git", "-C", str(source), *arguments],
        input=stdin,
        capture_output=True,
        check=True,
    ).stdout


def patch_id(diff: bytes, source: Path) -> str:
    output = git(source, "patch-id", "--stable", stdin=diff).decode().split()
    if not output:
        raise PatchSetError("patch has no diff")
    return output[0]


def applied_patches(patch_set: PatchSet, source: Path, revision: str) -> list[Patch]:
    if git(source, "status", "--porcelain", "--untracked-files=no").strip():
        raise PatchSetError(f"{source} has uncommitted changes")
    ancestry = subprocess.run(
        ["git", "-C", str(source), "merge-base", "--is-ancestor", revision, "HEAD"],
        capture_output=True,
        check=False,
    )
    if ancestry.returncode != 0:
        raise PatchSetError(f"HEAD of {source} does not descend from {revision}")
    by_id = {
        patch_id(patch.path.read_bytes(), source): patch for patch in patch_set.patches
    }
    applied: list[Patch] = []
    commits = git(source, "rev-list", "--reverse", f"{revision}..HEAD").decode().split()
    for commit in commits:
        identifier = patch_id(git(source, "show", "--format=", commit), source)
        patch = by_id.get(identifier)
        if patch is None:
            raise PatchSetError(f"commit {commit} matches no patch in the series")
        applied.append(patch)
    return applied


def manifest_document(
    tag: str, revision: str, patches: Sequence[Patch]
) -> dict[str, object]:
    return {
        "format": MANIFEST_FORMAT,
        "tag": tag,
        "revision": revision,
        "patches": [
            {
                "name": patch.name,
                "subject": patch.subject,
                "gates": list(patch.gates),
                "sha256": patch.sha256,
                "bugzilla": patch.bugzilla,
            }
            for patch in patches
        ],
    }


def app_bundle(app_dir: Path) -> Path:
    if (app_dir / LINUX_EXECUTABLE).is_file():
        return app_dir
    bundles = sorted(app_dir.glob("*.app"))
    if len(bundles) != 1:
        raise PatchSetError(
            f"expected one app bundle in {app_dir}, found {len(bundles)}"
        )
    return bundles[0]


def manifest_path(app: Path) -> Path:
    if app.suffix == MACOS_BUNDLE_SUFFIX:
        return app / "Contents" / "Resources" / MANIFEST_NAME
    return app / MANIFEST_NAME


def write_manifest(
    patch_set: PatchSet, source: Path, tag: str, revision: str, app_dir: Path
) -> Path:
    document = manifest_document(
        tag, revision, applied_patches(patch_set, source, revision)
    )
    target = manifest_path(app_bundle(app_dir))
    target.write_text(json.dumps(document, indent=2) + "\n")
    return target


def write_tree_manifest(patch_set: PatchSet, source: Path, app_dir: Path) -> Path:
    for patch in patch_set.patches:
        error = apply_patch(source, patch, "--check", "--reverse")
        if error is not None:
            raise PatchSetError(f"{source} does not carry {patch.name}: {error}")
    tag, revision = patch_set.pinned()
    document = manifest_document(tag, revision, patch_set.patches)
    target = manifest_path(app_bundle(app_dir))
    target.write_text(json.dumps(document, indent=2) + "\n")
    return target


def read_manifest(app: Path) -> dict[str, Any]:
    return json.loads(manifest_path(app).read_text())


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="patchset.py")
    parser.add_argument("--engine-dir", type=Path, default=ENGINE_DIR)
    commands = parser.add_subparsers(dest="command", required=True)
    check = commands.add_parser("check")
    check.add_argument("refs", nargs="*")
    check.add_argument("--source", type=Path)
    commands.add_parser("canary")
    commands.add_parser("series")
    manifest = commands.add_parser("manifest")
    manifest.add_argument("--source", type=Path, required=True)
    manifest.add_argument("--tag", required=True)
    manifest.add_argument("--revision", required=True)
    manifest.add_argument("--app-dir", type=Path, required=True)
    tree_manifest = commands.add_parser("tree-manifest")
    tree_manifest.add_argument("--source", type=Path, required=True)
    tree_manifest.add_argument("--app-dir", type=Path, required=True)
    arguments = parser.parse_args(argv)
    try:
        patch_set = PatchSet.load(arguments.engine_dir)
        if arguments.command == "series":
            for patch in patch_set.patches:
                print(patch.path)
            return 0
        if arguments.command == "check":
            fetch = (
                fetch_from_directory(arguments.source)
                if arguments.source
                else fetch_from_github
            )
            refs = arguments.refs or [patch_set.pinned()[0]]
            return report(patch_set, refs, fetch)
        if arguments.command == "canary":
            return report(
                patch_set, canary_refs(fetch_product_details()), fetch_from_github
            )
        if arguments.command == "tree-manifest":
            print(write_tree_manifest(patch_set, arguments.source, arguments.app_dir))
            return 0
        target = write_manifest(
            patch_set,
            arguments.source,
            arguments.tag,
            arguments.revision,
            arguments.app_dir,
        )
        print(target)
        return 0
    except (PatchSetError, subprocess.CalledProcessError, OSError) as error:
        print(f"patchset: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
