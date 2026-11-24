from __future__ import annotations

import dataclasses
import json
import os
import re
import unittest
from collections.abc import Callable
from enum import Enum
from pathlib import Path

from betake import registry
from betake.data_paths import WIRE_INTEGER_LIMIT
from betake.registry import (
    BROWSER_TIMER_LIMIT_MS,
    COMMON_ARGUMENTS,
    POINTER_COORDINATE_LIMIT,
    RECOVERY_ARGUMENTS,
    RECOVERY_RULES,
    REGISTRY,
    SHARED_OPTION_SUMMARIES,
    WARNING_RECOVERY_RULES,
    CommonOption,
    command_for_operation,
)

FIXTURES = Path(__file__).resolve().parents[1] / "fixtures" / "registry"
REGISTRY_PATH = FIXTURES / "registry.json"
CHECKS_PATH = FIXTURES / "checks.json"
WRITE_VARIABLE = "BETAKE_WRITE_REGISTRY_DUMP"
LAST_CODE_POINT = 0x10FFFF
DECIMAL = re.compile(r"\d")

REF = "@e1"
POINT = [4, 2]
OFFSET = [-4, 0]
BOX = [0, 0, 8, 8]

CHECK_CASES: tuple[tuple[str, dict[str, object]], ...] = (
    ("page.data", {"find": "a", "path": "$!"}),
    ("page.data", {"find": "a", "path": "$.a", "full": False}),
    ("page.data", {"path": "$!"}),
    ("page.data", {"path": "$.a", "source": "s1"}),
    ("page.data", {"find": "a", "source": "s1"}),
    ("page.find_role", {"role": "button", "with_url": True}),
    ("page.find_role", {"role": "link", "with_url": True}),
    ("page.find_role", {"role": "button", "with_url": False}),
    ("page.find_role", {"role": "link", "limit": 5, "full": True}),
    ("page.find_role", {"role": "link", "limit": 5, "full": False}),
    ("page.find_role", {"role": "button", "with_url": True, "limit": 5, "full": True}),
    ("page.find_text", {"text": "a", "limit": 5, "full": True}),
    ("tab.handoff", {"reason": "sign in"}),
    ("tab.handoff", {"reason": ""}),
    ("tab.handoff", {"reason": " \t\x1c\x85\u3000"}),
    ("tab.handoff", {"reason": "\u200b"}),
    ("tab.handoff", {"reason": "\ud800"}),
    ("tab.handoff", {"reason": "a" * 200}),
    ("tab.handoff", {"reason": "a" * 201}),
    ("tab.handoff", {"reason": "\U0001f600" * 200}),
    ("tab.handoff", {"reason": "\U0001f600" * 201}),
    ("tab.handoff", {"reason": "a", "timeout_ms": 3_600_000}),
    ("tab.handoff", {"reason": "a", "timeout_ms": 3_600_001}),
    ("tab.handoff", {"reason": "a", "timeout_ms": BROWSER_TIMER_LIMIT_MS}),
    ("tab.handoff", {"reason": "", "timeout_ms": 3_600_001}),
    ("page.click", {}),
    ("page.click", {"ref": REF}),
    ("page.click", {"at": POINT}),
    ("page.press", {"key": "Enter"}),
    ("page.press", {"key": "@e1"}),
    ("page.press", {"key": "@e12"}),
    ("page.press", {"key": "@e0"}),
    ("page.press", {"key": "@e01"}),
    ("page.press", {"key": f"@e{WIRE_INTEGER_LIMIT}"}),
    ("page.press", {"key": f"@e{WIRE_INTEGER_LIMIT + 1}"}),
    ("page.press", {"key": "@e+1"}),
    ("page.press", {"key": "@e1x"}),
    ("page.press", {"key": "@e1٣"}),
    ("page.press", {"key": "@e١"}),
    ("page.press", {"key": "@e1\U0001d7ce"}),
    ("page.press", {"key": "@e1²"}),
    ("page.press", {"key": "@E1"}),
    ("page.press", {"ref": REF, "key": "Enter"}),
    ("page.drag", {"release": True}),
    ("page.drag", {"release": True, "hold": True}),
    ("page.drag", {"release": True, "hold": False}),
    ("page.drag", {"release": True, "measure": BOX}),
    ("page.drag", {"release": True, "by": OFFSET}),
    ("page.drag", {"release": True, "from_point": POINT}),
    ("page.drag", {"release": False, "ref": REF, "to_ref": "@e2"}),
    ("page.drag", {}),
    ("page.drag", {"to_point": POINT}),
    ("page.drag", {"by": OFFSET}),
    ("page.drag", {"to_point": POINT, "by": OFFSET}),
    ("page.drag", {"to_ref": "@e2", "by": OFFSET}),
    ("page.drag", {"from_point": POINT, "to_point": POINT, "hold": True}),
    ("page.drag", {"ref": REF}),
    ("page.drag", {"ref": REF, "to_ref": "@e2"}),
    ("page.drag", {"ref": REF, "by": OFFSET}),
    ("page.drag", {"ref": REF, "to_ref": "@e2", "by": OFFSET}),
    ("page.drag", {"ref": REF, "by": OFFSET, "to_point": POINT}),
    ("page.drag", {"ref": REF, "to_ref": "@e2", "to_point": POINT}),
    ("web.fetch", {"urls": ["https://example.com/"]}),
)


