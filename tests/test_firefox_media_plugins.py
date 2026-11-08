from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from live_web.firefox_media_plugins import OPENH264, carry_media_plugins

OPENH264_VERSION = "2.6.0"
OPENH264_DIR = f"gmp-gmpopenh264/{OPENH264_VERSION}"
OPENH264_VERSION_LINE = (
    f'user_pref("media.gmp-gmpopenh264.version", "{OPENH264_VERSION}");'
)
OPENH264_PREF_LINES = (
    'user_pref("media.gmp-gmpopenh264.abi", "aarch64-gcc3");',
    'user_pref("media.gmp-gmpopenh264.hashValue", "d695");',
    'user_pref("media.gmp-gmpopenh264.lastDownload", 1794160023);',
    'user_pref("media.gmp-gmpopenh264.lastInstallStart", 1794160023);',
    'user_pref("media.gmp-gmpopenh264.lastUpdate", 1794160023);',
    OPENH264_VERSION_LINE,
)
MANAGER_PREF_LINES = (
    'user_pref("media.gmp-manager.buildID", "20261102114232");',
    'user_pref("media.gmp-manager.lastCheck", 1794160023);',
)
SESSION_PREF_LINES = (
    'user_pref("browser.startup.homepage", "https://mail.example/");',
    'user_pref("media.gmp-widevinecdm.version", "4.10.3112.0");',
    'user_pref("privacy.sanitize.pending", "[]");',
)


def install_openh264(profile: Path, version_line: str = OPENH264_VERSION_LINE) -> None:
    installed = profile / OPENH264_DIR
    installed.mkdir(parents=True)
    for name in OPENH264.files:
        (installed / name).write_bytes(name.encode())
    widevine = profile / "gmp-widevinecdm" / "4.10.3112.0"
    widevine.mkdir(parents=True)
    (widevine / "libwidevinecdm.dylib").write_bytes(b"widevine")
    storage = profile / "gmp" / "Darwin_aarch64-gcc3" / "gmp-gmpopenh264" / "id"
    storage.mkdir(parents=True)
    (storage / "salt").write_bytes(b"origin storage")
    lines = (
        *(line for line in OPENH264_PREF_LINES if line != OPENH264_VERSION_LINE),
        version_line,
        *MANAGER_PREF_LINES,
        *SESSION_PREF_LINES,
    )
    (profile / "prefs.js").write_text(
        "// Mozilla User Preferences\n\n" + "\n".join(lines) + "\n"
    )


class CarryTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.main = Path(directory.name) / "main"
        self.private = Path(directory.name) / "private"
        self.main.mkdir()
        self.private.mkdir()

    def private_files(self) -> list[str]:
        return sorted(
            path.relative_to(self.private).as_posix()
            for path in self.private.rglob("*")
            if path.is_file()
        )

    def test_only_openh264s_files_and_install_prefs_are_carried(self) -> None:
        install_openh264(self.main)

        self.assertEqual(
            (OPENH264.plugin_id,), carry_media_plugins(self.main, self.private)
        )

        self.assertEqual(
            sorted(
                ["prefs.js", *(f"{OPENH264_DIR}/{name}" for name in OPENH264.files)]
            ),
            self.private_files(),
        )
        self.assertEqual(
            sorted((*OPENH264_PREF_LINES, *MANAGER_PREF_LINES)),
            sorted((self.private / "prefs.js").read_text().splitlines()),
        )
        self.assertEqual(
            b"libgmpopenh264.dylib",
            (self.private / OPENH264_DIR / "libgmpopenh264.dylib").read_bytes(),
        )

    def test_the_carried_profile_is_owner_only(self) -> None:
        install_openh264(self.main)

        carry_media_plugins(self.main, self.private)

        for path in self.private.rglob("*"):
            with self.subTest(path=path.name):
                expected = 0o700 if path.is_dir() else 0o600
                self.assertEqual(expected, path.stat().st_mode & 0o777)

    def test_nothing_is_carried_without_a_recorded_version(self) -> None:
        install_openh264(self.main, version_line="")

        self.assertEqual((), carry_media_plugins(self.main, self.private))
        self.assertEqual([], self.private_files())

    def test_a_recorded_version_without_its_directory_is_not_carried(self) -> None:
        install_openh264(
            self.main,
            version_line='user_pref("media.gmp-gmpopenh264.version", "2.6.1");',
        )

        self.assertEqual((), carry_media_plugins(self.main, self.private))
        self.assertEqual([], self.private_files())

    def test_a_missing_plugin_file_leaves_no_partial_copy(self) -> None:
        install_openh264(self.main)
        (self.main / OPENH264_DIR / "gmpopenh264.info").unlink()

        self.assertEqual((), carry_media_plugins(self.main, self.private))
        self.assertEqual([], list(self.private.iterdir()))

    def test_a_linked_plugin_file_is_not_followed(self) -> None:
        install_openh264(self.main)
        library = self.main / OPENH264_DIR / "libgmpopenh264.dylib"
        library.unlink()
        library.symlink_to(self.main / "prefs.js")

        self.assertEqual((), carry_media_plugins(self.main, self.private))
        self.assertEqual([], list(self.private.iterdir()))

    def test_a_version_that_leaves_the_plugin_directory_is_refused(self) -> None:
        for index, version in enumerate(("../../outside", "..", "2.6/../..", "")):
            with self.subTest(version=version):
                main = self.main / f"main-{index}"
                main.mkdir()
                (main / "prefs.js").write_text(
                    f'user_pref("media.gmp-gmpopenh264.version", "{version}");\n'
                )

                self.assertEqual((), carry_media_plugins(main, self.private))
        self.assertEqual([], list(self.private.iterdir()))

    def test_a_missing_main_profile_carries_nothing(self) -> None:
        self.assertEqual((), carry_media_plugins(self.main / "absent", self.private))


if __name__ == "__main__":
    unittest.main()
