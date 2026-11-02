from __future__ import annotations

import contextlib
import io
import json
import os
import socket
import stat
import tempfile
import unittest
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest import mock

from live_web.device_identity import IDENTITY_VERSION
from live_web.machine_identity import (
    DATA_DIR_ENV,
    MACHINE_IDENTITY_VERSION,
    Area,
    Graphics,
    MachineIdentity,
    MachineIdentityError,
    Size,
    identity_path,
    import_capture,
    load_machine_identity,
    main,
    source_repository,
)
from tests.machine_identity_fixtures import (
    CAPTURED_ONLY,
    SYNTHETIC_IDENTITY,
    synthetic_capture,
)

MACHINE_FIELDS = frozenset(
    {
        "version",
        "screen",
        "available",
        "pixel_ratio",
        "colour_depth",
        "hdr",
        "refresh_rate",
        "graphics",
        "fonts",
        "logical_cores",
        "time_zone",
        "languages",
    }
)


@contextlib.contextmanager
def no_network() -> Iterator[None]:
    def refuse(*args: object, **kwargs: object) -> None:
        raise AssertionError("the import opened a socket")

    with (
        mock.patch.object(socket, "socket", refuse),
        mock.patch.object(socket, "create_connection", refuse),
        mock.patch.object(socket, "getaddrinfo", refuse),
    ):
        yield


class CaptureImportTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.data_dir = self.root / "data"

    def write_capture(self, record: dict[str, Any], name: str = "capture") -> Path:
        path = self.root / f"{name}.json"
        path.write_text(json.dumps(record))
        return path

    def imported(self, record: dict[str, Any] | None = None) -> MachineIdentity:
        capture = self.write_capture(synthetic_capture() if record is None else record)
        with no_network():
            return import_capture(capture, self.data_dir)

    def stored(self) -> dict[str, Any]:
        return json.loads(identity_path(self.data_dir).read_text())

    def test_the_import_reads_the_machine_values_of_the_capture(self) -> None:
        self.assertEqual(
            MachineIdentity(
                screen=Size(1680, 1050),
                available=Area(0, 25, 1680, 974),
                pixel_ratio=2,
                colour_depth=30,
                hdr=True,
                refresh_rate=100,
                graphics=Graphics("Synthetic Graphics Vendor", "Synthetic Renderer 0"),
                fonts=("Synthetic Sans", "Synthetic Mono"),
                logical_cores=10,
                time_zone="Pacific/Chatham",
                languages=("en-NZ", "mi"),
            ),
            self.imported(),
        )

    def test_only_machine_values_are_stored(self) -> None:
        self.imported()
        text = identity_path(self.data_dir).read_text()

        self.assertEqual(MACHINE_FIELDS, set(self.stored()))
        for captured in CAPTURED_ONLY:
            self.assertNotIn(captured, text)

    def test_fields_the_import_does_not_know_are_ignored(self) -> None:
        record = synthetic_capture()
        record["device"]["screen"]["SYNTHETIC-EXTRA"] = "SYNTHETIC-EXTRA-VALUE"
        record["device"]["SYNTHETIC-EXTRA"] = {"value": "SYNTHETIC-EXTRA-VALUE"}
        record["SYNTHETIC-EXTRA"] = "SYNTHETIC-EXTRA-VALUE"

        self.assertEqual(SYNTHETIC_IDENTITY, self.imported(record))
        self.assertNotIn("SYNTHETIC-EXTRA", identity_path(self.data_dir).read_text())

    def test_the_identity_is_owner_only_under_the_data_directory(self) -> None:
        self.imported()
        path = identity_path(self.data_dir)

        self.assertEqual(self.data_dir / "profile" / "machine-identity.json", path)
        self.assertEqual(0o600, stat.S_IMODE(path.stat().st_mode))
        for directory in (self.data_dir, path.parent):
            self.assertEqual(0o700, stat.S_IMODE(directory.stat().st_mode))
        self.assertEqual(
            [path],
            [entry for entry in self.data_dir.rglob("*") if entry.is_file()],
        )

    def test_the_stored_identity_loads_back(self) -> None:
        self.imported()

        self.assertEqual(
            SYNTHETIC_IDENTITY, load_machine_identity(identity_path(self.data_dir))
        )
        self.assertEqual(MACHINE_IDENTITY_VERSION, self.stored()["version"])

    def test_the_machine_identity_is_one_version_after_the_generated_one(
        self,
    ) -> None:
        self.assertEqual(IDENTITY_VERSION + 1, MACHINE_IDENTITY_VERSION)

    def test_a_data_directory_inside_the_repository_is_refused(self) -> None:
        repository = self.root / "repository"
        (repository / ".git").mkdir(parents=True)
        capture = self.write_capture(synthetic_capture())

        with self.assertRaisesRegex(MachineIdentityError, "repository"):
            import_capture(capture, repository / "data", repository=repository)
        self.assertFalse((repository / "data").exists())

    def test_the_repository_is_the_checkout_holding_the_module(self) -> None:
        repository = self.root / "repository"
        module = repository / "src" / "live_web" / "machine_identity.py"
        module.parent.mkdir(parents=True)
        (repository / ".git").write_text("gitdir: elsewhere\n")

        self.assertEqual(repository.resolve(), source_repository(module))
        self.assertIsNone(source_repository(self.root / "installed" / "module.py"))

    def test_importing_the_same_capture_again_changes_nothing(self) -> None:
        self.imported()
        before = identity_path(self.data_dir).stat().st_mtime_ns

        self.assertEqual(SYNTHETIC_IDENTITY, self.imported())
        self.assertEqual(before, identity_path(self.data_dir).stat().st_mtime_ns)

    def test_another_machine_replaces_the_identity_only_when_asked(self) -> None:
        self.imported()
        record = synthetic_capture()
        record["device"]["navigator"]["hardwareConcurrency"] = 14
        capture = self.write_capture(record, "other")

        with self.assertRaisesRegex(MachineIdentityError, "already imported"):
            import_capture(capture, self.data_dir)
        self.assertEqual(10, self.stored()["logical_cores"])

        import_capture(capture, self.data_dir, replace=True)
        self.assertEqual(14, self.stored()["logical_cores"])
        self.assertEqual(
            0o600, stat.S_IMODE(identity_path(self.data_dir).stat().st_mode)
        )