def enum_order(member: Enum) -> int:
    return list(type(member)).index(member)


def encoded(value: object) -> object:
    if isinstance(value, Enum):
        return value.value
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return {
            field.name: encoded(getattr(value, field.name))
            for field in dataclasses.fields(value)
        }
    if isinstance(value, frozenset):
        members = list(value)
        if all(isinstance(member, Enum) for member in members):
            return [encoded(member) for member in sorted(members, key=enum_order)]
        texts = [member for member in members if isinstance(member, str)]
        assert len(texts) == len(members)
        return sorted(texts)
    if isinstance(value, tuple):
        return [encoded(item) for item in value]
    return value


def command_entry(command: registry.Command) -> object:
    fields = encoded(command)
    assert isinstance(fields, dict)
    return {
        **fields,
        "accepted_common_options": encoded(command.accepted_common_options),
        "syntax": command.syntax,
    }


def registry_dump() -> object:
    return {
        "commands": [command_entry(command) for command in REGISTRY],
        "common_options": [
            {
                "option": option.value,
                "argument": encoded(COMMON_ARGUMENTS[option]),
                "summary": SHARED_OPTION_SUMMARIES.get(option),
            }
            for option in CommonOption
        ],
        "shared_options": [option.value for option in SHARED_OPTION_SUMMARIES],
        "recovery_arguments": {
            tag: sorted(RECOVERY_ARGUMENTS[tag]) for tag in sorted(RECOVERY_ARGUMENTS)
        },
        "recovery_rules": [
            {"code": code, "operation": operation, "tags": list(tags)}
            for (code, operation), tags in RECOVERY_RULES.items()
        ],
        "warning_recovery_rules": [
            {"code": code, "tags": list(tags)}
            for code, tags in WARNING_RECOVERY_RULES.items()
        ],
        "pointer_coordinate_limit": POINTER_COORDINATE_LIMIT,
    }


def code_point_ranges(member: Callable[[str], bool]) -> list[list[int]]:
    ranges: list[list[int]] = []
    for code_point in range(LAST_CODE_POINT + 1):
        if not member(chr(code_point)):
            continue
        if ranges and ranges[-1][1] == code_point - 1:
            ranges[-1][1] = code_point
        else:
            ranges.append([code_point, code_point])
    return ranges


def refusal(operation: str, arguments: dict[str, object]) -> str | None:
    command = command_for_operation(operation)
    assert command is not None
    try:
        command.validate_wire_arguments(arguments)
    except ValueError as error:
        return str(error)
    return None


def checks_record() -> object:
    return {
        "decimal": code_point_ranges(lambda text: DECIMAL.fullmatch(text) is not None),
        "space": code_point_ranges(str.isspace),
        "cases": [
            {
                "operation": operation,
                "arguments": arguments,
                "refusal": refusal(operation, arguments),
            }
            for operation, arguments in CHECK_CASES
        ],
    }


def rendered(record: object) -> str:
    return json.dumps(record, indent=2, ensure_ascii=False) + "\n"


def rendered_checks(record: object) -> str:
    return json.dumps(record, indent=1) + "\n"


class RegistryDumpTests(unittest.TestCase):
    def assert_recorded(self, path: Path, text: str) -> None:
        if os.environ.get(WRITE_VARIABLE) == "1":
            path.parent.mkdir(exist_ok=True)
            path.write_text(text, encoding="utf-8")
        self.assertEqual(
            text,
            path.read_text(encoding="utf-8"),
            f"rewrite it with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
            "unittest tests.test_registry_dump, then make the Rust registry match",
        )

    def test_the_recorded_dump_is_the_python_registry(self) -> None:
        self.assert_recorded(REGISTRY_PATH, rendered(registry_dump()))

    def test_the_recorded_checks_are_what_python_refuses(self) -> None:
        self.assert_recorded(CHECKS_PATH, rendered_checks(checks_record()))

    def test_no_check_case_fails_on_its_argument_values(self) -> None:
        generic = ("unknown arguments", "missing required", " has an invalid ")
        for operation, arguments in CHECK_CASES:
            with self.subTest(operation=operation, arguments=arguments):
                outcome = refusal(operation, arguments) or ""
                self.assertFalse(any(text in outcome for text in generic), outcome)


if __name__ == "__main__":
    unittest.main()
