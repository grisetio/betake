from __future__ import annotations

import ast
import itertools
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path

REPOSITORY_ROOT = Path(__file__).resolve().parents[1]
TESTS_DIRECTORY = "tests"
FATES_PATH = "tests/fates.tsv"
PACKAGE_DIRECTORY = "src/betake"
PACKAGE = "betake"
HEADER = ("target", "component", "fate", "state", "note")
COMPONENTS = (
    "cli",
    "broker-core",
    "journal",
    "firefox-adapter",
    "install-supervision",
    "security-watch",
    "benchmarks",
    "stays-python",
)
FATES = ("cli-boundary", "broker-boundary", "rust-unit", "driven", "dropped", "stays")
BOUNDARY_FATES = ("cli-boundary", "broker-boundary")
OPEN = "open"
COVERED = "covered"
DONE = "done"
STATES = (OPEN, COVERED, DONE)
NOTE_NEEDS = {
    "driven": "say what to run on both binaries and compare",
    "dropped": "say why it is dropped",
    "stays": "say what it needs from the Rust binaries",
}
SUITE_PREFIX = "test_"
LIVE_PREFIX = "test_live_"


@dataclass(frozen=True)
class Fate:
    line: int
    target: str
    component: str
    fate: str
    state: str
    note: str

    @property
    def module(self) -> str:
        return ".".join(self.target.split(".")[:2])

    @property
    def parts(self) -> tuple[str, ...]:
        return tuple(self.target.split(".")[2:])


@dataclass(frozen=True)
class Module:
    imports_package: bool
    tests: Mapping[str, frozenset[str]]


def imports_package(tree: ast.AST) -> bool:
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            names = [alias.name for alias in node.names]
        elif isinstance(node, ast.ImportFrom) and node.level == 0 and node.module:
            names = [node.module]
        else:
            continue
        if any(name == PACKAGE or name.startswith(f"{PACKAGE}.") for name in names):
            return True
    return False


def class_tests(tree: ast.Module) -> dict[str, frozenset[str]]:
    return {
        node.name: frozenset(
            member.name
            for member in node.body
            if isinstance(member, ast.FunctionDef | ast.AsyncFunctionDef)
            and member.name.startswith("test")
        )
        for node in tree.body
        if isinstance(node, ast.ClassDef)
    }


def read_module(source: str) -> Module:
    tree = ast.parse(source)
    return Module(imports_package=imports_package(tree), tests=class_tests(tree))


def modules_under_tests(root: Path = REPOSITORY_ROOT) -> dict[str, Module]:
    directory = root / TESTS_DIRECTORY
    return {
        ".".join(path.relative_to(root).with_suffix("").parts): read_module(
            path.read_text(encoding="utf-8")
        )
        for path in sorted(directory.rglob("*.py"))
    }


def parse_fates(text: str) -> tuple[list[Fate], list[str]]:
    lines = text.splitlines()
    if not lines or tuple(lines[0].split("\t")) != HEADER:
        return [], [f"{FATES_PATH}:1: the first line must be {'\t'.join(HEADER)!r}"]
    fates: list[Fate] = []
    problems: list[str] = []
    for number, line in enumerate(lines[1:], start=2):
        fields = line.split("\t")
        if len(fields) != len(HEADER):
            problems.append(
                f"{FATES_PATH}:{number}: give {len(HEADER)} tab-separated fields: "
                + ", ".join(HEADER)
            )
            continue
        fates.append(Fate(number, *(field.strip() for field in fields)))
    return fates, problems


def entry_problems(fate: Fate) -> list[str]:
    where = f"{FATES_PATH}:{fate.line}"
    problems = []
    for value, known, name in (
        (fate.component, COMPONENTS, "component"),
        (fate.fate, FATES, "fate"),
        (fate.state, STATES, "state"),
    ):
        if value not in known:
            problems.append(
                f"{where}: unknown {name} {value!r}; use one of {', '.join(known)}"
            )
    if fate.state == COVERED and fate.fate not in BOUNDARY_FATES:
        problems.append(
            f"{where}: only a boundary case covers a test, and {fate.target} has "
            f"the fate {fate.fate}; set its state to open"
        )
    if len(fate.target.split(".")) not in (2, 3, 4) or not fate.target.startswith(
        f"{TESTS_DIRECTORY}."
    ):
        problems.append(
            f"{where}: name a module, class or test as tests.module[.Class[.test]]"
        )
    if fate.fate in NOTE_NEEDS and not fate.note:
        problems.append(
            f"{where}: {fate.target} has the fate {fate.fate} but no note; "
            f"{NOTE_NEEDS[fate.fate]}"
        )
    return problems


def order_problems(fates: Sequence[Fate]) -> list[str]:
    problems = []
    seen: set[str] = set()
    for previous, current in itertools.pairwise(fates):
        if current.target < previous.target:
            problems.append(
                f"{FATES_PATH}:{current.line}: {current.target} is out of order; "
                "sort the lines by target"
            )
    for fate in fates:
        if fate.target in seen:
            problems.append(
                f"{FATES_PATH}:{fate.line}: {fate.target} is listed twice; keep one"
            )
        seen.add(fate.target)
    return problems


