from __future__ import annotations

import ast
import fnmatch
import posixpath
import re
import shlex
import subprocess
import tomllib
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path

REPOSITORY_ROOT = Path(__file__).resolve().parents[1]
INSTRUCTIONS_NAME = "AGENTS.md"
DECISIONS_INDEX = "docs/decisions.md"
DECISIONS_DIRECTORY = "docs/decisions"
CODE_SUFFIXES = frozenset(
    {".go", ".js", ".json", ".mjs", ".nix", ".py", ".rs", ".sh", ".toml", ".ts"}
)
OWN_FILES = frozenset(
    {"tests/instruction_claims.py", "tests/test_instruction_claims.py"}
)
EXTERNAL_TOOLS = frozenset({"gh"})
CARGO_LOCK = "Cargo.lock"
CARGO_SUBCOMMANDS = frozenset(
    {
        "build",
        "check",
        "clippy",
        "deny",
        "fmt",
        "machete",
        "nextest",
        "run",
        "test",
        "tree",
    }
)
CARGO_PACKAGE_OPTIONS = frozenset({"-p", "--package"})
EXECUTABLE_MODE = "100755"
DEFAULT_DISCOVER_PATTERN = "test*.py"
UNIT_STEP = ("ci/tier1", "unit")
UNIT_DIRECTORY = "tests"

FENCE = re.compile(r"^```[^\n]*\n(.*?)^```[ \t]*$", re.MULTILINE | re.DOTALL)
SPAN = re.compile(r"`([^`\n]+)`")
LINK = re.compile(r"\[[^\]]*\]\(([^)\s]+)\)")
SCHEME = re.compile(r"[a-z][a-z0-9+.-]*:")
PLACEHOLDER = re.compile(r"<[a-z-]+>")
DEFINITIONS = (ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)
ASSIGNMENT = re.compile(r"([A-Z][A-Z0-9_]*)=.*")
DEVENV_SCRIPT = re.compile(r"scripts\.([A-Za-z0-9_-]+)\.exec")
DEVENV_TEST = "enterTest"
WORD_CHARACTERS = "A-Za-z0-9_-"
TEST_NAME = re.compile(r"tests(?:\.[A-Za-z_][A-Za-z0-9_]*)+")
SECOND_HEADING = re.compile(r"^## .*$", re.MULTILINE)
DATED_HEADING = re.compile(r"## .+ \(\d{4}-\d{2}-\d{2}[^()]*\)")


@dataclass(frozen=True)
class Repository:
    tracked: frozenset[str]
    executables: frozenset[str] = frozenset()
    ignored: frozenset[str] = frozenset()
    devenv_scripts: frozenset[str] = frozenset()
    devenv_test: bool = False
    console_scripts: frozenset[str] = frozenset()
    cargo_binaries: frozenset[str] = frozenset()
    extras: frozenset[str] = frozenset()
    crates: frozenset[str] = frozenset()
    workspace_crates: frozenset[str] = frozenset()
    code: str = ""
    sources: Mapping[str, str] = field(default_factory=dict)

    def holds(self, path: str) -> bool:
        plain = path.rstrip("/")
        return plain in self.tracked or any(
            name.startswith(f"{plain}/") for name in self.tracked
        )

    def matches(self, pattern: str) -> bool:
        return any(fnmatch.fnmatchcase(name, pattern) for name in self.tracked)

    def ignores(self, path: str) -> bool:
        return any(path.startswith(directory) for directory in self.ignored)

    def names(self, word: str) -> bool:
        bounded = rf"(?<![{WORD_CHARACTERS}]){re.escape(word)}(?![{WORD_CHARACTERS}])"
        return re.search(bounded, self.code) is not None

    def top_level_directories(self) -> frozenset[str]:
        return frozenset(name.split("/", 1)[0] for name in self.tracked if "/" in name)


def locked_packages(root: Path) -> list[dict[str, object]]:
    lock = root / CARGO_LOCK
    if not lock.exists():
        return []
    return tomllib.loads(lock.read_text(encoding="utf-8")).get("package", [])


