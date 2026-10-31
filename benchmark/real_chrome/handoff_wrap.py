from __future__ import annotations

import argparse
import importlib.util
import sys
from collections.abc import Sequence
from pathlib import Path
from types import ModuleType
from typing import Any


def load(tool: Path) -> ModuleType:
    spec = importlib.util.spec_from_file_location("measure_handoff", tool)
    if spec is None or spec.loader is None:
        raise ImportError(tool)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def stream_params(
    quality: int, viewer: tuple[int, int], every_nth: int
) -> dict[str, Any]:
    params: dict[str, Any] = {
        "format": "jpeg",
        "quality": quality,
        "maxWidth": viewer[0],
        "maxHeight": viewer[1],
    }
    if every_nth > 1:
        params["everyNthFrame"] = every_nth
    return params


def configure(
    module: ModuleType, quality: int, viewer: tuple[int, int], every_nth: int
) -> None:
    name = f"viewer-{viewer[0]}x{viewer[1]}"
    module.QUALITY = quality
    module.VIEWERS = {name: viewer}

    def start(self: Any, size: tuple[int, int]) -> None:
        self.call("Page.startScreencast", stream_params(quality, size, every_nth))

    module.StreamingBrowser.start = start
    original_latency = module.latency

    def latency(*arguments: Any) -> Any:
        saved = module.VIEWERS
        module.VIEWERS = {"viewer-1920x1080": viewer}
        try:
            return original_latency(*arguments)
        finally:
            module.VIEWERS = saved

    module.latency = latency


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="python -m benchmark.real_chrome.handoff_wrap"
    )
    parser.add_argument("--tool", type=Path, required=True)
    parser.add_argument("--quality", type=int, default=70)
    parser.add_argument("--viewer", default="1920x1080")
    parser.add_argument("--every-nth", type=int, default=1)
    arguments, rest = parser.parse_known_args(sys.argv[1:] if argv is None else argv)
    width, height = (int(v) for v in arguments.viewer.split("x"))
    module = load(arguments.tool.resolve())
    configure(module, arguments.quality, (width, height), arguments.every_nth)
    sys.argv = [str(arguments.tool), *[r for r in rest if r != "--"]]
    return int(module.main())


if __name__ == "__main__":
    raise SystemExit(main())