def gone_reason(fate: Fate, modules: Mapping[str, Module]) -> str | None:
    module = modules.get(fate.module)
    if module is None:
        return "no longer exists"
    if not module.imports_package:
        return f"no longer imports {PACKAGE}"
    if fate.parts and fate.parts[0] not in module.tests:
        return f"has no class {fate.parts[0]}"
    if len(fate.parts) == 2 and fate.parts[1] not in module.tests[fate.parts[0]]:
        return f"has no test {fate.parts[0]}.{fate.parts[1]}"
    return None


def state_problems(fate: Fate, modules: Mapping[str, Module]) -> list[str]:
    where = f"{FATES_PATH}:{fate.line}"
    reason = gone_reason(fate, modules)
    if fate.state != DONE and reason is not None:
        return [f"{where}: {fate.module} {reason}; mark {fate.target} done"]
    if fate.state == DONE and reason is None:
        return [
            (
                f"{where}: {fate.target} is done but still exists and its module "
                f"imports {PACKAGE}; set its state to open"
            )
        ]
    return []


def coverage_problems(name: str, module: Module, fates: Sequence[Fate]) -> list[str]:
    whole = [fate for fate in fates if not fate.parts]
    parts = [fate for fate in fates if fate.parts]
    if whole and parts:
        return [
            (
                f"{FATES_PATH}:{parts[0].line}: {name} has a fate for the whole module "
                f"and for {parts[0].target}; keep one"
            )
        ]
    if whole:
        return []
    if not parts:
        return [f"{name} imports {PACKAGE} and has no fate; add it to {FATES_PATH}"]
    problems = []
    for class_name, tests in sorted(module.tests.items()):
        if not tests:
            continue
        target = f"{name}.{class_name}"
        listed = [fate for fate in parts if fate.parts[0] == class_name]
        whole_class = [fate for fate in listed if len(fate.parts) == 1]
        if whole_class and len(listed) > 1:
            problems.append(
                f"{FATES_PATH}:{whole_class[0].line}: {target} has a fate for the "
                "whole class and for its tests; keep one"
            )
            continue
        if whole_class:
            continue
        missing = sorted(tests - {fate.parts[1] for fate in listed})
        if missing:
            problems.append(
                f"{name} is split, but {target}.{missing[0]} has no fate; "
                f"add it to {FATES_PATH}"
            )
    return problems


def fate_problems(fates: Sequence[Fate], modules: Mapping[str, Module]) -> list[str]:
    problems = order_problems(fates)
    for fate in fates:
        problems.extend(entry_problems(fate))
        problems.extend(state_problems(fate, modules))
    live_fates: dict[str, list[Fate]] = {}
    for fate in fates:
        if fate.state != DONE:
            live_fates.setdefault(fate.module, []).append(fate)
    for name, module in sorted(modules.items()):
        if module.imports_package:
            problems.extend(coverage_problems(name, module, live_fates.get(name, [])))
    return problems


def importer_kinds(modules: Mapping[str, Module]) -> tuple[int, int, int]:
    names = [
        name.rsplit(".", 1)[1]
        for name, module in modules.items()
        if module.imports_package
    ]
    live = sum(name.startswith(LIVE_PREFIX) for name in names)
    suites = sum(name.startswith(SUITE_PREFIX) for name in names)
    return suites - live, live, len(names) - suites


def package_bytes(root: Path = REPOSITORY_ROOT) -> int:
    return sum(path.stat().st_size for path in (root / PACKAGE_DIRECTORY).rglob("*.py"))


def count_table(fates: Iterable[Fate]) -> list[str]:
    counts: dict[tuple[str, str], int] = {}
    for fate in fates:
        if fate.state == OPEN:
            key = (fate.component, fate.fate)
            counts[key] = counts.get(key, 0) + 1
    rows = [
        "| Component | " + " | ".join(FATES) + " | Open |",
        "| --- |" + " ---: |" * (len(FATES) + 1),
    ]
    for component in (*COMPONENTS, None):
        cells = [
            sum(
                count
                for (where, fate), count in counts.items()
                if fate == name and component in (None, where)
            )
            for name in FATES
        ]
        rows.append(
            f"| {component or 'Total'} | "
            + " | ".join(str(cell) for cell in cells)
            + f" | {sum(cells)} |"
        )
    return rows


def receipt(
    fates: Sequence[Fate], modules: Mapping[str, Module], python_bytes: int
) -> str:
    suites, live, support = importer_kinds(modules)
    covered = sum(fate.state == COVERED for fate in fates)
    done = sum(fate.state == DONE for fate in fates)
    return "\n".join(
        [
            f"Fate entries in {FATES_PATH}, open, by component and fate:",
            "",
            *count_table(fates),
            "",
            f"Covered entries: {covered}.",
            f"Done entries: {done}.",
            (
                f"Modules under {TESTS_DIRECTORY}/ importing {PACKAGE}: {suites} "
                f"browser-free, {live} live, {support} support."
            ),
            f"Python under {PACKAGE_DIRECTORY}/: {python_bytes:,} bytes.",
        ]
    )


def load_fates(root: Path = REPOSITORY_ROOT) -> tuple[list[Fate], list[str]]:
    return parse_fates((root / FATES_PATH).read_text(encoding="utf-8"))


def main() -> int:
    fates, problems = load_fates()
    modules = modules_under_tests()
    problems.extend(fate_problems(fates, modules))
    if problems:
        print("\n".join(problems))
        return 1
    print(receipt(fates, modules, package_bytes()))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
