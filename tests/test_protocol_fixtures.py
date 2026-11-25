from __future__ import annotations

import json
import unittest
from collections.abc import Callable
from pathlib import Path
from typing import Any, cast

from betake import registry
from betake.protocol import (
    MAX_FRAME_BYTES,
    MAX_REQUEST_ID_BYTES,
    OPERATION_INTRODUCED_MINOR,
    PROTOCOL_MAJOR,
    STABLE_ERROR_CODES,
    STABLE_WARNING_CODES,
    SUPPORTED_MINORS,
    Acceptance,
    ConnectionRole,
    FrameDecoder,
    Handshake,
    HandshakeResult,
    ProtocolError,
    ProtocolRange,
    ProtocolVersion,
    ProtocolViolation,
    Request,
    TerminalResult,
    decode_frame,
    encode_frame,
    ensure_operation_available,
    negotiate,
)
from betake.protocol.clock import (
    CLOCK_ROLE_REFUSED_DETAIL,
    ClockOperation,
    ClockReading,
    clock_request,
    parse_clock_request,
)
from betake.protocol.errors import INVALID_HANDSHAKE
from tests.protocol_vectors import REGENERATE, RESERIALIZED, render, vectors

FIXTURE_ROOT = Path(__file__).resolve().parents[1] / "fixtures" / "protocol" / "v1"
MANIFEST_PATH = FIXTURE_ROOT / "manifest.json"


def fixture_files() -> list[Path]:
    return sorted(
        path for path in FIXTURE_ROOT.rglob("*.json") if path != MANIFEST_PATH
    )


def load(path: Path) -> dict[str, Any]:
    return json.loads(path.read_text(encoding="utf-8"))


