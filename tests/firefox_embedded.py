from __future__ import annotations

import ast
import importlib
import io
import json
import sys
import zipfile
from collections.abc import Sequence
from pathlib import Path
from types import ModuleType
from typing import Final

from betake import page_scripts
from betake.firefox_driver import EXPERIMENT_FILES, experiment_archive

REPOSITORY_ROOT: Final = Path(__file__).resolve().parents[1]
FIXTURE_ROOT: Final = REPOSITORY_ROOT / "fixtures" / "firefox"
PACKAGE: Final = "betake"
PACKAGE_DIRECTORY: Final = REPOSITORY_ROOT / "src" / PACKAGE
SCRIPTS_AREA: Final = "scripts"
EXTENSION_AREA: Final = "extension"
EXTENSION_FILES: Final = f"{EXTENSION_AREA}/files.json"
ADAPTER_MODULES: Final = "firefox_*.py"
LOCAL_SCRIPT_SUFFIX: Final = "_SOURCE"
STREAM_SOURCE_NAMES: Final = frozenset({"COMPOSITOR_SOURCE", "SNAPSHOT_SOURCE"})
COMPARED_MEMBER_FIELDS: Final = ("date_time", "external_attr")
REGENERATE: Final = "devenv shell -- uv run python -m tests.firefox_embedded"


def module_source(stem: str) -> str:
    return (PACKAGE_DIRECTORY / f"{stem}.py").read_text(encoding="utf-8")


def assigned_strings(module: ModuleType) -> dict[str, str]:
    names: list[str] = []
    for node in ast.parse(module_source(module.__name__.rpartition(".")[2])).body:
        match node:
            case (
                ast.Assign(targets=[ast.Name(id=name)])
                | ast.AnnAssign(target=ast.Name(id=name))
            ):
                names.append(name)
            case _:
                pass
    return {
        name: value
        for name in names
        if isinstance(value := getattr(module, name, None), str)
    }


def dotted(node: ast.expr) -> str | None:
    match node:
        case ast.Name(id=name):
            return name
        case ast.Attribute(value=value, attr=attribute):
            parent = dotted(value)
            return None if parent is None else f"{parent}.{attribute}"
        case _:
            return None


def shared_names_used(source: str, shared: frozenset[str]) -> set[str]:
    shared_module = page_scripts.__name__.rpartition(".")[2]
    module_paths = {page_scripts.__name__}
    found: set[str] = set()
    tree = ast.parse(source)
    for node in ast.walk(tree):
        match node:
            case ast.ImportFrom(module=module, level=level, names=aliases):
                package_import = (level == 1 and module is None) or module == PACKAGE
                shared_import = (level == 1 and module == shared_module) or (
                    module == page_scripts.__name__
                )
                for alias in aliases:
                    if shared_import and alias.name in shared:
                        found.add(alias.name)
                    if package_import and alias.name == shared_module:
                        module_paths.add(alias.asname or alias.name)
            case ast.Import(names=aliases):
                module_paths.update(
                    alias.asname
                    for alias in aliases
                    if alias.name == page_scripts.__name__ and alias.asname
                )
            case _:
                pass
    for node in ast.walk(tree):
        match node:
            case ast.Attribute(value=value, attr=attribute) if (
                attribute in shared and dotted(value) in module_paths
            ):
                found.add(attribute)
            case _:
                pass
    return found


def script_constants() -> dict[str, str]:
    shared_strings = assigned_strings(page_scripts)
    shared: dict[str, str] = {}
    for name, source in shared_strings.items():
        if (first := shared.setdefault(source, name)) != name:
            raise ValueError(f"{first} and {name} in page_scripts hold the same text")
    scripts: dict[str, str] = {}
    for path in sorted(PACKAGE_DIRECTORY.glob(ADAPTER_MODULES)):
        module = importlib.import_module(f"{PACKAGE}.{path.stem}")
        used = shared_names_used(module_source(path.stem), frozenset(shared_strings))
        for name, source in [
            *vars(module).items(),
            *((name, shared_strings[name]) for name in sorted(used)),
        ]:
            if not isinstance(source, str):
                continue
            recorded = shared.get(source)
            if recorded is None:
                if (
                    not name.endswith(LOCAL_SCRIPT_SUFFIX)
                    or name in STREAM_SOURCE_NAMES
                ):
                    continue
                recorded = name
            if scripts.setdefault(recorded, source) != source:
                raise ValueError(f"{recorded} names two different scripts")
    return dict(sorted(scripts.items()))


def fixtures() -> dict[str, bytes]:
    files = json.dumps({"files": list(EXPERIMENT_FILES)}, indent=2) + "\n"
    return {
        EXTENSION_FILES: files.encode(),
        **{
            f"{SCRIPTS_AREA}/{name}.js": source.encode()
            for name, source in script_constants().items()
        },
    }


def present(root: Path = FIXTURE_ROOT) -> dict[str, bytes]:
    return {
        path.relative_to(root).as_posix(): path.read_bytes()
        for area in (SCRIPTS_AREA, EXTENSION_AREA)
        for path in sorted((root / area).rglob("*"))
        if path.is_file()
    }


def write(root: Path = FIXTURE_ROOT) -> None:
    expected = fixtures()
    for relative in present(root).keys() - expected.keys():
        (root / relative).unlink()
    for relative, content in expected.items():
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)


def archive_differences(candidate: bytes) -> list[str]:
    with (
        zipfile.ZipFile(io.BytesIO(experiment_archive())) as expected,
        zipfile.ZipFile(io.BytesIO(candidate)) as found,
    ):
        if found.namelist() != expected.namelist():
            return [f"members are {found.namelist()}, not {expected.namelist()}"]
        return [
            f"{ours.filename} differs in its {what}"
            for ours, theirs in zip(expected.infolist(), found.infolist(), strict=True)
            for what, same in (
                ("bytes", found.read(theirs) == expected.read(ours)),
                *(
                    (field, getattr(theirs, field) == getattr(ours, field))
                    for field in COMPARED_MEMBER_FIELDS
                ),
            )
            if not same
        ]


def main(arguments: Sequence[str]) -> int:
    if not arguments:
        write()
        return 0
    differences = archive_differences(Path(arguments[0]).read_bytes())
    for difference in differences:
        print(difference, file=sys.stderr)
    return 1 if differences else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
