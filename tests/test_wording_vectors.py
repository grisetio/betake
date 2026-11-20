from __future__ import annotations

import json
import os
import unicodedata
import unittest
from collections.abc import Callable, Iterable, Sequence
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VECTORS_DIRECTORY = ROOT / "fixtures" / "core" / "wording"
TABLES_PATH = ROOT / "crates" / "betake-core" / "src" / "python" / "tables.rs"
WRITE_VARIABLE = "BETAKE_WRITE_WORDING_VECTORS"
UNICODE_END = 0x110000
SURROGATES = range(0xD800, 0xE000)
CAPITAL_SIGMA = 0x3A3
CAPITAL_I_WITH_DOT = 0x130
ENTRIES_PER_LINE = 6

type Json = object


def characters() -> Iterable[int]:
    return (point for point in range(UNICODE_END) if point not in SURROGATES)


def ranges(points: Iterable[int]) -> list[tuple[int, int]]:
    spans: list[list[int]] = []
    for point in points:
        if spans and spans[-1][1] == point - 1:
            spans[-1][1] = point
        else:
            spans.append([point, point])
    return [(start, end) for start, end in spans]


def is_cased(point: int) -> bool:
    character = chr(point)
    return (
        character.islower()
        or character.isupper()
        or unicodedata.category(character) == "Lt"
    )


def is_case_ignorable(point: int, cased: bool) -> bool:
    character = chr(point)
    if cased:
        return ("AΣ" + character).lower()[1] == "ς"
    return ("A" + character + "Σ").lower()[-1] == "ς"


def lower_runs() -> list[tuple[int, int, int, int]]:
    runs: list[list[int]] = []
    for point in characters():
        if point in (CAPITAL_SIGMA, CAPITAL_I_WITH_DOT):
            continue
        lowered = chr(point).lower()
        if lowered == chr(point):
            continue
        assert len(lowered) == 1, hex(point)
        delta = ord(lowered) - point
        if runs:
            start, end, stride, previous = runs[-1]
            step = point - end
            if previous == delta and step in (1, 2) and stride in (0, step):
                runs[-1][1:3] = [point, step]
                continue
        runs.append([point, point, 0, delta])
    return [(start, end, stride or 1, delta) for start, end, stride, delta in runs]


def ascii_fold(text: str) -> str:
    return unicodedata.normalize("NFKD", text).encode("ascii", "ignore").decode()


def fold_runs() -> list[tuple[int, int, str]]:
    runs: list[tuple[int, int, str]] = []
    for point in characters():
        folded = ascii_fold(chr(point)) if point >= 0x80 else ""
        if not folded:
            continue
        if runs:
            start, end, first = runs[-1]
            if (
                point == end + 1
                and len(first) == len(folded) == 1
                and ord(folded) == ord(first) + (point - start)
            ):
                runs[-1] = (start, point, first)
                continue
        runs.append((point, point, folded))
    return runs


def decimal_zeros() -> list[int]:
    zeros = [
        point
        for point in characters()
        if chr(point).isdecimal() and unicodedata.decimal(chr(point)) == 0
    ]
    for zero in zeros:
        assert all(
            unicodedata.decimal(chr(zero + value)) == value for value in range(10)
        ), hex(zero)
    assert sum(chr(point).isdecimal() for point in characters()) == 10 * len(zeros)
    return zeros


def rust_text(text: str) -> str:
    escaped = "".join(
        f"\\{character}"
        if character in '"\\'
        else character
        if " " <= character <= "~"
        else f"\\u{{{ord(character):x}}}"
        for character in text
    )
    return f'"{escaped}"'


def rust_entry(entry: object) -> str:
    if isinstance(entry, tuple):
        return "(" + ", ".join(rust_entry(item) for item in entry) + ")"
    if isinstance(entry, str):
        return rust_text(entry)
    assert isinstance(entry, int)
    return f"0x{entry:X}" if entry >= 0 else str(entry)


def rust_table(name: str, kind: str, entries: Sequence[object]) -> str:
    lines = [f"pub(super) const {name}: &[{kind}] = &["]
    for start in range(0, len(entries), ENTRIES_PER_LINE):
        chunk = entries[start : start + ENTRIES_PER_LINE]
        lines.append("    " + ", ".join(rust_entry(entry) for entry in chunk) + ",")
    lines.append("];")
    return "\n".join(lines)


