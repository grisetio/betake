from __future__ import annotations

import json
from collections.abc import Iterator, Mapping
from pathlib import Path
from typing import Final

from benchmark.switch.safety import results_outside_tree

TRIALS_FILE: Final = "trials.jsonl"
VISITS_FILE: Final = "visits.jsonl"
MANIFEST_FILE: Final = "manifest.json"
MEASURES_FILE: Final = "measures.jsonl"
EGRESS_FILE: Final = "egress.jsonl"


class RunStore:
    def __init__(self, directory: Path) -> None:
        self.directory = results_outside_tree(directory)
        self.directory.mkdir(parents=True, exist_ok=True)

    def append(self, name: str, record: Mapping[str, object]) -> None:
        with (self.directory / name).open("a", encoding="utf-8") as handle:
            handle.write(json.dumps(record, sort_keys=True) + "\n")

    def records(self, name: str) -> Iterator[dict[str, object]]:
        path = self.directory / name
        if not path.is_file():
            return
        with path.open(encoding="utf-8") as handle:
            for line in handle:
                if line.strip():
                    yield json.loads(line)

    def manifest(self) -> dict[str, object]:
        path = self.directory / MANIFEST_FILE
        if not path.is_file():
            return {}
        return json.loads(path.read_text(encoding="utf-8"))

    def write_manifest(self, record: Mapping[str, object]) -> None:
        partial = self.directory / f".{MANIFEST_FILE}.partial"
        partial.write_text(json.dumps(record, indent=1, sort_keys=True) + "\n")
        partial.replace(self.directory / MANIFEST_FILE)