class ImpossibleCaptureTests(unittest.TestCase):
    def refused(self, change: Any) -> str:
        record = synthetic_capture()
        change(record["device"], record)
        with self.assertRaises(MachineIdentityError) as caught:
            MachineIdentity.from_capture(record)
        return str(caught.exception)

    def test_a_capture_an_agent_made_is_refused(self) -> None:
        def agent(device: dict[str, Any], record: dict[str, Any]) -> None:
            record["config"]["mode"] = "agent"

        self.assertIn("person", self.refused(agent))

    def test_a_pixel_ratio_no_mac_presents_is_refused(self) -> None:
        def zoomed(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["window"]["devicePixelRatio"] = 2.4

        self.assertIn("zoomed", self.refused(zoomed))

    def test_hdr_at_the_standard_depth_is_refused(self) -> None:
        def standard(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["screen"]["colorDepth"] = device["screen"]["pixelDepth"] = 24

        self.assertIn("HDR", self.refused(standard))

    def test_disagreeing_depths_are_refused(self) -> None:
        def mixed(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["screen"]["pixelDepth"] = 24

        self.assertIn("disagree", self.refused(mixed))

    def test_frames_from_a_sleeping_display_are_refused(self) -> None:
        def asleep(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["frames"].update(medianMs=130.0, p10Ms=129.5, p90Ms=130.5)

        self.assertIn("refresh rate", self.refused(asleep))

    def test_uneven_frames_are_refused(self) -> None:
        def uneven(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["frames"].update(p10Ms=8.3, p90Ms=16.7)

        self.assertIn("uneven", self.refused(uneven))

    def test_a_capture_without_frame_spread_is_refused(self) -> None:
        def missing(device: dict[str, Any], record: dict[str, Any]) -> None:
            del device["frames"]["p90Ms"]

        self.assertIn("frame intervals", self.refused(missing))

    def test_an_available_screen_outside_the_screen_is_refused(self) -> None:
        def outside(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["screen"]["availHeight"] = 1050

        self.assertIn("outside", self.refused(outside))

    def test_an_unknown_time_zone_is_refused(self) -> None:
        def unknown(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["intl"]["timeZone"] = "Synthetic/Nowhere"

        self.assertIn("time zone", self.refused(unknown))

    def test_repeated_languages_are_refused(self) -> None:
        def repeated(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["navigator"]["languages"] = ["en-NZ", "EN-nz"]

        self.assertIn("languages", self.refused(repeated))

    def test_a_capture_without_webgl_keeps_no_renderer(self) -> None:
        record = synthetic_capture()
        record["device"]["webgl"] = {"error": "SYNTHETIC-ERROR"}

        self.assertIsNone(MachineIdentity.from_capture(record).graphics)


class StoredIdentityTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name) / "profile"
        self.directory.mkdir(mode=0o700)
        self.path = self.directory / "machine-identity.json"

    def write(self, record: dict[str, Any], mode: int = 0o600) -> None:
        self.path.write_text(json.dumps(record))
        self.path.chmod(mode)

    def test_a_file_others_can_read_is_refused(self) -> None:
        self.write(SYNTHETIC_IDENTITY.record(), 0o644)

        with self.assertRaisesRegex(MachineIdentityError, "safely"):
            load_machine_identity(self.path)

    def test_a_stored_identity_with_other_fields_is_refused(self) -> None:
        self.write({**SYNTHETIC_IDENTITY.record(), "userAgent": "SYNTHETIC"})

        with self.assertRaisesRegex(MachineIdentityError, "other fields"):
            load_machine_identity(self.path)

    def test_a_stored_identity_of_another_version_is_refused(self) -> None:
        self.write({**SYNTHETIC_IDENTITY.record(), "version": IDENTITY_VERSION})

        with self.assertRaisesRegex(MachineIdentityError, "version"):
            load_machine_identity(self.path)


class ImportCommandTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.capture = self.root / "capture.json"
        self.capture.write_text(json.dumps(synthetic_capture()))

    def run_main(self, *arguments: str, data_dir: Path | None) -> tuple[int, str, str]:
        environment = {} if data_dir is None else {DATA_DIR_ENV: str(data_dir)}
        out, err = io.StringIO(), io.StringIO()
        with (
            mock.patch.dict(os.environ, environment, clear=True),
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(err),
            no_network(),
        ):
            code = main(list(arguments))
        return code, out.getvalue(), err.getvalue()

    def test_the_command_imports_into_the_configured_data_directory(self) -> None:
        data_dir = self.root / "data"

        code, out, _ = self.run_main(str(self.capture), data_dir=data_dir)

        self.assertEqual(0, code)
        self.assertIn("1680x1050 at pixel ratio 2", out)
        self.assertEqual(
            SYNTHETIC_IDENTITY, load_machine_identity(identity_path(data_dir))
        )

    def test_the_command_says_why_a_capture_is_refused(self) -> None:
        self.capture.write_text("{}")

        code, out, err = self.run_main(str(self.capture), data_dir=self.root / "data")

        self.assertEqual((1, ""), (code, out))
        self.assertIn("not a capture record", err)
        self.assertFalse((self.root / "data").exists())

    def test_the_command_needs_a_data_directory(self) -> None:
        with self.assertRaises(SystemExit):
            self.run_main(str(self.capture), data_dir=None)


if __name__ == "__main__":
    unittest.main()