def cargo_binaries(root: Path, tracked: frozenset[str]) -> frozenset[str]:
    names: set[str] = set()
    for manifest in sorted(tracked):
        parts = Path(manifest).parts
        if len(parts) != 3 or parts[0] != "crates" or parts[2] != "Cargo.toml":
            continue
        declared = tomllib.loads((root / manifest).read_text(encoding="utf-8"))
        names.update(str(target["name"]) for target in declared.get("bin", []))
        if f"crates/{parts[1]}/src/main.rs" in tracked and not declared.get("bin"):
            names.add(str(declared["package"]["name"]))
    names.update(
        Path(name).stem
        for name in tracked
        if fnmatch.fnmatchcase(name, "crates/*/src/bin/*.rs")
    )
    return frozenset(names)


@dataclass(frozen=True)
class Claims:
    spans: tuple[str, ...]
    links: tuple[str, ...]


def load_repository(root: Path = REPOSITORY_ROOT) -> Repository:
    listing = subprocess.run(
        ["git", "ls-files", "-s", "-z"], cwd=root, check=True, capture_output=True
    ).stdout.decode()
    modes = {
        entry.split("\t", 1)[1]: entry.split(" ", 1)[0]
        for entry in listing.split("\x00")
        if entry
    }
    executables = frozenset(
        name for name, mode in modes.items() if mode == EXECUTABLE_MODE
    )
    devenv = (root / "devenv.nix").read_text(encoding="utf-8")
    project = tomllib.loads((root / "pyproject.toml").read_text(encoding="utf-8"))[
        "project"
    ]
    packages = locked_packages(root)
    return Repository(
        tracked=frozenset(modes),
        executables=executables,
        ignored=frozenset(
            line
            for line in (root / ".gitignore").read_text(encoding="utf-8").splitlines()
            if line.endswith("/")
        ),
        devenv_scripts=frozenset(DEVENV_SCRIPT.findall(devenv)),
        devenv_test=DEVENV_TEST in devenv,
        console_scripts=frozenset(project.get("scripts", {})),
        cargo_binaries=cargo_binaries(root, frozenset(modes)),
        extras=frozenset(project.get("optional-dependencies", {})),
        crates=frozenset(str(package["name"]) for package in packages),
        workspace_crates=frozenset(
            str(package["name"]) for package in packages if "source" not in package
        ),
        code="\n".join(
            (root / name).read_text(encoding="utf-8", errors="replace")
            for name in sorted(modes)
            if name not in OWN_FILES
            and (Path(name).suffix in CODE_SUFFIXES or name in executables)
        ),
        sources={
            name: (root / name).read_text(encoding="utf-8", errors="replace")
            for name in modes
            if name.endswith(".py")
        },
    )


def claims(text: str) -> Claims:
    fenced = [
        line.strip()
        for block in FENCE.findall(text)
        for line in block.splitlines()
        if line.strip()
    ]
    prose = FENCE.sub("", text)
    return Claims(
        spans=(*fenced, *SPAN.findall(prose)),
        links=tuple(LINK.findall(SPAN.sub("", prose))),
    )


def path_problem(path: str, repository: Repository) -> str | None:
    literal = path.split("<", 1)[0]
    if repository.ignores(literal):
        return None
    if any(character in literal for character in "*?["):
        return (
            None if repository.matches(literal) else f"{path} matches no tracked file"
        )
    return None if repository.holds(literal) else f"{path} is not tracked"


def looks_like_path(word: str, repository: Repository) -> bool:
    return (
        "/" in word
        or "*" in word
        or word.startswith(".")
        or Path(word).suffix in {*CODE_SUFFIXES, ".md", ".lock", ".patch"}
        or word in repository.tracked
    )


def word_problem(word: str, repository: Repository) -> str | None:
    if PLACEHOLDER.fullmatch(word):
        return None
    if word.startswith("-"):
        if not word.startswith("--"):
            return None
        return None if repository.names(word) else f"no code defines {word}"
    if TEST_NAME.fullmatch(word):
        return unittest_name_problem(word, repository)
    if word in repository.crates:
        return None
    if looks_like_path(word, repository):
        return path_problem(word, repository)
    return None if repository.names(word) else f"no code names {word}"


