from __future__ import annotations

import hashlib
import json
import os
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Final

from live_web.camoufox_driver import read_browser_build
from live_web.firefox_driver import PATCH_MANIFEST_IN_APP, find_app, read_release
from live_web.installation import BrokerEngine
from live_web.machine_identity import MachineIdentity
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

BASELINE: Final = BrokerEngine.CAMOUFOX
CANDIDATE: Final = BrokerEngine.FIREFOX_PATCHED
ENGINES: Final = (BASELINE, CANDIDATE)
PRESENTED_IDENTITY: Final[MachineIdentity] = SYNTHETIC_IDENTITY


class ArmError(ValueError):
    pass


@dataclass(frozen=True)
class Arm:
    engine: BrokerEngine
    browser_dir: Path
    addon_paths: tuple[Path, ...] = ()

    @property
    def addon_value(self) -> str | None:
        return os.pathsep.join(str(path) for path in self.addon_paths) or None

    @property
    def machine_identity(self) -> MachineIdentity | None:
        return PRESENTED_IDENTITY if self.engine is CANDIDATE else None

    def record(self) -> dict[str, object]:
        record: dict[str, object] = {
            "engine": self.engine.value,
            "dir": str(self.browser_dir),
            "addons": [addon_record(path) for path in self.addon_paths],
        }
        if self.engine is BASELINE:
            record["version"] = read_browser_build(self.browser_dir)
            return record
        app = find_app(self.browser_dir)
        release = read_release(app)
        manifest_path = app / PATCH_MANIFEST_IN_APP
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        record |= {
            "version": release.version,
            "build_id": release.build_id,
            "tag": manifest.get("tag"),
            "patches": [patch.get("name") for patch in manifest.get("patches", [])],
            "manifest_sha256": hashlib.sha256(manifest_path.read_bytes()).hexdigest(),
            "identity": "synthetic",
        }
        return record


def addon_record(path: Path) -> dict[str, object]:
    manifest = json.loads((path / "manifest.json").read_text(encoding="utf-8"))
    return {"name": manifest.get("name"), "version": manifest.get("version")}


def detect_engine(browser_dir: Path) -> BrokerEngine:
    if any(browser_dir.glob("*.app/Contents/MacOS/camoufox")):
        return BASELINE
    if (find_app(browser_dir) / PATCH_MANIFEST_IN_APP).is_file():
        return CANDIDATE
    raise ArmError(f"{browser_dir} is neither Camoufox nor a patched Firefox build")


def arms_from(
    camoufox: Path, patched: Path, addons: Sequence[Path]
) -> Mapping[BrokerEngine, Arm]:
    found = {}
    for expected, directory in ((BASELINE, camoufox), (CANDIDATE, patched)):
        resolved = directory.expanduser().resolve()
        if detect_engine(resolved) is not expected:
            raise ArmError(f"{directory} is not a {expected.value} build")
        found[expected] = Arm(
            expected, resolved, tuple(path.resolve() for path in addons)
        )
    return found
