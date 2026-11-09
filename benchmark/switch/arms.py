from __future__ import annotations

import hashlib
import json
import os
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Final

from benchmark.switch.broker_main import broker_command
from benchmark.switch.safety import SafetyError
from benchmark.switch.system_identity import (
    identity_summary,
    is_synthetic,
    synthetic_traits,
)
from benchmark.synthetic_identity import SYNTHETIC_IDENTITY
from live_web.camoufox_driver import read_browser_build
from live_web.firefox_addons import addon_id
from live_web.firefox_driver import PATCH_MANIFEST_IN_APP, find_app, read_release
from live_web.installation import BrokerEngine
from live_web.machine_identity import MachineIdentity
from live_web.protocol.errors import ProtocolError
from live_web.ublock_policy import UBLOCK_ID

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
    identity: MachineIdentity = PRESENTED_IDENTITY
    phishing_list: Path | None = None

    @property
    def addon_value(self) -> str | None:
        return os.pathsep.join(str(path) for path in self.addon_paths) or None

    @property
    def presents_system(self) -> bool:
        return not is_synthetic(self.identity)

    @property
    def machine_identity(self) -> MachineIdentity | None:
        if self.engine is CANDIDATE or self.presents_system:
            return self.identity
        return None

    def broker_command(
        self,
        handoff_file: Path | None = None,
        strict: bool = False,
        sites: Sequence[str] = (),
        code: Path | None = None,
        load_file: Path | None = None,
    ) -> list[str]:
        return broker_command(
            handoff_file,
            strict,
            camoufox_identity=self.engine is BASELINE and self.presents_system,
            sites=sites,
            code=code,
            load_file=load_file,
        )

    def identity_record(self) -> object:
        if self.presents_system:
            return {"source": "system", **identity_summary(self.identity)}
        return "synthetic" if self.engine is CANDIDATE else "camoufox default"

    def record(self) -> dict[str, object]:
        record: dict[str, object] = {
            "engine": self.engine.value,
            "dir": str(self.browser_dir),
            "addons": [addon_record(path) for path in self.addon_paths],
            "identity": self.identity_record(),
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
        }
        if self.phishing_list is not None:
            content = self.phishing_list.read_bytes()
            record["phishing_list"] = {
                "bytes": len(content),
                "sha256": hashlib.sha256(content).hexdigest(),
            }
        return record


def addon_record(path: Path) -> dict[str, object]:
    manifest = json.loads((path / "manifest.json").read_text(encoding="utf-8"))
    return {"name": manifest.get("name"), "version": manifest.get("version")}


def is_ublock(path: Path) -> bool:
    try:
        return addon_id(path) == UBLOCK_ID
    except ProtocolError:
        return False


def detect_engine(browser_dir: Path) -> BrokerEngine:
    if any(browser_dir.glob("*.app/Contents/MacOS/camoufox")):
        return BASELINE
    if (find_app(browser_dir) / PATCH_MANIFEST_IN_APP).is_file():
        return CANDIDATE
    raise ArmError(f"{browser_dir} is neither Camoufox nor a patched Firefox build")


def arms_from(
    camoufox: Path,
    patched: Path,
    addons: Sequence[Path],
    identity: MachineIdentity = PRESENTED_IDENTITY,
    phishing_list: Path | None = None,
) -> Mapping[BrokerEngine, Arm]:
    resolved_addons = tuple(path.resolve() for path in addons)
    if phishing_list is None and any(is_ublock(path) for path in resolved_addons):
        raise ArmError(
            "the patched build's uBlock Origin needs a local phishing list"
            " (--phishing-list), or its first tabs stall on a fresh profile"
        )
    found = {}
    for expected, directory in ((BASELINE, camoufox), (CANDIDATE, patched)):
        resolved = directory.expanduser().resolve()
        if detect_engine(resolved) is not expected:
            raise ArmError(f"{directory} is not a {expected.value} build")
        found[expected] = Arm(
            expected,
            resolved,
            resolved_addons,
            identity,
            phishing_list.resolve()
            if phishing_list is not None and expected is CANDIDATE
            else None,
        )
    return found


def require_public_identity(identity: MachineIdentity) -> None:
    if is_synthetic(identity):
        raise SafetyError(
            "public sites must see this Mac's own identity; the synthetic test "
            "identity is refused"
        )
    traits = synthetic_traits(identity)
    if traits:
        raise SafetyError(
            "public sites must see this Mac's own identity; the synthetic "
            + " and ".join(traits)
            + " are refused"
        )
