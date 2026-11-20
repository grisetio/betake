from __future__ import annotations

import json
import math
import os
import random
import struct
import unittest
from collections.abc import Sequence
from pathlib import Path

from betake.protocol import (
    MAX_FRAME_BYTES,
    FrameDecoder,
    ProtocolViolation,
    decode_frame,
    encode_frame,
)

VECTORS_PATH = (
    Path(__file__).resolve().parents[1] / "fixtures" / "protocol" / "frame-codec.json"
)
WRITE_VARIABLE = "BETAKE_WRITE_FRAME_VECTORS"
DEEP_NESTING = 1000
INTEGER_DIGIT_LIMIT = 4300
FLOAT_SEED = 20261120
SEEDED_FLOATS_PER_KIND = 1000
FLOAT_KEY = b'{"a":'


def framed(payload: bytes) -> bytes:
    return struct.pack(">I", len(payload)) + payload


def nested(depth: int) -> bytes:
    arrays = depth - 1
    return b'{"a":' + b"[" * arrays + b"]" * arrays + b"}"


DECODED_PAYLOADS: tuple[tuple[str, bytes], ...] = (
    ("empty-object", b"{}"),
    ("whitespace-around-tokens", b' \t\n\r{ "a" : [ 1 , 2 ] }\r\n'),
    ("key-order", b'{"z":1,"a":2,"m":{"y":null,"b":true,"c":false}}'),
    ("empty-containers", b'{"a":[],"b":{},"c":""}'),
    ("escapes", b'{"a":"\\"\\\\\\/\\b\\f\\n\\r\\t\\u0000\\u001f\\u007f"}'),
    ("uppercase-hex-escape", b'{"a":"\\u00E9\\u00e9"}'),
    ("non-ascii-literals", '{"a":"é😀中","é":1}'.encode()),
    ("delete-literal", b'{"a":"\x7f"}'),
    ("surrogate-pair-escape", b'{"a":"\\ud83d\\ude00"}'),
    ("lone-high-surrogate", b'{"a":"\\ud83d"}'),
    ("lone-low-surrogate", b'{"a":"\\ude00x"}'),
    ("reversed-surrogate-pair", b'{"a":"\\ude00\\ud83d"}'),
    ("high-surrogate-then-letter-escape", b'{"a":"\\ud83d\\u0041"}'),
    ("surrogate-pair-escape-key", b'{"\\ud83d\\ude00":1}'),
    ("integers", b'{"a":0,"b":-0,"c":-42,"d":123456789012345678901234567890}'),
    ("integer-at-digit-limit", b'{"a":' + b"9" * INTEGER_DIGIT_LIMIT + b"}"),
    (
        "negative-integer-at-digit-limit",
        b'{"a":-' + b"9" * INTEGER_DIGIT_LIMIT + b"}",
    ),
    ("fixed-floats", b'{"a":1.0,"b":0.1,"c":-0.0,"d":0.0001,"e":123456789.123}'),
    ("exponent-forms", b'{"a":1E2,"b":1e+2,"c":1e-2,"d":-1.5E-3}'),
    ("float-fixed-upper-bound", b'{"a":1e15,"b":9999999999999998.0}'),
    ("float-exponent-from-sixteen", b'{"a":1e16,"b":1e21,"c":1e22,"d":1.5e300}'),
    ("float-exponent-below-four", b'{"a":1e-5,"b":2.5e-05,"c":1.2345e-7}'),
    (
        "float-extremes",
        b'{"a":1.7976931348623157e308,"b":5e-324,"c":2.2250738585072014e-308}',
    ),
    ("float-underflow", b'{"a":1e-400,"b":-1e-400}'),
    ("float-shortest-digits", b'{"a":0.30000000000000004,"b":12345678901234567890.0}'),
    (
        "float-rounding",
        b'{"a":1.00000000000000011102230246251565404236316680908203125}',
    ),
    (
        "float-halfway-keeps-even-digit",
        (
            b'{"a":1.00000762939453125,"b":1.0000076293945312,"c":1.0000076293945313,'
            b'"d":-0.070743560791015625,"e":1000000000000000.25,"f":999999999999998.25,'
            b'"g":2.98023223876953125e-8}'
        ),
    ),
    (
        "float-halfway-rounds-odd-digit-up",
        b'{"a":0.88878631591796875,"b":64.956390380859375,"c":1.78813934326171875e-7}',
    ),
    ("float-halfway-even-digit-does-not-round-trip", b'{"a":5.9604644775390625e-8}'),
    (
        "float-subnormals",
        (
            b'{"a":1e-323,"b":-1.5e-323,"c":2.225073858507201e-308,'
            b'"d":4.9406564584124654e-320,"e":2.4703282292062328e-324}'
        ),
    ),
    (
        "float-exponent-switch-neighbours",
        (
            b'{"a":9999999999999999.0,"b":10000000000000002.0,"c":-1e16,'
            b'"d":0.00010000000000000002,"e":0.0000999999999999999912,"f":-0.0001}'
        ),
    ),
    ("deep-nesting", nested(DEEP_NESTING)),
    ("duplicate-key-in-sibling-objects", b'{"a":{"k":1},"b":{"k":2}}'),
    ("invalid-utf8", b"\xfe"),
    ("overlong-utf8", b'{"a":"\xc0\x80"}'),
    ("utf8-encoded-surrogate", b'{"a":"\xed\xa0\x80"}'),
    ("truncated-utf8", b'{"a":"\xe4\xb8"}'),
    ("byte-order-mark", b"\xef\xbb\xbf{}"),
    ("empty-payload", b""),
    ("whitespace-only", b" \n"),
    ("vertical-tab-is-not-whitespace", b"\x0b{}"),
    ("trailing-data", b"{}x"),
    ("two-values", b"{} {}"),
    ("not-an-object-array", b"[1,2]"),
    ("not-an-object-string", b'"a"'),
    ("not-an-object-number", b"1"),
    ("not-an-object-null", b"null"),
    ("nan", b'{"a":NaN}'),
    ("infinity", b'{"a":Infinity}'),
    ("negative-infinity", b'{"a":-Infinity}'),
    ("negative-nan", b'{"a":-NaN}'),
    ("float-overflow", b'{"a":1e400}'),
    ("negative-float-overflow", b'{"a":-1e400}'),
    ("non-finite-top-level", b"NaN"),
    ("duplicate-key", b'{"a":1,"a":2}'),
    ("escaped-duplicate-key", b'{"\\u0061":1,"a":2}'),
    ("nested-duplicate-key", b'{"o":{"a":1,"a":2}}'),
    ("duplicate-key-before-syntax-error", b'{"a":1,"a":2,'),
    ("duplicate-key-before-non-finite", b'{"a":1,"a":NaN}'),
    ("nested-duplicate-before-syntax-error", b'{"o":{"a":1,"a":2},'),
    ("integer-over-digit-limit", b'{"a":' + b"9" * (INTEGER_DIGIT_LIMIT + 1) + b"}"),
    (
        "negative-integer-over-digit-limit",
        b'{"a":-' + b"9" * (INTEGER_DIGIT_LIMIT + 1) + b"}",
    ),
    ("leading-zero", b'{"a":01}'),
    ("lone-minus", b'{"a":-}'),
    ("leading-plus", b'{"a":+1}'),
    ("leading-point", b'{"a":.5}'),
    ("trailing-point", b'{"a":1.}'),
    ("empty-exponent", b'{"a":1e}'),
    ("single-quotes", b"{'a':1}"),
    ("unquoted-key", b"{a:1}"),
    ("object-trailing-comma", b'{"a":1,}'),
    ("array-trailing-comma", b'{"a":[1,]}'),
    ("missing-colon", b'{"a" 1}'),
    ("unterminated-string", b'{"a":"b}'),
    ("unterminated-object", b'{"a":1'),
    ("control-character-in-string", b'{"a":"\t"}'),
    ("invalid-escape", b'{"a":"\\x41"}'),
    ("short-unicode-escape", b'{"a":"\\u12"}'),
    ("non-hex-unicode-escape", b'{"a":"\\u12g4"}'),
    ("misspelled-literal", b'{"a":tru}'),
    ("capitalised-literal", b'{"a":True}'),
)