class ProtocolFixtureTests(unittest.TestCase):
    def test_manifest_matches_the_implementation(self) -> None:
        manifest = load(MANIFEST_PATH)

        self.assertEqual(manifest["major"], PROTOCOL_MAJOR)
        self.assertEqual(manifest["minors"], sorted(SUPPORTED_MINORS))
        self.assertEqual(manifest["frame_limit_bytes"], MAX_FRAME_BYTES)
        self.assertEqual(manifest["request_id_limit_bytes"], MAX_REQUEST_ID_BYTES)
        self.assertEqual(set(manifest["stable_error_codes"]), STABLE_ERROR_CODES)
        self.assertEqual(set(manifest["stable_warning_codes"]), STABLE_WARNING_CODES)

    def test_manifest_indexes_every_fixture_file(self) -> None:
        manifest = load(MANIFEST_PATH)

        indexed = {FIXTURE_ROOT / relative for relative in manifest["fixtures"]}
        self.assertEqual(indexed, set(fixture_files()))

    def test_reserialized_vectors_are_what_the_python_messages_write(self) -> None:
        self.assertEqual(
            render(vectors()),
            RESERIALIZED.read_text(encoding="utf-8"),
            f"run {REGENERATE}",
        )

    def test_handshake_fixtures_replay_byte_for_byte(self) -> None:
        for path in fixture_files():
            fixture = load(path)
            if fixture["kind"] != "handshake":
                continue
            with self.subTest(fixture=path.relative_to(FIXTURE_ROOT).as_posix()):
                frame = bytes.fromhex(fixture["bytes_hex"])

                self.assertEqual(encode_frame(fixture["message"]), frame)
                self.assertEqual(decode_frame(frame), fixture["message"])
                if fixture["message"]["type"] == "hello":
                    Handshake.parse(decode_frame(frame))
                else:
                    HandshakeResult.parse(decode_frame(frame))

    def test_malformed_frame_fixtures_are_rejected_with_the_recorded_reason(
        self,
    ) -> None:
        for path in fixture_files():
            fixture = load(path)
            if fixture["kind"] != "malformed-frame":
                continue
            with self.subTest(fixture=path.relative_to(FIXTURE_ROOT).as_posix()):
                frame = bytes.fromhex(fixture["bytes_hex"])

                with self.assertRaises(ProtocolViolation) as caught:
                    decode_frame(frame)

                self.assertEqual(caught.exception.reason, fixture["violation"])

                error = caught.exception.to_protocol_error()
                error_frame = encode_frame(error.to_message())
                self.assertEqual(FrameDecoder().feed(error_frame), [error.to_message()])

    def test_negotiation_fixtures_select_or_fail_as_recorded(self) -> None:
        for path in fixture_files():
            fixture = load(path)
            if fixture["kind"] != "negotiation":
                continue
            with self.subTest(fixture=path.relative_to(FIXTURE_ROOT).as_posix()):
                client = ProtocolRange(
                    fixture["client"]["major"], frozenset(fixture["client"]["minors"])
                )
                broker = ProtocolRange(
                    fixture["broker"]["major"], frozenset(fixture["broker"]["minors"])
                )

                expected = fixture["expected"]
                if "version" in expected:
                    selected = expected["version"]
                    self.assertEqual(
                        negotiate(client, broker),
                        ProtocolVersion(selected["major"], selected["minor"]),
                    )
                else:
                    with self.assertRaises(ProtocolError) as caught:
                        negotiate(client, broker)
                    self.assertEqual(caught.exception.code, expected["error"])
                    if "detail" in expected:
                        self.assertEqual(caught.exception.detail, expected["detail"])

    def test_error_code_fixtures_cover_every_stable_v1_code(self) -> None:
        seen: set[str] = set()
        for path in fixture_files():
            fixture = load(path)
            if fixture["kind"] != "error-code":
                continue
            with self.subTest(code=fixture["code"]):
                message = decode_frame(bytes.fromhex(fixture["bytes_hex"]))

                self.assertEqual(
                    cast("dict[str, object]", message["error"])["code"], fixture["code"]
                )
                self.assertEqual(
                    cast("dict[str, object]", message["error"])["detail"],
                    fixture["detail"],
                )
                self.assertIn(fixture["code"], STABLE_ERROR_CODES)
                seen.add(fixture["code"])

        self.assertEqual(seen, STABLE_ERROR_CODES)

    def test_warning_code_fixtures_cover_every_stable_v1_warning(self) -> None:
        seen: set[str] = set()
        for path in fixture_files():
            fixture = load(path)
            if fixture["kind"] != "warning-code":
                continue
            with self.subTest(code=fixture["code"]):
                frame = bytes.fromhex(fixture["bytes_hex"])
                message = decode_frame(frame)

                self.assertEqual(fixture["message"], message)
                self.assertEqual(frame, encode_frame(message))
                result = TerminalResult.parse(message)
                self.assertEqual(
                    [fixture["code"]], [warning["code"] for warning in result.warnings]
                )
                self.assertIn(fixture["code"], STABLE_WARNING_CODES)
                seen.add(fixture["code"])

        self.assertEqual(seen, STABLE_WARNING_CODES)

    def test_request_lifecycle_fixtures_replay_byte_for_byte(self) -> None:
        seen: set[str] = set()
        for path in fixture_files():
            fixture = load(path)
            if fixture["kind"] != "request-lifecycle":
                continue
            with self.subTest(fixture=path.relative_to(FIXTURE_ROOT).as_posix()):
                frame = bytes.fromhex(fixture["bytes_hex"])
                message = decode_frame(frame)

                self.assertEqual(fixture["message"], message)
                self.assertEqual(frame, encode_frame(message))
                message_type = message["type"]
                if not isinstance(message_type, str):
                    raise TypeError("decoded message type must be a string")
                seen.add(message_type)
                if message_type == "request":
                    Request.parse(message)
                elif message_type == "accepted":
                    Acceptance.parse(message)
                else:
                    TerminalResult.parse(message)

        self.assertEqual({"request", "accepted", "result"}, seen)

    def test_request_rejection_fixtures_replay_before_acceptance(self) -> None:
        seen = 0
        for path in fixture_files():
            fixture = load(path)
            if fixture["kind"] != "request-rejection":
                continue
            with self.subTest(fixture=path.relative_to(FIXTURE_ROOT).as_posix()):
                seen += 1
                request_fixture = fixture["request"]
                request_frame = bytes.fromhex(request_fixture["bytes_hex"])
                request_message = decode_frame(request_frame)
                self.assertEqual(request_fixture["message"], request_message)
                self.assertEqual(request_frame, encode_frame(request_message))
                request = Request.parse(request_message)
                command = next(
                    command
                    for command in registry.REGISTRY
                    if command.operation == request.operation
                )
                with self.assertRaises(ValueError):
                    command.validate_wire_arguments(request.arguments)

                response_fixture = fixture["response"]
                response_frame = bytes.fromhex(response_fixture["bytes_hex"])
                response_message = decode_frame(response_frame)
                self.assertEqual(response_fixture["message"], response_message)
                self.assertEqual(response_frame, encode_frame(response_message))
                self.assertEqual("error", response_message["type"])
                error = cast("dict[str, str]", response_message["error"])
                self.assertEqual("protocol_violation", error["code"])
                self.assertTrue(error["detail"].startswith("invalid_request: "))

        self.assertEqual(2, seen)

    def test_operation_fixtures_match_availability_contract(self) -> None:
        for path in fixture_files():
            fixture = load(path)
            if fixture["kind"] != "operation":
                continue
            with self.subTest(fixture=path.relative_to(FIXTURE_ROOT).as_posix()):
                introduced = fixture.get("introduced", OPERATION_INTRODUCED_MINOR)
                if fixture["expected"] == "available":
                    ensure_operation_available(
                        fixture["operation"], fixture["negotiated_minor"], introduced
                    )
                else:
                    with self.assertRaises(ProtocolError) as caught:
                        ensure_operation_available(
                            fixture["operation"],
                            fixture["negotiated_minor"],
                            introduced,
                        )
                    self.assertEqual(caught.exception.code, fixture["expected"])
                    self.assertEqual(caught.exception.detail, fixture["detail"])

    def test_message_rejection_fixtures_refuse_with_the_recorded_error(self) -> None:
        parsers: dict[str, Callable[[object], object]] = {
            "hello": Handshake.parse,
            "welcome": HandshakeResult.parse,
            "request": Request.parse,
            "accepted": Acceptance.parse,
            "result": TerminalResult.parse,
            "clock-request": lambda message: parse_clock_request(
                Request.parse(message)
            ),
            "clock-reading": lambda message: ClockReading.parse(
                cast("dict[str, object]", message)
            ),
        }
        seen: set[str] = set()
        for path in fixture_files():
            fixture = load(path)
            if fixture["kind"] != "message-rejection":
                continue
            parse = parsers[fixture["parser"]]
            seen.add(fixture["parser"])
            for case in fixture["cases"]:
                with self.subTest(
                    fixture=path.relative_to(FIXTURE_ROOT).as_posix(), case=case["name"]
                ):
                    with self.assertRaises(
                        (ProtocolViolation, ProtocolError)
                    ) as caught:
                        parse(case["message"])
                    refused = caught.exception
                    error = (
                        refused.to_protocol_error()
                        if isinstance(refused, ProtocolViolation)
                        else refused
                    )
                    self.assertEqual(case["error"], error.to_message()["error"])

        self.assertEqual(set(parsers), seen)

    def test_role_refusal_fixtures_parse_and_refuse_as_recorded(self) -> None:
        seen = 0
        for path in fixture_files():
            fixture = load(path)
            if fixture["kind"] != "role-refusal":
                continue
            with self.subTest(fixture=path.relative_to(FIXTURE_ROOT).as_posix()):
                seen += 1
                handshake = Handshake.parse(fixture["message"])

                self.assertIs(ConnectionRole.CLOCK, handshake.role)
                self.assertFalse(fixture["controllable_clock"])
                refused = ProtocolViolation(
                    INVALID_HANDSHAKE, CLOCK_ROLE_REFUSED_DETAIL
                ).to_protocol_error()
                self.assertEqual(fixture["error"], refused.to_message()["error"])

        self.assertEqual(1, seen)

    def test_clock_exchange_fixtures_replay_byte_for_byte(self) -> None:
        seen: set[str] = set()
        for path in fixture_files():
            fixture = load(path)
            if fixture["kind"] != "clock-exchange":
                continue
            for case in fixture["cases"]:
                with self.subTest(
                    fixture=path.relative_to(FIXTURE_ROOT).as_posix(), case=case["name"]
                ):
                    request = Request.parse(case["request"])
                    command = parse_clock_request(request)
                    self.assertEqual(
                        encode_frame(case["request"]),
                        encode_frame(
                            clock_request(request.request_id, command).to_message()
                        ),
                    )
                    result = TerminalResult.parse(case["result"])
                    assert result.result is not None
                    reading = ClockReading.parse(result.result)
                    self.assertEqual(
                        encode_frame(case["result"]),
                        encode_frame(
                            TerminalResult(
                                request.request_id, result=reading.to_result()
                            ).to_message()
                        ),
                    )
                    seen.add(request.operation)

        self.assertEqual({operation.value for operation in ClockOperation}, seen)


if __name__ == "__main__":
    unittest.main()