def argument_problem(words: Sequence[str], repository: Repository) -> str | None:
    for word in words:
        if PLACEHOLDER.fullmatch(word):
            return None
        problem = word_problem(word, repository)
        if problem is not None:
            return problem
    return None


def discover_problem(words: Sequence[str], repository: Repository) -> str | None:
    directory = "."
    pattern = DEFAULT_DISCOVER_PATTERN
    options = iter(words)
    for option in options:
        if option == "-s":
            directory = next(options, "")
        elif option == "-p":
            pattern = next(options, "")
        else:
            return f"unittest discover takes no {option} here"
    if not repository.holds(directory):
        return f"{directory} is not tracked"
    if not repository.matches(posixpath.join(directory, pattern)):
        return f"{pattern} matches no tracked file in {directory}"
    return None


def unittest_name_problem(name: str, repository: Repository) -> str | None:
    parts = name.split(".")
    for length in range(len(parts), 0, -1):
        module = f"{'/'.join(parts[:length])}.py"
        if module in repository.tracked:
            return member_problem(module, parts[length:], repository)
    return f"{name} names no tracked test module"


def member_problem(
    module: str, members: Sequence[str], repository: Repository
) -> str | None:
    body = ast.parse(repository.sources.get(module, "")).body
    classes = {node.name: node for node in body if isinstance(node, ast.ClassDef)}
    scope: Sequence[ast.stmt] = body
    for index, member in enumerate(members):
        if PLACEHOLDER.fullmatch(member):
            return None
        definition = next(
            (
                node
                for node in scope
                if isinstance(node, DEFINITIONS) and node.name == member
            ),
            None,
        )
        if definition is None:
            return f"{module} defines no {'.'.join(members[: index + 1])}"
        scope = (
            class_scope(definition, classes)
            if isinstance(definition, ast.ClassDef)
            else ()
        )
    return None


def class_scope(
    owner: ast.ClassDef, classes: Mapping[str, ast.ClassDef]
) -> tuple[ast.stmt, ...]:
    inherited = (
        statement
        for base in owner.bases
        if isinstance(base, ast.Name) and base.id in classes
        for statement in class_scope(classes[base.id], classes)
    )
    return (*owner.body, *inherited)


def unittest_problem(words: Sequence[str], repository: Repository) -> str | None:
    if not words:
        return "unittest needs a module or discover"
    if words[0] == "discover":
        return discover_problem(words[1:], repository)
    for word in words:
        if PLACEHOLDER.fullmatch(word):
            return None
        if word.startswith("-"):
            continue
        problem = unittest_name_problem(word, repository)
        if problem is not None:
            return problem
    return None


def module_problem(words: Sequence[str], repository: Repository) -> str | None:
    if len(words) < 2 or words[0] != "-m":
        return "python runs here only as python -m <module>"
    module = words[1]
    if module == "unittest":
        return unittest_problem(words[2:], repository)
    path = module.replace(".", "/")
    if not {f"{path}.py", f"{path}/__main__.py"} & repository.tracked:
        return f"{module} is no tracked module"
    return argument_problem(words[2:], repository)


def uv_problem(words: Sequence[str], repository: Repository) -> str | None:
    if words[:1] == ["lock"]:
        return None
    if words[:1] != ["run"]:
        return f"uv {' '.join(words[:1])} is not a checked command"
    rest = list(words[1:])
    while rest[:1] == ["--extra"]:
        if len(rest) < 2 or rest[1] not in repository.extras:
            return f"pyproject.toml defines no extra {' '.join(rest[1:2])}"
        rest = rest[2:]
    return command_problem(rest, repository)


def devenv_problem(words: Sequence[str], repository: Repository) -> str | None:
    if list(words) == ["test"]:
        return None if repository.devenv_test else "devenv.nix defines no test"
    if words[:2] == ["shell", "--"] and len(words) > 2:
        return command_problem(words[2:], repository)
    return f"devenv {' '.join(words)} is not a checked command"


def go_problem(words: Sequence[str], repository: Repository) -> str | None:
    if len(words) < 3 or words[0] != "-C":
        return "go runs here only as go -C <module directory>"
    module = posixpath.join(words[1], "go.mod")
    return None if module in repository.tracked else f"{module} is not tracked"


