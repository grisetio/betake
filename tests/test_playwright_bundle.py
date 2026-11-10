from __future__ import annotations

import base64
import hashlib
import importlib.util
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import ModuleType

REPOSITORY = Path(__file__).resolve().parent.parent
ENGINE_DIR = REPOSITORY / "engine" / "playwright"
REBUILD_ENV = "LIVE_WEB_PLAYWRIGHT_REBUILD"


def load_rebuild() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "live_web_engine_playwright_rebuild", ENGINE_DIR / "rebuild.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


rebuild = load_rebuild()


class StripCommentsTests(unittest.TestCase):
    def test_drops_module_markers_argument_names_and_annotations(self) -> None:
        bundled = (
            "var liveWebAria = (() => {\n"
            "  // packages/isomorphic/stringUtils.ts\n"
            "  var cache = /* @__PURE__ */ new Map();\n"
            "  name(\n"
            "    element,\n"
            "    true\n"
            "    /* collectElements */\n"
            "  );\n"
            "})();\n"
        )
        self.assertEqual(
            "var liveWebAria = (() => {\n"
            "  var cache = new Map();\n"
            "  name(\n"
            "    element,\n"
            "    true\n"
            "  );\n"
            "})();\n",
            rebuild.strip_comments(bundled),
        )

    def test_keeps_comment_markers_inside_code(self) -> None:
        code = (
            '  const url = "https://example.invalid/*x*/";\n'
            "  const ratio = a /* not alone */ / b;\n"
            "  const re = /\\/\\//;\n"
        )
        self.assertEqual(code, rebuild.strip_comments(code))


class PinTests(unittest.TestCase):
    def test_tracked_bundle_carries_the_header_for_the_pinned_tag(self) -> None:
        pins = rebuild.Pins.load()
        self.assertTrue(rebuild.BUNDLE.read_text().startswith(rebuild.header(pins.tag)))

    def test_every_supported_platform_has_a_pinned_esbuild(self) -> None:
        pins = rebuild.Pins.load()
        expected = {
            rebuild.esbuild_platform(system, machine)
            for system in ("darwin", "linux")
            for machine in ("arm64", "x86_64")
        }
        self.assertEqual(expected, set(pins.esbuild_integrity))

    def test_unsupported_platform_is_refused(self) -> None:
        with self.assertRaises(rebuild.RebuildError):
            rebuild.esbuild_platform("win32", "x86_64")

    def test_integrity_mismatch_is_refused(self) -> None:
        data = b"esbuild"
        digest = base64.b64encode(hashlib.sha512(data).digest()).decode()
        rebuild.verify_integrity(data, f"sha512-{digest}")
        with self.assertRaises(rebuild.RebuildError):
            rebuild.verify_integrity(data + b"!", f"sha512-{digest}")

    def test_work_dir_inside_the_tracked_tree_is_refused(self) -> None:
        self.assertTrue(rebuild.tracked_work_dir(ENGINE_DIR / "work"))
        self.assertFalse(rebuild.tracked_work_dir(REPOSITORY / ".work" / "rebuild"))


@unittest.skipUnless(
    os.environ.get(REBUILD_ENV) == "1",
    f"set {REBUILD_ENV}=1 to fetch Playwright and esbuild and rebuild aria.js",
)
class RebuildFromSourceTests(unittest.TestCase):
    def test_rebuild_reproduces_the_tracked_bundle(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "aria.js"
            completed = subprocess.run(
                [
                    sys.executable,
                    str(ENGINE_DIR / "rebuild.py"),
                    "--work",
                    str(Path(directory) / "work"),
                    "--output",
                    str(output),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(0, completed.returncode, completed.stderr)
            self.assertEqual(rebuild.BUNDLE.read_bytes(), output.read_bytes())


if __name__ == "__main__":
    unittest.main()
