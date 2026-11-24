from __future__ import annotations

import ast
import json
import unittest
from collections.abc import Iterator, Mapping
from typing import ClassVar, cast

from betake.firefox_channel import (
    ChannelProtocolError,
    FrameKind,
    MessageFrame,
    decode_body,
    encode_message,
)
from tests import firefox_wire_vectors as vectors

SOURCE_ROOT = vectors.REPOSITORY_ROOT / "src" / "betake"
NAMED_CLASSES = frozenset(
    {
        "navigation_failed",
        "invalid_url",
        "no_tab",
        "timeout",
        "stale",
        "target_moved",
        "focus_changed",
        "focus_moved",
        "dropdown_closed",
        "target_covered",
        "content_unavailable",
        "viewer",
        "unsupported_codec",
        "unsupported",
    }
)
GENERIC_FAILURE = {
    "kind": "driver_failure",
    "stage": "transport",
    "cause": "engine_page_failure",
    "code": "browser_crashed",
    "detail": "the browser failed the request",
}


def _adapter_strings() -> Iterator[str]:
    for path in sorted(SOURCE_ROOT.glob("*.py")):
        for node in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
            if isinstance(node, ast.Constant) and isinstance(node.value, str):
                yield node.value


def _cases(content: object, section: str) -> list[Mapping[str, object]]:
    return cast(
        "list[Mapping[str, object]]", cast("Mapping[str, object]", content)[section]
    )


class FirefoxWireVectorTests(unittest.TestCase):
    fixtures: ClassVar[dict[str, object]]

    @classmethod
    def setUpClass(cls) -> None:
        cls.fixtures = vectors.fixtures()

    def test_the_checked_in_vectors_are_what_python_does(self) -> None:
        recorded = {
            path.name: path.read_text(encoding="utf-8")
            for path in vectors.FIXTURE_ROOT.iterdir()
        }

        self.assertEqual(
            {name: vectors.render(content) for name, content in self.fixtures.items()},
            recorded,
            f"regenerate with: {vectors.REGENERATE}",
        )

    def test_every_extension_command_has_a_request_and_no_other_does(self) -> None:
        commands = vectors.extension_commands()
        requested = {
            cast("str", case["method"])
            for case in _cases(self.fixtures["requests.json"], "cases")
        }

        self.assertEqual(55, len(commands))
        self.assertEqual(sorted(set(commands)), commands)
        self.assertEqual(set(commands), requested)

    def test_the_adapter_names_every_command_and_parameter_of_the_requests(
        self,
    ) -> None:
        named = set(_adapter_strings())
        requests = [
            cast("Mapping[str, object]", case["request"])
            for case in _cases(self.fixtures["requests.json"], "cases")
        ]

        self.assertLessEqual(set(vectors.extension_commands()), named)
        self.assertLessEqual(
            {
                parameter
                for request in requests
                for parameter in cast("Mapping[str, object]", request["params"])
            },
            named,
        )

    def test_every_extension_event_has_a_sample_and_no_other_does(self) -> None:
        events = vectors.extension_events()
        sampled = [
            cast("str", event["name"])
            for event in _cases(self.fixtures["incoming.json"], "events")
        ]

        self.assertEqual(15, len(events))
        self.assertEqual(events, sorted(sampled))

    def test_every_extension_error_class_has_a_result(self) -> None:
        classes = vectors.extension_error_classes()
        results = {
            cast("Mapping[str, str]", case["payload"])["class"]: case["error"]
            for case in _cases(self.fixtures["errors.json"], "classes")
            if cast("str", case["name"]).startswith("class-")
        }

        self.assertEqual(set(classes), set(results))
        self.assertLessEqual(NAMED_CLASSES, set(classes))
        self.assertEqual(
            NAMED_CLASSES,
            {name for name, error in results.items() if error != GENERIC_FAILURE},
        )

    def test_a_frame_nested_past_the_recursion_limit_escapes_the_channel_error(
        self,
    ) -> None:
        with self.assertRaises(RecursionError):
            decode_body(FrameKind.MESSAGE, vectors.nested(vectors.ESCAPING_NESTING))

    def test_numbers_json_cannot_write_are_read_and_never_sent(self) -> None:
        for body in (b'{"a":NaN}', b'{"a":Infinity}', b'{"a":1e400}'):
            with self.subTest(body=body):
                decoded = decode_body(FrameKind.MESSAGE, body)
                assert isinstance(decoded, MessageFrame)
                with self.assertRaises(ValueError):
                    encode_message(decoded.message)

    def test_a_frame_over_the_limit_is_not_encoded(self) -> None:
        fill = "x" * (vectors.MAX_FRAME_BYTES - len(json.dumps({"a": ""})) + 2)

        self.assertEqual(
            vectors.MAX_FRAME_BYTES, len(encode_message({"a": fill[:-1]})) - 5
        )
        with self.assertRaisesRegex(ChannelProtocolError, "a frame is too large"):
            encode_message({"a": fill})


if __name__ == "__main__":
    unittest.main()
