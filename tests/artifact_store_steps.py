from __future__ import annotations

import json
import sys
from datetime import UTC, datetime, timedelta
from pathlib import Path

from betake.capture_store import CaptureStore, CaptureStoreError

_EPOCH = datetime(1970, 1, 1, tzinfo=UTC)
_LAYOUTS = {
    "captures": ("", False),
    "looks": (".png", False),
    "downloads": ("", True),
}


def _moment(step: dict[str, object]) -> datetime:
    micros = step["at"]
    assert isinstance(micros, int)
    return _EPOCH + timedelta(microseconds=micros)


def _name(step: dict[str, object]) -> str | None:
    name = step.get("name")
    assert name is None or isinstance(name, str)
    return name


def _perform(
    store: CaptureStore, now: list[datetime], step: dict[str, object]
) -> object:
    if "at" in step:
        now[0] = _moment(step)
    match step["op"]:
        case "write":
            content = step["content"]
            assert isinstance(content, str)
            return store.write(content.encode(), name=_name(step))
        case "path-of":
            artifact_id = step["id"]
            assert isinstance(artifact_id, str)
            return str(store.path_of(artifact_id, _name(step)))
        case "next-expiry":
            return store.seconds_until_next_expiry()
        case "expire":
            return store.expire()
        case "purge":
            return store.purge()
        case op:
            raise ValueError(f"unknown step {op!r}")


def run(kind: str, path: Path, steps: list[dict[str, object]]) -> list[object]:
    suffix, named = _LAYOUTS[kind]
    first, *rest = steps
    now = [_moment(first)]
    try:
        store = CaptureStore.open(
            path, wall_clock=lambda: now[0], suffix=suffix, named=named
        )
    except CaptureStoreError as error:
        return [{"error": str(error)}]
    return [None, *(_perform(store, now, step) for step in rest)]


if __name__ == "__main__":
    _, kind, directory = sys.argv
    print(json.dumps(run(kind, Path(directory), json.load(sys.stdin))))
