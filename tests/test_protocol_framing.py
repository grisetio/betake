from __future__ import annotations

import struct
import unittest
from typing import cast

from live_web.protocol import (
    MAX_FRAME_BYTES,
    PROTOCOL_VIOLATION,
    FrameDecoder,
    ProtocolViolation,
    decode_frame,
    encode_frame,
)


class FrameCodecTests(unittest.TestCase):
    def test_round_trip_encodes_one_json_object_behind_big_endian_length(self) -> None:
        message = {"type": "hello", "role": "command", "note": "héllo ✅"}

        frame = encode_frame(message)

        (length,) = struct.unpack(">I", frame[:4])
        self.assertEqual(length, len(frame) - 4)
        self.assertEqual(decode_frame(frame), message)

    def test_encoding_is_compact_utf8_json(self) -> None:
        frame = encode_frame({"type": "hello"})

        payload = frame[4:]
        self.assertEqual(payload, b'{"type":"hello"}')

    def test_rejects_invalid_utf8_payload(self) -> None:
        frame = struct.pack(">I", 4) + b"\xff\xfe\x00\xc3"

        with self.assertRaises(ProtocolViolation) as caught:
            decode_frame(frame)

        self.assertEqual(caught.exception.reason, "invalid_utf8")

    def test_rejects_malformed_json(self) -> None:
        payload = b'{"type":'
        frame = struct.pack(">I", len(payload)) + payload

        with self.assertRaises(ProtocolViolation) as caught:
            decode_frame(frame)

        self.assertEqual(caught.exception.reason, "malformed_json")

    def test_rejects_duplicate_keys(self) -> None:
        payload = b'{"type":"hello","type":"again"}'
        frame = struct.pack(">I", len(payload)) + payload

        with self.assertRaises(ProtocolViolation) as caught:
            decode_frame(frame)

        self.assertEqual(caught.exception.reason, "duplicate_key")

    def test_rejects_non_finite_number_literals(self) -> None:
        for payload in (b'{"n":NaN}', b'{"n":Infinity}', b'{"n":-Infinity}'):
            with self.subTest(payload=payload):
                frame = struct.pack(">I", len(payload)) + payload

                with self.assertRaises(ProtocolViolation) as caught:
                    decode_frame(frame)

                self.assertEqual(caught.exception.reason, "non_finite_number")

    def test_rejects_numbers_that_overflow_to_infinity(self) -> None:
        payload = b'{"n":1e400}'
        frame = struct.pack(">I", len(payload)) + payload

        with self.assertRaises(ProtocolViolation) as caught:
            decode_frame(frame)

        self.assertEqual(caught.exception.reason, "non_finite_number")

    def test_rejects_non_object_messages(self) -> None:
        for payload in (b"[1,2]", b'"hello"', b"7", b"null"):
            with self.subTest(payload=payload):
                frame = struct.pack(">I", len(payload)) + payload

                with self.assertRaises(ProtocolViolation) as caught:
                    decode_frame(frame)

                self.assertEqual(caught.exception.reason, "not_an_object")

    def test_rejects_incomplete_or_misaligned_frame_as_malformed_frame(self) -> None:
        cases = {
            "short prefix": b"\x00\x00\x00",
            "short payload": struct.pack(">I", 3) + b"{}",
            "trailing bytes": struct.pack(">I", 2) + b"{}x",
        }

        for label, frame in cases.items():
            with self.subTest(case=label):
                with self.assertRaises(ProtocolViolation) as caught:
                    decode_frame(frame)

                self.assertEqual(caught.exception.reason, "malformed_frame")
                self.assertEqual(
                    caught.exception.to_protocol_error().code, PROTOCOL_VIOLATION
                )

    def test_rejects_oversized_frame_declaration_without_reading_body(self) -> None:
        too_long = MAX_FRAME_BYTES + 1
        frame = struct.pack(">I", too_long)

        with self.assertRaises(ProtocolViolation) as caught:
            decode_frame(frame)

        self.assertEqual(caught.exception.reason, "frame_too_large")

    def test_streaming_decoder_reassembles_partial_and_multiple_frames(self) -> None:
        decoder = FrameDecoder()
        first = encode_frame({"n": 1})
        second = encode_frame({"n": 2})

        self.assertEqual(decoder.feed(first[:3]), [])
        self.assertEqual(decoder.feed(first[3:] + second[:7]), [{"n": 1}])
        self.assertEqual(decoder.feed(second[7:]), [{"n": 2}])
        third = encode_frame({"n": 3})
        self.assertEqual(decoder.feed(third[:5]), [])
        self.assertEqual(decoder.feed(third[5:] + second[:2]), [{"n": 3}])

    def test_decoder_closes_after_a_violation(self) -> None:
        decoder = FrameDecoder()

        with self.assertRaises(ProtocolViolation):
            decoder.feed(struct.pack(">I", MAX_FRAME_BYTES + 1))

        with self.assertRaises(ProtocolViolation) as caught:
            decoder.feed(encode_frame({"n": 1}))

        self.assertEqual(caught.exception.reason, "frame_too_large")

    def test_violation_becomes_typed_protocol_error_frame(self) -> None:
        violation = ProtocolViolation("invalid_utf8", "payload is not valid UTF-8")

        error = violation.to_protocol_error()
        self.assertEqual(error.code, PROTOCOL_VIOLATION)
        self.assertIn("invalid_utf8", error.detail)

        frame = encode_frame(error.to_message())
        message = decode_frame(frame)
        self.assertEqual(message["type"], "error")
        self.assertEqual(
            cast("dict[str, object]", message["error"])["code"], PROTOCOL_VIOLATION
        )


if __name__ == "__main__":
    unittest.main()
