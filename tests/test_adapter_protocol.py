from __future__ import annotations

import asyncio
import json
import unittest
from collections.abc import Iterator, Mapping
from typing import Any, cast

from betake.adapter import (
    PYTHON_BINDINGS,
    AdapterCodec,
    AdapterFrameDecoder,
    AdapterUnexpectedError,
    EncodeError,
    Event,
    RawMessage,
    Result,
    encode_message,
    load_schema,
)
from betake.adapter.bindings import BROWSER_UNAVAILABLE_DETAIL, StructBinding
from betake.adapter.framing import MAX_MESSAGE_BYTES
from betake.adapter.proxy import setup_report
from betake.adapter.schema import EnumDef, Ref
from betake.deadlines import DeadlineExpired
from betake.diagnostics import DiagnosticStage, SanitizedCause
from betake.driver import (
    DriverFailureError,
    DriverPageOpened,
    DriverTab,
    NavigationFailureReason,
    UnsupportedCodecError,
    invalid_target,
    navigation_failure,
    unready_target,
)
from betake.firefox_channel import channel_lost
from betake.launch_failures import LaunchCheckError, LaunchFailureCause
from betake.machine_setup import MachineSetupError
from betake.observation import ObservationAdapterError, ObservationAdapterFailure
from betake.protocol import (
    MAX_FRAME_BYTES,
    STABLE_ERROR_CODES,
    ProtocolError,
    ProtocolViolation,
)
from betake.protocol.errors import (
    BROWSER_UNAVAILABLE,
    IDENTITY_INCOMPATIBLE,
    STALE_REF,
)
from betake.shown_documents import ViewerShown
from tests.adapter_vectors import FIXTURE_ROOT, REGENERATE, fixtures, render

CODEC = AdapterCodec()
SCHEMA = load_schema()


def load(relative: str) -> dict[str, Any]:
    return json.loads((FIXTURE_ROOT / relative).read_text(encoding="utf-8"))


def operations(vector: Mapping[str, Any]) -> dict[int, str]:
    return {int(key): value for key, value in vector.get("operations", {}).items()}


def message_vectors() -> Iterator[tuple[str, dict[str, Any]]]:
    for relative in load("manifest.json")["files"]:
        if relative.startswith("messages/"):
            for vector in load(relative)["vectors"]:
                yield f"{relative}:{vector['name']}", vector


def decode_one(data: bytes, pending: Mapping[int, str]) -> object:
    [raw] = AdapterFrameDecoder().feed(data)
    return CODEC.decode(raw, pending)


