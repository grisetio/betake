from __future__ import annotations

import shutil
import sys
import tempfile
from collections.abc import Iterator, Sequence
from contextlib import contextmanager
from pathlib import Path
from typing import Final

from benchmark.broker import REPOSITORY, remove_root

FROZEN_PREFIX: Final = "lw381-code-"
CODE_TREES: Final = (Path("benchmark"), Path("src") / "live_web")
IGNORED: Final = shutil.ignore_patterns("__pycache__", "*.pyc")
BOOTSTRAP: Final = (
    "import runpy, sys; root = sys.argv[1]; "
    "sys.path[:0] = [root, root + '/src']; module = sys.argv[2]; "
    "sys.argv = [module, *sys.argv[3:]]; "
    "runpy.run_module(module, run_name='__main__', alter_sys=True)"
)


def _freeze(path: Path) -> None:
    for item in sorted(path.rglob("*"), reverse=True):
        item.chmod(0o555 if item.is_dir() else 0o444)
    path.chmod(0o555)


def thaw(path: Path) -> None:
    if not path.exists():
        return
    path.chmod(0o700)
    for item in path.rglob("*"):
        if item.is_dir() and not item.is_symlink():
            item.chmod(0o700)


@contextmanager
def frozen_code(source: Path = REPOSITORY) -> Iterator[Path]:
    directory = Path(tempfile.mkdtemp(prefix=FROZEN_PREFIX)).resolve()
    try:
        for tree in CODE_TREES:
            shutil.copytree(source / tree, directory / tree, ignore=IGNORED)
        _freeze(directory)
        yield directory
    finally:
        thaw(directory)
        remove_root(directory)


def frozen_module(code: Path, module: str, arguments: Sequence[str]) -> list[str]:
    return [
        sys.executable,
        "-I",
        "-B",
        "-c",
        BOOTSTRAP,
        str(code),
        module,
        *arguments,
    ]
