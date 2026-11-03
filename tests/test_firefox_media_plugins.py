from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from live_web.firefox_media_plugins import (
    OPENH264,
    WIDEVINE,
    carry_media_plugins,
)

WIDEVINE_VERSION = "4.10.3112.0"
WIDEVINE_DIR = f"gmp-widevinecdm/{WIDEVINE_VERSION}"
WIDEVINE_VERSION_LINE = (
    f'user_pref("media.gmp-widevinecdm.version", "{WIDEVINE_VERSION}");'
)
WIDEVINE_PREF_LINES = (
    'user_pref("media.gmp-widevinecdm.abi", "aarch64-gcc3");',
    'user_pref("media.gmp-widevinecdm.hashValue", "6f31");',
    'user_pref("media.gmp-widevinecdm.lastDownload", 1793679645);',
    'user_pref("media.gmp-widevinecdm.lastInstallStart", 1793679645);',
    'user_pref("media.gmp-widevinecdm.lastUpdate", 1793679645);',
    WIDEVINE_VERSION_LINE,
)
MANAGER_PREF_LINES = (
    'user_pref("media.gmp-manager.buildID", "20261102114232");',
    'user_pref("media.gmp-manager.lastCheck", 1793679645);',
)
SESSION_PREF_LINES = (
    'user_pref("browser.startup.homepage", "https://mail.example/");',
    'user_pref("media.gmp-gmpopenh264.lastDownloadFailed", 1793679645);',
    'user_pref("privacy.sanitize.pending", "[]");',
)


def install_widevine(profile: Path, version_line: str = WIDEVINE_VERSION_LINE) -> None:
    installed = profile / WIDEVINE_DIR
    installed.mkdir(parents=True)
    for name in (*WIDEVINE.files, "LICENSE"):
        (installed / name).write_bytes(name.encode())
    storage = profile / "gmp" / "Darwin_aarch64-gcc3" / "gmp-widevinecdm" / "id"
    storage.mkdir(parents=True)
    (storage / "salt").write_bytes(b"origin storage")
    lines = (
        *(line for line in WIDEVINE_PREF_LINES if line != WIDEVINE_VERSION_LINE),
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

    def test_only_the_plugin_files_and_their_install_prefs_are_carried(self) -> None:
        install_widevine(self.main)

        self.assertEqual(
            (WIDEVINE.plugin_id,), carry_media_plugins(self.main, self.private)
        )

        self.assertEqual(
            sorted(
                ["prefs.js", *(f"{WIDEVINE_DIR}/{name}" for name in WIDEVINE.files)]
            ),
            self.private_files(),
        )
        self.assertEqual(
            sorted((*WIDEVINE_PREF_LINES, *MANAGER_PREF_LINES)),
            sorted((self.private / "prefs.js").read_text().splitlines()),
        )
        self.assertEqual(
            b"libwidevinecdm.dylib",
            (self.private / WIDEVINE_DIR / "libwidevinecdm.dylib").read_bytes(),
        )

    def test_the_carried_profile_is_owner_only(self) -> None:
        install_widevine(self.main)

        carry_media_plugins(self.main, self.private)

        for path in self.private.rglob("*"):
            with self.subTest(path=path.name):
                expected = 0o700 if path.is_dir() else 0o600
                self.assertEqual(expected, path.stat().st_mode & 0o777)

    def test_nothing_is_carried_without_a_recorded_version(self) -> None:
        install_widevine(self.main, version_line="")

        self.assertEqual((), carry_media_plugins(self.main, self.private))
        self.assertEqual([], self.private_files())

    def test_a_recorded_version_without_its_directory_is_not_carried(self) -> None:
        install_widevine(
            self.main,
            version_line='user_pref("media.gmp-widevinecdm.version", "4.10.3200.0");',
        )

        self.assertEqual((), carry_media_plugins(self.main, self.private))
        self.assertEqual([], self.private_files())

    def test_a_missing_plugin_file_leaves_no_partial_copy(self) -> None:
        install_widevine(self.main)
        (self.main / WIDEVINE_DIR / "libwidevinecdm.dylib.sig").unlink()

        self.assertEqual((), carry_media_plugins(self.main, self.private))
        self.assertEqual([], list(self.private.iterdir()))

    def test_a_linked_plugin_file_is_not_followed(self) -> None:
        install_widevine(self.main)
        library = self.main / WIDEVINE_DIR / "libwidevinecdm.dylib"
        library.unlink()
        library.symlink_to(self.main / "prefs.js")

        self.assertEqual((), carry_media_plugins(self.main, self.private))
        self.assertEqual([], list(self.private.iterdir()))

    def test_a_version_that_leaves_the_plugin_directory_is_refused(self) -> None:
        for index, version in enumerate(("../../outside", "..", "4.10/../..", "")):
            with self.subTest(version=version):
                main = self.main / f"main-{index}"
                main.mkdir()
                (main / "prefs.js").write_text(
                    f'user_pref("media.gmp-widevinecdm.version", "{version}");\n'
                )

                self.assertEqual((), carry_media_plugins(main, self.private))
        self.assertEqual([], list(self.private.iterdir()))

    def test_openh264_is_carried_the_same_way(self) -> None:
        installed = self.main / OPENH264.plugin_id / "2.6.0"
        installed.mkdir(parents=True)
        for name in OPENH264.files:
            (installed / name).write_bytes(b"x")
        (self.main / "prefs.js").write_text(
            'user_pref("media.gmp-gmpopenh264.version", "2.6.0");\n'
        )

        self.assertEqual(
            (OPENH264.plugin_id,), carry_media_plugins(self.main, self.private)
        )
        self.assertTrue((self.private / OPENH264.plugin_id / "2.6.0").is_dir())

    def test_a_missing_main_profile_carries_nothing(self) -> None:
        self.assertEqual((), carry_media_plugins(self.main / "absent", self.private))


if __name__ == "__main__":
    unittest.main()