class AdapterProtocolTests(unittest.TestCase):
    def test_schema_agrees_with_the_client_protocol(self) -> None:
        codes = SCHEMA.types["ErrorCode"]
        assert isinstance(codes, EnumDef)

        self.assertEqual(SCHEMA.max_frame_bytes, MAX_FRAME_BYTES)
        self.assertEqual(SCHEMA.max_message_bytes, MAX_MESSAGE_BYTES)
        self.assertLessEqual(set(codes.values), STABLE_ERROR_CODES)

    def test_checked_in_vectors_are_what_the_schema_and_codec_produce(self) -> None:
        expected = {
            relative: render(content) for relative, content in fixtures().items()
        }
        present = {
            path.relative_to(FIXTURE_ROOT).as_posix()
            for path in FIXTURE_ROOT.rglob("*.json")
        }

        self.assertEqual(present, set(expected), f"run {REGENERATE}")
        for relative, text in expected.items():
            with self.subTest(file=relative):
                self.assertEqual(
                    (FIXTURE_ROOT / relative).read_text(encoding="utf-8"),
                    text,
                    f"run {REGENERATE}",
                )

    def test_every_value_type_round_trips_through_its_python_value(self) -> None:
        for name in SCHEMA.types:
            fixture = load(f"values/{name}.json")
            binding = PYTHON_BINDINGS.get(name)
            for index, case in enumerate(fixture["cases"]):
                with self.subTest(type=name, case=index):
                    attachments = [
                        bytes.fromhex(blob) for blob in case["attachments_hex"]
                    ]
                    value = CODEC.decode_value(Ref(name), case["value"], attachments)
                    out: list[bytes] = []
                    encoded = CODEC.encode_value(Ref(name), value, out)

                    if isinstance(binding, StructBinding):
                        self.assertIs(type(value), binding.python_type)
                    self.assertEqual(encoded, case["value"])
                    self.assertEqual(out, attachments)

    def test_every_message_vector_round_trips_byte_for_byte(self) -> None:
        for name, vector in message_vectors():
            with self.subTest(vector=name):
                data = bytes.fromhex(vector["bytes_hex"])
                message = decode_one(data, operations(vector))
                received = decode_one(
                    bytes.fromhex(vector.get("received_hex", vector["bytes_hex"])),
                    operations(vector),
                )

                self.assertEqual(CODEC.encode(cast("Any", message)), data)
                self.assertEqual(received, message)
                self.assertEqual(CODEC.encode(cast("Any", received)), data)

    def test_every_machine_report_vector_carries_identities_the_broker_reads(
        self,
    ) -> None:
        reports = [
            case["value"] for case in load("values/MachineReport.json")["cases"]
        ] + [
            vector["message"]["data"]["report"]
            for vector in load("messages/events.json")["vectors"]
            if vector["name"] == "machine_report"
        ]

        self.assertEqual(len(reports), 3)
        for index, report in enumerate(reports):
            with self.subTest(report=index):
                self.assertEqual(
                    setup_report(report).identity.record()["version"],
                    report["identity"]["version"],
                )

    def test_messages_decode_the_same_whatever_the_stream_splits(self) -> None:
        stream = b"".join(
            bytes.fromhex(vector["bytes_hex"]) for _, vector in message_vectors()
        )
        whole = AdapterFrameDecoder().feed(stream)
        decoder = AdapterFrameDecoder()
        pieces: list[RawMessage] = []
        for offset in range(0, len(stream), 7):
            pieces.extend(decoder.feed(stream[offset : offset + 7]))

        self.assertEqual(len(whole), len(list(message_vectors())))
        self.assertEqual(pieces, whole)
        self.assertTrue(decoder.idle)

    def test_invalid_vectors_are_refused_with_their_reason(self) -> None:
        for vector in load("invalid.json")["vectors"]:
            with self.subTest(vector=vector["name"]):
                with self.assertRaises(ProtocolViolation) as caught:
                    decode_one(bytes.fromhex(vector["bytes_hex"]), operations(vector))

                self.assertEqual(caught.exception.reason, vector["reason"])

    def test_a_frame_past_the_message_limit_is_refused_at_its_length(self) -> None:
        frame = {"jpeg": 0, "width": 1, "height": 1}
        data = encode_message(
            {
                "type": "event",
                "event": "stream_frame",
                "data": {"stream": 7, "frame": frame},
            },
            [b"jpeg"],
        )
        head = len(data) - 2 * 4 - len(b"jpeg")
        decoder = AdapterFrameDecoder(max_message_bytes=head + len(b"jpeg") - 1)

        with self.assertRaises(ProtocolViolation) as caught:
            decoder.feed(data[:-4])

        self.assertEqual(caught.exception.reason, "frame_too_large")

    def test_driver_failures_keep_the_class_and_fields_the_broker_reads(self) -> None:
        failures: list[BaseException] = [
            *(navigation_failure(reason) for reason in NavigationFailureReason),
            channel_lost(),
            invalid_target("the ref is covered by another element"),
            unready_target("the ref is hidden"),
            DriverFailureError(
                DiagnosticStage.TRANSPORT,
                SanitizedCause.ENGINE_PAGE_FAILURE,
                "the browser failed the request",
            ),
            ProtocolError(STALE_REF, "element is detached"),
            LaunchCheckError(
                LaunchFailureCause.CHANNEL_REFUSED, "the browser's hello was malformed"
            ),
            ObservationAdapterError(ObservationAdapterFailure.TARGET_DETACHED),
            UnsupportedCodecError(),
            ViewerShown(),
            DeadlineExpired(),
            asyncio.CancelledError(),
            AdapterUnexpectedError("KeyError"),
        ]
        machine_failure = ProtocolError(
            IDENTITY_INCOMPATIBLE, "the identity cannot be stored safely"
        )
        machine_failure.__cause__ = MachineSetupError(machine_failure.detail)
        failures.append(machine_failure)
        for failure in failures:
            with self.subTest(failure=repr(failure)):
                result = decode_one(
                    CODEC.encode(Result(5, "navigate", error=failure)), {5: "navigate"}
                )
                assert isinstance(result, Result)
                assert result.error is not None

                self.assertIs(type(result.error), type(failure))
                self.assertEqual(vars(result.error), vars(failure))
                self.assertIs(type(result.error.__cause__), type(failure.__cause__))

        result = decode_one(
            CODEC.encode(Result(5, "navigate", error=RuntimeError("page text"))),
            {5: "navigate"},
        )
        assert isinstance(result, Result)
        self.assertIsInstance(result.error, AdapterUnexpectedError)
        self.assertEqual(str(result.error), "RuntimeError")

    def test_an_unavailable_browser_crosses_as_a_failure_version_1_0_reads(
        self,
    ) -> None:
        data = CODEC.encode(
            Result(
                5,
                "create_tab",
                error=ProtocolError(
                    BROWSER_UNAVAILABLE,
                    "the private browser failed to start; retry in about 3 seconds",
                ),
            )
        )
        [raw] = AdapterFrameDecoder().feed(data)
        result = decode_one(data, {5: "create_tab"})
        assert isinstance(result, Result)

        self.assertEqual(
            raw.message["error"], {"kind": "unexpected", "detail": BROWSER_UNAVAILABLE}
        )
        self.assertIsInstance(result.error, ProtocolError)
        error = cast("ProtocolError", result.error)
        self.assertEqual(
            (error.code, error.detail),
            (BROWSER_UNAVAILABLE, BROWSER_UNAVAILABLE_DETAIL),
        )

    def test_page_text_with_a_lone_surrogate_arrives_as_a_replacement(self) -> None:
        opened = DriverPageOpened(DriverTab("tab-1", "about:blank", "a\ud800b"), None)
        event = decode_one(CODEC.encode(Event("page_opened", {"opened": opened})), {})
        result = decode_one(
            CODEC.encode(Result(3, "run_page_script", {"k\udc00": ["\udfff"]})),
            {3: "run_page_script"},
        )

        self.assertEqual(
            event,
            Event(
                "page_opened",
                {
                    "opened": DriverPageOpened(
                        DriverTab("tab-1", "about:blank", "a\ufffdb"), None
                    )
                },
            ),
        )
        self.assertEqual(result, Result(3, "run_page_script", {"k\ufffd": ["\ufffd"]}))
        with self.assertRaises(EncodeError):
            CODEC.encode(Result(3, "run_page_script", [2**63]))