RAW_FRAMES: tuple[tuple[str, bytes], ...] = (
    ("empty-frame", b""),
    ("incomplete-prefix", b"\x00\x00\x00"),
    ("payload-too-short", b"\x00\x00\x00\x03{}"),
    ("trailing-bytes", b"\x00\x00\x00\x02{}x"),
    ("oversized-length", struct.pack(">I", MAX_FRAME_BYTES + 1)),
    ("oversized-length-with-payload", struct.pack(">I", MAX_FRAME_BYTES + 1) + b"{}"),
)

FIRST = framed(b'{"n":1}')
SECOND = framed(b'{"n":2.50}')
BAD_JSON = framed(b'{"n":')

STREAMS: tuple[tuple[str, int, tuple[bytes, ...]], ...] = (
    ("two-frames-in-one-chunk", MAX_FRAME_BYTES, (FIRST + SECOND,)),
    ("byte-by-byte", MAX_FRAME_BYTES, tuple(bytes([b]) for b in FIRST)),
    ("prefix-split", MAX_FRAME_BYTES, (FIRST[:2], FIRST[2:6], FIRST[6:] + SECOND)),
    ("empty-chunks", MAX_FRAME_BYTES, (b"", FIRST, b"")),
    ("frame-at-limit", 2, (framed(b"{}"),)),
    ("frame-over-limit-is-sticky", 2, (framed(b"{ }"), FIRST)),
    ("over-limit-before-payload-arrives", 6, (FIRST[:4], FIRST[4:])),
    ("violation-drops-earlier-messages", MAX_FRAME_BYTES, (FIRST + BAD_JSON, FIRST)),
    ("empty-payload", MAX_FRAME_BYTES, (framed(b""),)),
    ("not-an-object-is-sticky", MAX_FRAME_BYTES, (framed(b"[]"), b"", FIRST)),
)


