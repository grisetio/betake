from __future__ import annotations

import sys
import unicodedata
import unittest

from betake.protocol import ProtocolError
from betake.session import session_identity
from tests.core_vectors import assert_recorded

MODULE = "tests.test_core_session_vectors"
DIGITS = 10

DERIVED = (
    "a",
    "\u00e9",
    "😀",
    "work",
    "a b",
    "agent-7/task 3",
    "x" * 256,
    "\u00e9" * 128,
    "😀" * 64,
)
REFUSED = (
    "",
    "x" * 257,
    "\u00e9" * 128 + "a",
    "\n" * 257,
    "\t",
    "a\nb",
    "\x7f",
    "\u00a0",
    "\u00ad",
    "\u200b",
    "\u2028",
    "\ue000",
    "\U000e0001",
    "\U0010ffff",
)
REPRS = (
    "page.read",
    "",
    "it's",
    'say "hi"',
    "both '\"",
    "back\\slash",
    "tab\tnew\nline\rend",
    "\x00\x1f\x7f",
    "\x80\x85\u00a0\u00ad\u00e9",
    "中😀",
    "\u200b\u2028\u3000",
    "\ue000\uffff",
    "\U000e0001\U0010ffff",
)


def not_printable_ranges() -> list[list[int]]:
    ranges: list[list[int]] = []
    for code in range(sys.maxunicode + 1):
        if chr(code).isprintable():
            continue
        if ranges and ranges[-1][1] == code - 1:
            ranges[-1][1] = code
        else:
            ranges.append([code, code])
    return ranges


def spaces() -> list[int]:
    return [code for code in range(sys.maxunicode + 1) if chr(code).isspace()]


def decimal_zeros() -> list[int]:
    zeros = []
    for code in range(sys.maxunicode + 1):
        character = chr(code)
        if not character.isdecimal():
            continue
        value = unicodedata.decimal(character)
        if value == 0:
            zeros.append(code)
        if not zeros or code - zeros[-1] != value or value >= DIGITS:
            raise AssertionError(f"U+{code:04X} is not in a run of ten digits")
    return zeros


def refusal(value: str) -> dict[str, str]:
    try:
        session_identity(value)
    except ProtocolError as error:
        return {"value": value, "code": error.code, "detail": error.detail}
    raise AssertionError(f"{value!r} was not refused")


def text_vectors() -> dict[str, object]:
    return {
        "unicode_version": unicodedata.unidata_version,
        "not_printable": not_printable_ranges(),
        "space": spaces(),
        "decimal_zero": decimal_zeros(),
        "repr": [{"text": text, "repr": repr(text)} for text in REPRS],
    }


def session_vectors() -> dict[str, object]:
    return {
        "default": session_identity(None).workspace_id,
        "derived": [
            {
                "value": value,
                "utf8_bytes": len(value.encode()),
                "session_id": session_identity(value).workspace_id,
            }
            for value in DERIVED
        ],
        "refused": [refusal(value) for value in REFUSED],
    }


class CoreSessionVectorTests(unittest.TestCase):
    def test_the_recorded_python_text_rules_are_what_python_does(self) -> None:
        assert_recorded(self, "python-text.json", MODULE, text_vectors())

    def test_the_recorded_session_ids_are_what_python_derives(self) -> None:
        assert_recorded(self, "session-ids.json", MODULE, session_vectors())


if __name__ == "__main__":
    unittest.main()