def unicode_tables() -> list[str]:
    cased = [point for point in characters() if is_cased(point)]
    cased_set = set(cased)
    return [
        rust_table(
            "SPACE", "u32", [point for point in characters() if chr(point).isspace()]
        ),
        rust_table("LOWER", "(u32, u32, u32, i32)", lower_runs()),
        rust_table("CASED", "(u32, u32)", ranges(cased)),
        rust_table(
            "CASE_IGNORABLE",
            "(u32, u32)",
            ranges(
                point
                for point in characters()
                if point != CAPITAL_SIGMA
                and is_case_ignorable(point, point in cased_set)
            ),
        ),
        rust_table(
            "NOT_PRINTABLE",
            "(u32, u32)",
            ranges(
                point for point in range(UNICODE_END) if not chr(point).isprintable()
            ),
        ),
        rust_table("DECIMAL_ZEROS", "u32", decimal_zeros()),
        rust_table("ASCII_FOLD", "(u32, u32, &str)", fold_runs()),
    ]


def rendered_tables() -> str:
    sections = [*unicode_tables()]
    header = "// @generated by tests/test_wording_vectors.py"
    return "\n\n".join([header, *sections]) + "\n"


def outcome(produce: Callable[[], Json]) -> Json:
    try:
        return {"value": produce()}
    except Exception as error:  # noqa: BLE001
        return {"error": type(error).__name__}


SPLIT_TEXTS = (
    "",
    "  Many\n  spaces\t here ",
    "a\x1cb\x1dc\x1ed\x1ff",
    "a\x85b\xa0c d​e　f᠎g",
    " line para\x0bvt\x0cff",
    "no-space",
)
LOWER_TEXTS = (
    "Text/CSV; charset=UTF-8",
    "IMAGE/KTX",
    "İSTANBUL",
    "ΟΔΟΣ",
    "ΟΔΟΣ.",
    "Σ",
    "AΣ",
    "AΣB",
    "AͅΣ",
    "AΣͅ",
    "AΣͅB",
    "'Σ'",
    "A'Σ'B",
    "ẞⰯ\U00010400\U0001e900",
    "ꟊꟋꟌ\U00010d50",
)
JSON_STRING_TEXTS = (
    "Sign up",
    'say "hi"\\now',
    "\x00\x01\x1f\x7f\b\f\n\r\t",
    "é \U0001f600",
)


def text_vectors() -> dict[str, Json]:
    return {
        "space": [point for point in characters() if chr(point).isspace()],
        "split": [[text, text.split()] for text in SPLIT_TEXTS],
        "strip": [[text, text.strip()] for text in SPLIT_TEXTS],
        "lower_each": [
            [point, chr(point).lower()]
            for point in characters()
            if chr(point).lower() != chr(point)
        ],
        "lower": [[text, text.lower()] for text in LOWER_TEXTS],
        "ascii_fold_each": [
            [point, ascii_fold(chr(point))]
            for point in characters()
            if point >= 0x80 and ascii_fold(chr(point))
        ],
        "decimal_each": [
            [point, unicodedata.decimal(chr(point))]
            for point in characters()
            if chr(point).isdecimal()
        ],
        "not_printable": ranges(
            point for point in range(UNICODE_END) if not chr(point).isprintable()
        ),
        "json_string": [
            [text, json.dumps(text, ensure_ascii=False)] for text in JSON_STRING_TEXTS
        ],
    }


def vector_files() -> dict[str, dict[str, Json]]:
    return {
        "python-text.json": text_vectors(),
    }


def compact(value: Json) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def rendered_json(data: dict[str, Json]) -> str:
    sections = []
    for key, value in data.items():
        if isinstance(value, list) and value:
            entries = ",\n".join(f"  {compact(entry)}" for entry in value)
            sections.append(f" {compact(key)}: [\n{entries}\n ]")
        else:
            sections.append(f" {compact(key)}: {compact(value)}")
    return "{\n" + ",\n".join(sections) + "\n}\n"


def rendered_files() -> dict[Path, str]:
    files = {
        VECTORS_DIRECTORY / name: rendered_json(data)
        for name, data in vector_files().items()
    }
    files[TABLES_PATH] = rendered_tables()
    return files


class WordingVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_python_produces(self) -> None:
        for path, text in rendered_files().items():
            if os.environ.get(WRITE_VARIABLE) == "1":
                path.write_text(text, encoding="utf-8")
            with self.subTest(path=path.relative_to(ROOT).as_posix()):
                self.assertEqual(
                    text,
                    path.read_text(encoding="utf-8") if path.exists() else "",
                    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run "
                    "python -m unittest tests.test_wording_vectors",
                )


if __name__ == "__main__":
    unittest.main()