def seeded_floats() -> list[float]:
    rng = random.Random(FLOAT_SEED)
    floats: list[float] = []
    while len(floats) < SEEDED_FLOATS_PER_KIND:
        drawn = struct.unpack(">d", rng.getrandbits(64).to_bytes(8))[0]
        if math.isfinite(drawn):
            floats.append(drawn)
    floats.extend(
        rng.getrandbits(50) / 2 ** rng.randint(1, 20)
        for _ in range(SEEDED_FLOATS_PER_KIND)
    )
    return floats


def float_text(value: float) -> str:
    payload = encode_frame({"a": value})[len(framed(b"")) :]
    return payload.removeprefix(FLOAT_KEY).removesuffix(b"}").decode()


def float_frame(text: str) -> bytes:
    return framed(FLOAT_KEY + text.encode() + b"}")


def decoded(frame: bytes) -> dict[str, str]:
    try:
        return {"encoded_hex": encode_frame(decode_frame(frame)).hex()}
    except ProtocolViolation as violation:
        return {"violation": violation.reason}


def fed(limit: int, chunks: Sequence[bytes]) -> list[dict[str, object]]:
    decoder = FrameDecoder(limit)
    feeds: list[dict[str, object]] = []
    for chunk in chunks:
        try:
            messages = decoder.feed(chunk)
        except ProtocolViolation as violation:
            feeds.append({"violation": violation.reason})
        else:
            feeds.append(
                {"messages_hex": [encode_frame(message).hex() for message in messages]}
            )
    return feeds


def vectors() -> dict[str, object]:
    frames = [
        *((name, framed(payload)) for name, payload in DECODED_PAYLOADS),
        *RAW_FRAMES,
    ]
    return {
        "frame_limit_bytes": MAX_FRAME_BYTES,
        "decode": [
            {"name": name, "frame_hex": frame.hex(), **decoded(frame)}
            for name, frame in frames
        ],
        "stream": [
            {
                "name": name,
                "frame_limit_bytes": limit,
                "chunks_hex": [chunk.hex() for chunk in chunks],
                "feeds": fed(limit, chunks),
            }
            for name, limit, chunks in STREAMS
        ],
        "float_repr": [float_text(value) for value in seeded_floats()],
    }


def rendered() -> str:
    return json.dumps(vectors(), indent=2) + "\n"


class FrameCodecVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_the_python_codec_produces(self) -> None:
        if os.environ.get(WRITE_VARIABLE) == "1":
            VECTORS_PATH.write_text(rendered(), encoding="utf-8")
        self.assertEqual(
            rendered(),
            VECTORS_PATH.read_text(encoding="utf-8"),
            f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
            "unittest tests.test_frame_codec_vectors",
        )

    def test_names_are_unique(self) -> None:
        recorded = vectors()
        for section in ("decode", "stream"):
            entries = recorded[section]
            assert isinstance(entries, list)
            names = [entry["name"] for entry in entries]
            with self.subTest(section=section):
                self.assertEqual(len(names), len(set(names)))

    def test_each_float_text_survives_decoding_and_encoding(self) -> None:
        recorded = vectors()["float_repr"]
        assert isinstance(recorded, list)
        for text in recorded:
            with self.subTest(text=text):
                frame = float_frame(text)
                self.assertEqual(frame, encode_frame(decode_frame(frame)))

    def test_every_violation_reason_is_covered(self) -> None:
        recorded = vectors()["decode"]
        assert isinstance(recorded, list)
        self.assertEqual(
            {
                "frame_too_large",
                "malformed_frame",
                "invalid_utf8",
                "malformed_json",
                "duplicate_key",
                "non_finite_number",
                "not_an_object",
            },
            {entry["violation"] for entry in recorded if "violation" in entry},
        )


if __name__ == "__main__":
    unittest.main()
