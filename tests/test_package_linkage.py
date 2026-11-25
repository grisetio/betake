from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

REPOSITORY_ROOT = Path(__file__).resolve().parents[1]
CHECK_LINKAGE = REPOSITORY_ROOT / "nix" / "check-linkage"
STORE_LOADER = "/nix/store/f8q4w2hbjvwy7qqwpnvbf5f4qwyww6cp-glibc-2.42-67/lib/ld-linux-aarch64.so.1"
ALLOWED_LINUX = ("libc.so.6", "libm.so.6", "libgcc_s.so.1", "ld-linux-aarch64.so.1")
FAKE_TOOL = """#!/usr/bin/env bash
for binary; do :; done
case "$*" in
*--program-headers*) cat "$binary.headers" ;;
*--dynamic*) cat "$binary.dynamic" ;;
*) cat "$binary.otool" ;;
esac
"""


def dynamic_section(*libraries: str) -> str:
    return "\n".join(
        [
            "",
            f"Dynamic section at offset 0x5a3d88 contains {len(libraries) + 2} entries:",
            "  Tag        Type                         Name/Value",
            *(
                f" 0x0000000000000001 (NEEDED)             Shared library: [{library}]"
                for library in libraries
            ),
            " 0x000000000000000c (INIT)               0x5e040",
            " 0x0000000000000000 (NULL)               0x0",
            "",
        ]
    )


def program_headers(interpreter: str | None) -> str:
    lines = [
        "",
        "Elf file type is DYN (Position-Independent Executable file)",
        "Entry point 0x5e100",
        "There are 10 program headers, starting at offset 64",
        "",
        "Program Headers:",
        "  Type           Offset   VirtAddr           PhysAddr           FileSiz  MemSiz   Flg Align",
        "  PHDR           0x000040 0x0000000000000040 0x0000000000000040 0x000230 0x000230 R   0x8",
    ]
    if interpreter is not None:
        lines += [
            "  INTERP         0x000270 0x0000000000000270 0x0000000000000270 0x000051 0x000051 R   0x1",
            f"      [Requesting program interpreter: {interpreter}]",
        ]
    lines += [
        "  LOAD           0x000000 0x0000000000000000 0x0000000000000000 0x05d2c8 0x05d2c8 R   0x10000",
        "",
    ]
    return "\n".join(lines)


def load_commands(*libraries: str) -> str:
    return "\n".join(
        [
            "/nix/store/0000000000000000000000000000000-betake-0.1.0/bin/betake:",
            *(
                f"\t{library} (compatibility version 1.0.0, current version 1351.0.0)"
                for library in libraries
            ),
            "",
        ]
    )


class CheckLinkageTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        tool = self.root / "fake-tool"
        tool.write_text(FAKE_TOOL, encoding="utf-8")
        tool.chmod(0o755)
        self.environment = {**os.environ, "READELF": str(tool), "OTOOL": str(tool)}
        self.binary = self.root / "betake"
        self.binary.write_bytes(b"")

    def run_check(self, *arguments: str, allowed: tuple[str, ...]) -> tuple[int, str]:
        listing = self.root / "allowed-libraries"
        listing.write_text("".join(f"{entry}\n" for entry in allowed), encoding="utf-8")
        completed = subprocess.run(
            ["bash", str(CHECK_LINKAGE), arguments[0], str(listing), *arguments[1:]],
            env=self.environment,
            capture_output=True,
            text=True,
            check=False,
        )
        return completed.returncode, completed.stderr

    def elf(self, libraries: tuple[str, ...], interpreter: str | None) -> None:
        Path(f"{self.binary}.dynamic").write_text(
            dynamic_section(*libraries), encoding="utf-8"
        )
        Path(f"{self.binary}.headers").write_text(
            program_headers(interpreter), encoding="utf-8"
        )

    def macho(self, *libraries: str) -> None:
        Path(f"{self.binary}.otool").write_text(
            load_commands(*libraries), encoding="utf-8"
        )

    def test_an_elf_binary_within_the_list_and_on_the_approved_loader_passes(
        self,
    ) -> None:
        self.elf(ALLOWED_LINUX, STORE_LOADER)
        self.assertEqual(
            (0, ""),
            self.run_check(
                "elf", STORE_LOADER, str(self.binary), allowed=ALLOWED_LINUX
            ),
        )

    def test_an_elf_binary_that_needs_another_library_names_it(self) -> None:
        self.elf(("libc.so.6", "libssl.so.3"), STORE_LOADER)
        self.assertEqual(
            (
                1,
                "betake links libssl.so.3, which nix/dynamic-libraries.nix does not allow\n",
            ),
            self.run_check(
                "elf", STORE_LOADER, str(self.binary), allowed=ALLOWED_LINUX
            ),
        )

    def test_a_program_interpreter_other_than_the_approved_loader_is_refused(
        self,
    ) -> None:
        self.elf(("libc.so.6",), "/lib/ld-linux-aarch64.so.1")
        self.assertEqual(
            (
                1,
                (
                    "betake has the program interpreter /lib/ld-linux-aarch64.so.1, "
                    f"and the approved loader is {STORE_LOADER}\n"
                ),
            ),
            self.run_check(
                "elf", STORE_LOADER, str(self.binary), allowed=ALLOWED_LINUX
            ),
        )

    def test_a_dynamic_binary_without_a_program_interpreter_is_refused(self) -> None:
        self.elf(("libc.so.6",), None)
        self.assertEqual(
            (
                1,
                (
                    "betake has the program interpreter none, "
                    f"and the approved loader is {STORE_LOADER}\n"
                ),
            ),
            self.run_check(
                "elf", STORE_LOADER, str(self.binary), allowed=ALLOWED_LINUX
            ),
        )

    def test_a_static_binary_without_a_program_interpreter_passes(self) -> None:
        self.elf((), None)
        self.assertEqual(
            (0, ""), self.run_check("elf", "", str(self.binary), allowed=())
        )

    def test_a_static_binary_with_a_program_interpreter_is_refused(self) -> None:
        self.elf((), STORE_LOADER)
        self.assertEqual(
            (
                1,
                (
                    f"betake has the program interpreter {STORE_LOADER}, "
                    "and a static binary must have none\n"
                ),
            ),
            self.run_check("elf", "", str(self.binary), allowed=()),
        )

    def test_a_macho_library_path_with_spaces_is_compared_whole(self) -> None:
        self.macho("/usr/lib/libSystem.B.dylib", "@rpath/Other Library.dylib")
        self.assertEqual(
            (0, ""),
            self.run_check(
                "macho",
                str(self.binary),
                allowed=("/usr/lib/libSystem.B.dylib", "@rpath/Other Library.dylib"),
            ),
        )
        self.assertEqual(
            (
                1,
                (
                    "betake links @rpath/Other Library.dylib, "
                    "which nix/dynamic-libraries.nix does not allow\n"
                ),
            ),
            self.run_check(
                "macho",
                str(self.binary),
                allowed=("/usr/lib/libSystem.B.dylib", "@rpath/Other", "Library.dylib"),
            ),
        )

    def test_a_macho_library_path_with_a_leading_space_is_not_trimmed(self) -> None:
        self.macho(" /usr/lib/libSystem.B.dylib")
        self.assertEqual(
            (
                1,
                (
                    "betake links  /usr/lib/libSystem.B.dylib, "
                    "which nix/dynamic-libraries.nix does not allow\n"
                ),
            ),
            self.run_check(
                "macho", str(self.binary), allowed=("/usr/lib/libSystem.B.dylib",)
            ),
        )


if __name__ == "__main__":
    unittest.main()