def cargo_problem(words: Sequence[str], repository: Repository) -> str | None:
    if not words or words[0] not in CARGO_SUBCOMMANDS:
        return f"cargo {' '.join(words[:1])} is not a checked command"
    options = iter(words[1:])
    for option in options:
        if option in CARGO_PACKAGE_OPTIONS:
            package = next(options, "")
            if package not in repository.workspace_crates:
                return f"the workspace has no crate {package}"
    return None


def paths_problem(words: Sequence[str], repository: Repository) -> str | None:
    for word in words:
        if word.startswith("-"):
            continue
        problem = path_problem(word, repository)
        if problem is not None:
            return problem
    return None


def command_problem(words: Sequence[str], repository: Repository) -> str | None:
    if not words:
        return "the command is empty"
    head, rest = words[0], words[1:]
    if PLACEHOLDER.fullmatch(head):
        return None
    assignment = ASSIGNMENT.fullmatch(head)
    if assignment is not None:
        variable = assignment.group(1)
        if not repository.names(variable):
            return f"no code names {variable}"
        return command_problem(rest, repository)
    if head == "devenv":
        return devenv_problem(rest, repository)
    if head == "uv":
        return uv_problem(rest, repository)
    if head == "python":
        return module_problem(rest, repository)
    if head == "go":
        return go_problem(rest, repository)
    if head == "cargo":
        return cargo_problem(rest, repository)
    if head == "gofmt":
        return paths_problem(rest, repository)
    if head == "ruff":
        return paths_problem(rest[1:], repository)
    if head in EXTERNAL_TOOLS:
        return None
    if (
        head in repository.devenv_scripts
        or head in repository.console_scripts
        or head in repository.cargo_binaries
    ):
        return None
    if head in repository.executables:
        if (head, *rest[:1]) == UNIT_STEP and len(rest) > 1:
            return discover_problem(["-s", UNIT_DIRECTORY, *rest[1:]], repository)
        return argument_problem(rest, repository)
    return f"{head} is no command this repository defines"


def is_command(word: str, repository: Repository) -> bool:
    return (
        word in EXTERNAL_TOOLS
        or word in repository.devenv_scripts
        or word in repository.console_scripts
        or word in repository.cargo_binaries
        or word in repository.executables
    )


def span_problem(span: str, repository: Repository) -> str | None:
    try:
        words = shlex.split(span)
    except ValueError as error:
        return f"the span does not parse as a command: {error}"
    if not words:
        return "the span is empty"
    if len(words) == 1 and not is_command(words[0], repository):
        return word_problem(words[0], repository)
    return command_problem(words, repository)


def span_problems(text: str, repository: Repository) -> list[str]:
    return [
        f"`{span}`: {problem}"
        for span in claims(text).spans
        if (problem := span_problem(span, repository)) is not None
    ]


def link_problem(document: str, target: str, repository: Repository) -> str | None:
    if SCHEME.match(target) or target.startswith("#"):
        return None
    path = target.split("#", 1)[0]
    resolved = posixpath.normpath(posixpath.join(posixpath.dirname(document), path))
    if resolved.startswith(".."):
        return "the link leaves the repository"
    if resolved == "." or repository.holds(resolved):
        return None
    return f"{resolved} is not tracked"


def link_problems(document: str, text: str, repository: Repository) -> list[str]:
    return [
        f"({target}): {problem}"
        for target in claims(text).links
        if (problem := link_problem(document, target, repository)) is not None
    ]


def linked_paths(document: str, text: str) -> frozenset[str]:
    return frozenset(
        posixpath.normpath(
            posixpath.join(posixpath.dirname(document), target.split("#", 1)[0])
        )
        for target in claims(text).links
        if not SCHEME.match(target) and not target.startswith("#")
    )


def decision_areas(tracked: frozenset[str]) -> frozenset[str]:
    return frozenset(
        name
        for name in tracked
        if posixpath.dirname(name) == DECISIONS_DIRECTORY and name.endswith(".md")
    )


def undated_decisions(text: str) -> list[str]:
    return [
        heading
        for heading in SECOND_HEADING.findall(text)
        if not DATED_HEADING.fullmatch(heading)
    ]
