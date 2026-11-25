from __future__ import annotations

import asyncio
import base64
import json
import re
import socket
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Final, cast

from betake.adapter import AdapterCodec
from betake.adapter.schema import Ref
from betake.device_identity import SCREEN_HEIGHT, SCREEN_WIDTH
from betake.downloads import DOWNLOAD_MAX_BYTES
from betake.driver import STREAM_FRAME_QUALITY, HistoryDirection
from betake.encoded_stream import encoded_message
from betake.firefox_channel import (
    FRAME_HEADER,
    MAX_FRAME_BYTES,
    NAVIGATION_STATUS_PREFIXES,
    NAVIGATION_STATUS_REASONS,
    PROTOCOL_NAME,
    SUPPORTED_VERSIONS,
    BinaryFrame,
    ChannelClosedError,
    ChannelProtocolError,
    FirefoxChannel,
    Frame,
    FrameDecoder,
    FrameKind,
    MessageFrame,
    channel_lost,
    decode_body,
    driver_error,
    encode_binary,
    encode_message,
    navigation_reason,
    read_frame,
)
from betake.firefox_data import MEDIA_WAIT_MS, data_watch_request
from betake.firefox_driver import REQUEST_TIMEOUT_SECONDS, FirefoxDriver
from betake.firefox_handoff import (
    COMPOSITOR_SOURCE,
    SNAPSHOT_SOURCE,
    STREAM_FRAMES_PER_SECOND,
    STREAM_SNAPSHOT_SPACING,
    frame_of,
)
from betake.firefox_page import FirefoxTarget
from betake.firefox_signals import cookie_request
from betake.launch_failures import LaunchCheckError
from betake.output_bounds import HARD_OUTPUT_BYTES

REPOSITORY_ROOT: Final = Path(__file__).resolve().parents[1]
FIXTURE_ROOT: Final = REPOSITORY_ROOT / "fixtures" / "firefox" / "wire"
EXTENSION_ROOT: Final = REPOSITORY_ROOT / "src" / "betake" / "firefox_experiment"
REGENERATE: Final = "devenv shell -- uv run python -m tests.firefox_wire_vectors"
CODEC: Final = AdapterCodec()
LONE_SURROGATE: Final = re.compile("[\ud800-\udfff]")
SURROGATE_DIVERGENCE: Final = (
    "Python keeps a lone surrogate; the Rust decoder writes U+FFFD, as the adapter "
    "protocol requires of its sender"
)
NON_FINITE_DIVERGENCE: Final = (
    "Python reads a number JSON.stringify never writes; the Rust decoder refuses it"
)
INTEGER_DIGIT_LIMIT: Final = 4300
PARSED_NESTING: Final = 5_000
ESCAPING_NESTING: Final = 100_000
HANDSHAKE_SECONDS: Final = 5.0
SENTINEL: Final[Mapping[str, object]] = {
    "type": "response",
    "id": 1,
    "result": {"sentinel": True},
}
TAB: Final = "t1"
FRAME: Final = 4294967301
DEADLINE: Final = 1795000000123.25
TARGET: Final = FirefoxTarget(FRAME, "document-7", "element-3")
TOP_TARGET: Final = FirefoxTarget(0, "document-1", "element-9")

COMMAND_TABLE: Final = re.compile(
    r"^(?P<indent> *)(?:const commandsFor = |function commandsFor\(|function commands\()"
)
COMMAND_NAME: Final = re.compile(r"(?:async )?([a-z_][a-z0-9_]*)\s*[(:]")
EVENT_NAME: Final = re.compile(r'\bname: "([a-z_]+)"')
RAISED_CLASSES: Final = re.compile(r"new DriverError\(([^,)]*)", re.DOTALL)
DESCRIBED_CLASS: Final = re.compile(r'\bclass: "([a-z_]+)"')
QUOTED: Final = re.compile(r'"([a-z_]+)"')


def _indent(line: str) -> int:
    return len(line) - len(line.lstrip(" "))


def _table_commands(lines: Sequence[str], start: int, indent: int) -> list[str]:
    names: list[str] = []
    for line in lines[start:]:
        if not line.strip():
            continue
        if _indent(line) < indent:
            break
        named = COMMAND_NAME.match(line.strip())
        if _indent(line) == indent and named is not None:
            names.append(named.group(1))
    return names


def _file_commands(lines: Sequence[str]) -> list[str]:
    names: list[str] = []
    for number, line in enumerate(lines):
        table = COMMAND_TABLE.match(line)
        if table is None:
            continue
        indent = len(table.group("indent"))
        if line.rstrip().endswith("({"):
            names.extend(_table_commands(lines, number + 1, indent + 2))
            continue
        opening = " " * (indent + 2) + "return {"
        for offset, later in enumerate(lines[number + 1 :], start=number + 1):
            if later.strip() and _indent(later) <= indent:
                break
            if later.rstrip() == opening:
                names.extend(_table_commands(lines, offset + 1, indent + 4))
                break
    return names


def extension_sources() -> dict[str, str]:
    return {
        path.name: path.read_text(encoding="utf-8")
        for path in sorted(EXTENSION_ROOT.glob("*.js"))
    }


def extension_commands() -> list[str]:
    return sorted(
        name
        for source in extension_sources().values()
        for name in _file_commands(source.splitlines())
    )


def extension_events() -> list[str]:
    return sorted(
        {
            name
            for source in extension_sources().values()
            for name in EVENT_NAME.findall(source)
        }
    )


def extension_error_classes() -> list[str]:
    classes: set[str] = set()
    for source in extension_sources().values():
        classes.update(DESCRIBED_CLASS.findall(source))
        for raised in RAISED_CLASSES.findall(source):
            classes.update(QUOTED.findall(raised))
    return sorted(classes)


def replaced(value: object) -> object:
    if isinstance(value, str):
        return LONE_SURROGATE.sub("�", value)
    if isinstance(value, list):
        return [replaced(item) for item in cast("list[object]", value)]
    if isinstance(value, Mapping):
        return {
            replaced(key): replaced(item)
            for key, item in cast("Mapping[object, object]", value).items()
        }
    return value


def adapter_error(error: BaseException) -> object:
    return CODEC.encode_value(Ref("AdapterError"), error, [])


def frame_value(frame: Frame) -> dict[str, object]:
    if isinstance(frame, MessageFrame):
        return {"message": replaced(frame.message)}
    return {"header": replaced(frame.header), "payload_hex": frame.payload.hex()}


def framed(kind: int, body: bytes) -> bytes:
    return FRAME_HEADER.pack(len(body), kind) + body


def nested(depth: int) -> bytes:
    return b'{"a":' + b"[" * depth + b"]" * depth + b"}"


ENCODED_MESSAGES: Final[tuple[tuple[str, Mapping[str, object]], ...]] = (
    ("empty-object", {}),
    ("welcome", {"type": "welcome", "version": 1}),
    (
        "request",
        {"type": "request", "id": 1, "method": "ping", "params": {}},
    ),
    (
        "text-outside-ascii",
        {"a": 'é😀中 "quoted" back\\slash', "é": "  \x7f"},
    ),
    ("control-characters", {"a": "\x00\x01\x08\t\n\x0b\x0c\r\x1f"}),
    (
        "numbers",
        {
            "a": 0,
            "b": -42,
            "c": 9007199254740993,
            "d": 0.1,
            "e": 30.0,
            "f": -0.0,
            "g": 1e21,
            "h": 1.5e-7,
            "i": 1795000000123.25,
        },
    ),
    ("literals-and-containers", {"a": None, "b": True, "c": False, "d": [], "e": {}}),
    ("nested", {"a": [{"b": [1, [2, {"c": "d"}]]}]}),
)

ENCODED_BINARIES: Final[tuple[tuple[str, Mapping[str, object], bytes], ...]] = (
    ("jpeg-frame", {"type": "frame", "stream": 1, "width": 10, "height": 20}, b"\xff"),
    ("empty-payload", {"type": "frame"}, b""),
    ("empty-header", {}, b"\x00\xffpixels"),
)

MESSAGE_BODIES: Final[tuple[tuple[str, bytes], ...]] = (
    ("empty-object", b"{}"),
    ("whitespace-around-tokens", b' \t\n\r{ "a" : [ 1 , 2 ] }\r\n'),
    ("key-order", b'{"z":1,"a":2,"m":{"y":null,"b":true,"c":false}}'),
    ("empty-containers", b'{"a":[],"b":{},"c":""}'),
    ("escapes", b'{"a":"\\"\\\\\\/\\b\\f\\n\\r\\t\\u0000\\u001f\\u007f"}'),
    ("uppercase-hex-escape", b'{"a":"\\u00E9\\u00e9"}'),
    ("non-ascii-literals", '{"a":"é😀中","é":1}'.encode()),
    ("delete-literal", b'{"a":"\x7f"}'),
    ("surrogate-pair-escape", b'{"a":"\\ud83d\\ude00"}'),
    ("surrogate-pair-escape-key", b'{"\\ud83d\\ude00":1}'),
    ("lone-high-surrogate", b'{"a":"\\ud83d"}'),
    ("lone-low-surrogate", b'{"a":"\\ude00x"}'),
    ("reversed-surrogate-pair", b'{"a":"\\ude00\\ud83d"}'),
    ("high-surrogate-then-letter-escape", b'{"a":"\\ud83d\\u0041"}'),
    ("high-surrogate-then-pair", b'{"a":"\\ud83d\\ud83d\\ude00"}'),
    ("lone-surrogate-key", b'{"\\udc00":1}'),
    ("integers", b'{"a":0,"b":-0,"c":-42,"d":123456789012345678901234567890}'),
    ("integer-bounds", b'{"a":9223372036854775807,"b":-9223372036854775808}'),
    (
        "integer-past-64-bits",
        b'{"a":9223372036854775808,"b":18446744073709551616,"c":-9223372036854775809}',
    ),
    ("fixed-floats", b'{"a":1.0,"b":0.1,"c":-0.0,"d":0.0001,"e":123456789.123}'),
    ("exponent-forms", b'{"a":1E2,"b":1e+2,"c":1e-2,"d":-1.5E-3}'),
    ("float-extremes", b'{"a":1.7976931348623157e308,"b":5e-324}'),
    ("float-underflow", b'{"a":1e-400,"b":-1e-400}'),
    ("duplicate-key", b'{"a":1,"b":2,"a":3}'),
    ("escaped-duplicate-key", b'{"\\u0061":1,"a":2}'),
    ("nested-duplicate-key", b'{"o":{"a":1,"a":{"a":2,"a":3}}}'),
    ("nan", b'{"a":NaN}'),
    ("infinity", b'{"a":Infinity}'),
    ("negative-infinity", b'{"a":-Infinity}'),
    ("float-overflow", b'{"a":1e400}'),
    ("negative-float-overflow", b'{"a":-1e400}'),
    ("negative-nan", b'{"a":-NaN}'),
    ("invalid-utf8", b"\xfe"),
    ("overlong-utf8", b'{"a":"\xc0\x80"}'),
    ("utf8-encoded-surrogate", b'{"a":"\xed\xa0\x80"}'),
    ("truncated-utf8", b'{"a":"\xe4\xb8"}'),
    ("byte-order-mark", b"\xef\xbb\xbf{}"),
    ("empty-body", b""),
    ("whitespace-only", b" \n"),
    ("vertical-tab-is-not-whitespace", b"\x0b{}"),
    ("trailing-data", b"{}x"),
    ("two-values", b"{} {}"),
    ("not-an-object-array", b"[1]"),
    ("not-an-object-string", b'"a"'),
    ("not-an-object-number", b"1"),
    ("not-an-object-null", b"null"),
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
    ("array-leading-comma", b'{"a":[,1]}'),
    ("missing-colon", b'{"a" 1}'),
    ("missing-comma", b'{"a":1 "b":2}'),
    ("unterminated-string", b'{"a":"b}'),
    ("unterminated-object", b'{"a":1'),
    ("unterminated-array", b'{"a":[1'),
    ("mismatched-brackets", b'{"a":[1}}'),
    ("control-character-in-string", b'{"a":"\t"}'),
    ("invalid-escape", b'{"a":"\\x41"}'),
    ("short-unicode-escape", b'{"a":"\\u12"}'),
    ("non-hex-unicode-escape", b'{"a":"\\u12g4"}'),
    ("misspelled-literal", b'{"a":tru}'),
    ("capitalised-literal", b'{"a":True}'),
)

REFUSED_FOR_RUST: Final[Mapping[str, str]] = {
    "nan": NON_FINITE_DIVERGENCE,
    "infinity": NON_FINITE_DIVERGENCE,
    "negative-infinity": NON_FINITE_DIVERGENCE,
    "float-overflow": NON_FINITE_DIVERGENCE,
    "negative-float-overflow": NON_FINITE_DIVERGENCE,
}

BINARY_HEAD: Final = b'{"type":"frame","stream":1}'
RAW_BODIES: Final[tuple[tuple[str, int, bytes], ...]] = (
    (
        "binary",
        FrameKind.BINARY,
        len(BINARY_HEAD).to_bytes(4) + BINARY_HEAD + b"\x00\xffpixels",
    ),
    (
        "binary-without-payload",
        FrameKind.BINARY,
        len(BINARY_HEAD).to_bytes(4) + BINARY_HEAD,
    ),
    ("binary-empty-object-header", FrameKind.BINARY, b"\x00\x00\x00\x02{}\x01"),
    ("binary-shorter-than-its-length", FrameKind.BINARY, b"\x00\x00"),
    ("binary-empty", FrameKind.BINARY, b""),
    ("binary-header-overruns", FrameKind.BINARY, b"\x00\x00\x00\x09{}"),
    ("binary-header-of-no-bytes", FrameKind.BINARY, b"\x00\x00\x00\x00\x01"),
    ("binary-header-not-an-object", FrameKind.BINARY, b"\x00\x00\x00\x03[1]\x01"),
    ("binary-header-not-json", FrameKind.BINARY, b"\x00\x00\x00\x02{x\x01"),
    ("unknown-kind", 9, b"{}"),
    ("kind-zero", 0, b"{}"),
)

FIRST: Final = encode_message({"type": "event", "name": "tab_closed", "tab": "t1"})
SECOND: Final = encode_binary({"type": "frame", "tab": "t1"}, b"\x00\xffpixels")
THIRD: Final = encode_message({"type": "response", "id": 1, "result": "é"})
OVERSIZED: Final = FRAME_HEADER.pack(MAX_FRAME_BYTES + 1, FrameKind.MESSAGE)
AT_LIMIT: Final = FRAME_HEADER.pack(MAX_FRAME_BYTES, FrameKind.MESSAGE)
STREAMS: Final[tuple[tuple[str, tuple[bytes, ...]], ...]] = (
    ("three-frames-in-one-chunk", (FIRST + SECOND + THIRD,)),
    ("byte-by-byte", tuple(bytes([byte]) for byte in FIRST + SECOND + THIRD)),
    ("header-split", (FIRST[:2], FIRST[2:5], FIRST[5:] + SECOND[:7], SECOND[7:])),
    ("empty-chunks", (b"", FIRST, b"", b"")),
    ("empty-body", (framed(FrameKind.MESSAGE, b"{}"),)),
    ("nothing", ()),
    ("closed-inside-a-header", (FIRST[:3],)),
    ("closed-inside-a-body", (FIRST + SECOND[:-1],)),
    ("header-at-the-limit-waits-for-its-body", (AT_LIMIT,)),
    ("oversized-before-its-body-arrives", (OVERSIZED,)),
    ("oversized-binary", (FRAME_HEADER.pack(MAX_FRAME_BYTES + 1, FrameKind.BINARY),)),
    ("frames-before-an-oversized-one-are-read", (FIRST + OVERSIZED + THIRD,)),
    (
        "frames-before-a-malformed-one-are-read",
        (FIRST + SECOND, framed(FrameKind.MESSAGE, b"[1]") + THIRD),
    ),
    ("unknown-kind", (FIRST + framed(9, b"{}"),)),
    ("zero-length-message", (framed(FrameKind.MESSAGE, b""),)),
)


def _decoded(name: str, kind: int, body: bytes) -> dict[str, object]:
    entry: dict[str, object] = {"name": name, "kind": kind, "body_hex": body.hex()}
    try:
        frame = decode_body(kind, body)
    except ChannelProtocolError as error:
        return {**entry, "refused": str(error)}
    if name in REFUSED_FOR_RUST:
        return {
            **entry,
            "refused": "a frame is not a JSON object",
            "python": "accepted",
            "divergence": REFUSED_FOR_RUST[name],
        }
    kept = (
        frame.message if isinstance(frame, MessageFrame) else frame.header
    ) != replaced(frame.message if isinstance(frame, MessageFrame) else frame.header)
    return {
        **entry,
        **frame_value(frame),
        **({"divergence": SURROGATE_DIVERGENCE} if kept else {}),
    }


def _nesting(depth: int) -> dict[str, object]:
    try:
        decode_body(FrameKind.MESSAGE, nested(depth))
    except RecursionError:
        python = "RecursionError"
    else:
        python = "accepted"
    return {"depth": depth, "outcome": "accepted", "python": python}


async def _stream(name: str, chunks: Sequence[bytes]) -> dict[str, object]:
    reader = asyncio.StreamReader()
    for chunk in chunks:
        reader.feed_data(chunk)
    reader.feed_eof()
    frames: list[dict[str, object]] = []
    end: object
    while True:
        try:
            frames.append(frame_value(await read_frame(reader)))
        except ChannelClosedError:
            end = "closed"
            break
        except ChannelProtocolError as error:
            end = {"refused": str(error)}
            break
    entry: dict[str, object] = {
        "name": name,
        "chunks_hex": [chunk.hex() for chunk in chunks],
        "frames": frames,
        "end": end,
    }
    if end == "closed":
        decoder = FrameDecoder()
        entry["feeds"] = [
            [frame_value(frame) for frame in decoder.feed(chunk)] for chunk in chunks
        ]
    return entry


async def frame_vectors() -> dict[str, object]:
    return {
        "frame_limit_bytes": MAX_FRAME_BYTES,
        "integer_digit_limit": INTEGER_DIGIT_LIMIT,
        "encode": [
            {
                "name": name,
                "kind": "message",
                "message": message,
                "frame_hex": encode_message(message).hex(),
            }
            for name, message in ENCODED_MESSAGES
        ]
        + [
            {
                "name": name,
                "kind": "binary",
                "header": header,
                "payload_hex": payload.hex(),
                "frame_hex": encode_binary(header, payload).hex(),
            }
            for name, header, payload in ENCODED_BINARIES
        ],
        "decode": [
            _decoded(name, FrameKind.MESSAGE, body) for name, body in MESSAGE_BODIES
        ]
        + [_decoded(name, kind, body) for name, kind, body in RAW_BODIES],
        "integer_digits": [
            {
                "digits": digits,
                **{
                    key: value
                    for key, value in _decoded(
                        "", FrameKind.MESSAGE, b'{"a":' + b"9" * digits + b"}"
                    ).items()
                    if key == "refused"
                },
            }
            for digits in (INTEGER_DIGIT_LIMIT, INTEGER_DIGIT_LIMIT + 1)
        ],
        "nesting": [_nesting(PARSED_NESTING), _nesting(ESCAPING_NESTING)],
        "streams": [await _stream(name, chunks) for name, chunks in STREAMS],
    }


HELLO: Final[Mapping[str, object]] = {
    "type": "hello",
    "protocol": PROTOCOL_NAME,
    "versions": [1],
}
HANDSHAKES: Final[tuple[tuple[str, bytes, bool], ...]] = (
    ("hello", encode_message(HELLO), False),
    (
        "highest-common-version",
        encode_message({**HELLO, "versions": [7, 1, True]}),
        False,
    ),
    (
        "extra-fields",
        encode_message({**HELLO, "build": "x", "versions": [1, 1]}),
        False,
    ),
    ("no-common-version", encode_message({**HELLO, "versions": [2, True]}), False),
    ("only-a-boolean-version", encode_message({**HELLO, "versions": [True]}), False),
    ("a-float-version", encode_message({**HELLO, "versions": [1.0]}), False),
    ("a-string-version", encode_message({**HELLO, "versions": ["1"]}), False),
    ("no-versions-offered", encode_message({**HELLO, "versions": []}), False),
    ("foreign-protocol", encode_message({**HELLO, "protocol": "juggler"}), False),
    ("not-a-hello", encode_message({**HELLO, "type": "welcome"}), False),
    ("versions-not-a-list", encode_message({**HELLO, "versions": 1}), False),
    (
        "versions-missing",
        encode_message({"type": "hello", "protocol": PROTOCOL_NAME}),
        False,
    ),
    ("empty-object", encode_message({}), False),
    ("hello-in-a-binary-frame", encode_binary(HELLO, b""), False),
    ("not-an-object", framed(FrameKind.MESSAGE, b"[1]"), False),
    ("not-json", framed(FrameKind.MESSAGE, b"\xff"), False),
    ("unknown-kind", framed(9, b"{}"), False),
    ("oversized", OVERSIZED, False),
    ("closed-before-a-frame", b"", True),
    ("closed-inside-the-hello", encode_message(HELLO)[:-1], True),
)


async def _handshake(name: str, received: bytes, closes: bool) -> dict[str, object]:
    broker, browser = socket.socketpair()
    reader, writer = await asyncio.open_connection(sock=browser)
    try:
        writer.write(received)
        if closes:
            writer.write_eof()
        outcome: dict[str, object]
        try:
            channel = await asyncio.wait_for(
                FirefoxChannel.handshake(broker), HANDSHAKE_SECONDS
            )
        except LaunchCheckError as error:
            outcome = {"version": None, "failure": adapter_error(error)}
        else:
            outcome = {"version": channel.version, "failure": None}
            await channel.close()
        reply = await asyncio.wait_for(reader.read(), HANDSHAKE_SECONDS)
    finally:
        writer.close()
    return {
        "name": name,
        "received_hex": received.hex(),
        "closes": closes,
        "reply_hex": reply.hex() if reply else None,
        **outcome,
    }


async def handshake_vectors() -> dict[str, object]:
    return {
        "protocol": PROTOCOL_NAME,
        "versions": list(SUPPORTED_VERSIONS),
        "cases": [
            await _handshake(name, received, closes)
            for name, received, closes in HANDSHAKES
        ],
    }


LAUNCH: Final = "launch"
REQUEST: Final = "request"
PLACE: Final[Mapping[str, object]] = {"tab": TAB, "frame": FRAME}
MEDIA: Final[Mapping[str, object]] = {"tab": TAB, "url": "https://example.test/a.png"}
STEPS: Final[list[dict[str, object]]] = [
    {"kind": "move", "at": 0.0, "x": 10.5, "y": 20.0},
    {"kind": "mousedown", "at": 12.345, "x": 10.5, "y": 20.0, "button": 0},
    {"kind": "keydown", "at": 80.0, "key": "a", "code": "KeyA"},
]
REQUESTS: Final[tuple[tuple[str, str, str, Mapping[str, object] | None], ...]] = (
    ("startup-report-at-launch", LAUNCH, "startup_report", None),
    ("webgl-renderer", LAUNCH, "webgl_renderer", None),
    ("download-limit", LAUNCH, "download_limit", {"maxBytes": DOWNLOAD_MAX_BYTES}),
    ("data-watch", LAUNCH, "data_watch", data_watch_request()),
    ("ping", LAUNCH, "ping", None),
    ("quit", LAUNCH, "quit", None),
    ("startup-report", REQUEST, "startup_report", None),
    ("open-tab", REQUEST, "open_tab", {}),
    ("open-jar", REQUEST, "open_jar", None),
    ("open-jar-tab", REQUEST, "open_jar_tab", {"jar": 7}),
    ("close-jar", REQUEST, "close_jar", {"jar": 7}),
    (
        "navigate",
        REQUEST,
        "navigate",
        {"tab": TAB, "url": "https://example.test/a?b=é&c=%20"},
    ),
    (
        "traverse-back",
        REQUEST,
        "traverse",
        {"tab": TAB, "direction": HistoryDirection.BACK.value},
    ),
    (
        "traverse-forward",
        REQUEST,
        "traverse",
        {"tab": TAB, "direction": HistoryDirection.FORWARD.value},
    ),
    ("reload", REQUEST, "reload", {"tab": TAB}),
    ("describe-tab", REQUEST, "describe_tab", {"tab": TAB}),
    ("close-tab", REQUEST, "close_tab", {"tab": TAB}),
    (
        "dialog-answer-prompt",
        REQUEST,
        "dialog_answer",
        {"dialog": "d1", "accept": True, "text": "typed é"},
    ),
    (
        "dialog-answer-accept",
        REQUEST,
        "dialog_answer",
        {"dialog": "d1", "accept": True},
    ),
    (
        "dialog-answer-dismiss",
        REQUEST,
        "dialog_answer",
        {"dialog": "d1", "accept": False},
    ),
    (
        "download-await",
        REQUEST,
        "download_await",
        {"tab": TAB, "sinceMs": 0, "waitMs": 250},
    ),
    ("download-discard", REQUEST, "download_discard", {"download": "download-4"}),
    ("document-shown", REQUEST, "document_shown", {"tab": TAB, "waitMs": 15_000}),
    ("document-described", REQUEST, "document_described", {"tab": TAB}),
    ("media-received", REQUEST, "media_received", {**MEDIA, "waitMs": MEDIA_WAIT_MS}),
    ("media-expect", REQUEST, "media_expect", MEDIA),
    ("media-arrived", REQUEST, "media_arrived", {**MEDIA, "waitMs": MEDIA_WAIT_MS}),
    ("media-cached", REQUEST, "media_cached", MEDIA),
    ("media-unexpect", REQUEST, "media_unexpect", MEDIA),
    ("page-cookies", REQUEST, "page_cookies", cookie_request(TAB)),
    (
        "page-run",
        REQUEST,
        "page_run",
        {
            "tab": TAB,
            "frame": 0,
            "source": "() => document.title",
            "receiver": None,
            "arg": None,
        },
    ),
    (
        "page-run-on-an-element",
        REQUEST,
        "page_run",
        {
            "tab": TAB,
            "frame": FRAME,
            "source": "(element, arg) => arg",
            "receiver": TARGET.marker(),
            "arg": {"limit": 5, "ratio": 0.5, "targets": [TARGET.marker()], "on": True},
        },
    ),
    ("page-frames", REQUEST, "page_frames", {"tab": TAB}),
    (
        "viewer-text",
        REQUEST,
        "viewer_text",
        {"tab": TAB, "waitMs": 500, "maxChars": HARD_OUTPUT_BYTES},
    ),
    ("viewer-view", REQUEST, "viewer_view", {"tab": TAB}),
    (
        "page-image",
        REQUEST,
        "page_image",
        {
            "tab": TAB,
            "rect": {"x": 0.0, "y": 12.5, "width": 800.0, "height": 600.25},
            "scale": 2.0,
        },
    ),
    (
        "input-read",
        REQUEST,
        "input_read",
        {"tab": TAB, "frame": FRAME, "name": "scale", "args": {}},
    ),
    (
        "input-read-with-arguments",
        REQUEST,
        "input_read",
        {
            "tab": TAB,
            "frame": 0,
            "name": "scroller",
            "args": {"target": TOP_TARGET.marker(), "horizontal": False},
        },
    ),
    (
        "input-frames",
        REQUEST,
        "input_frames",
        {"tab": TAB, "name": "focused", "args": {}},
    ),
    (
        "input-segments",
        REQUEST,
        "input_segments",
        {"tab": TAB, "frame": FRAME, "target": TARGET.marker()},
    ),
    ("input-activate", REQUEST, "input_activate", {"tab": TAB, "deadline": DEADLINE}),
    ("input-pointer", REQUEST, "input_pointer", {"tab": TAB}),
    (
        "input-covered",
        REQUEST,
        "input_covered",
        {
            "tab": TAB,
            "frame": FRAME,
            "target": TARGET.marker(),
            "point": [10.5, 20.0],
        },
    ),
    ("input-dropdown", REQUEST, "input_dropdown", {"tab": TAB}),
    (
        "input-run",
        REQUEST,
        "input_run",
        {
            "tab": TAB,
            "frames": [],
            "steps": STEPS,
            "deadline": DEADLINE,
            "check": None,
            "dropdown": False,
            "hold": False,
            "noteFocus": None,
            "focus": None,
        },
    ),
    (
        "input-run-checked",
        REQUEST,
        "input_run",
        {
            "tab": TAB,
            "frames": [0, FRAME],
            "steps": STEPS,
            "deadline": DEADLINE,
            "check": {"target": TARGET.marker(), "frame": FRAME, "uncovered": True},
            "dropdown": True,
            "hold": True,
            "noteFocus": FRAME,
            "focus": {"frame": FRAME, "target": TARGET.marker()},
        },
    ),
    (
        "input-run-from-the-viewer",
        REQUEST,
        "input_run",
        {
            "tab": TAB,
            "frames": [],
            "steps": STEPS,
            "deadline": DEADLINE,
            "check": None,
            "hold": True,
            "queue": True,
        },
    ),
    (
        "input-run-stoppable",
        REQUEST,
        "input_run",
        {
            "tab": TAB,
            "frames": [],
            "steps": STEPS,
            "deadline": DEADLINE,
            "check": None,
            "hold": True,
            "queue": True,
            "stop": "aim-3",
        },
    ),
    ("input-stop", REQUEST, "input_stop", {"token": "aim-3"}),
    ("input-release", REQUEST, "input_release", {"tab": TAB}),
    (
        "input-close-choosers-on-press",
        REQUEST,
        "input_close_choosers_on_press",
        PLACE,
    ),
    ("input-keep-choosers", REQUEST, "input_keep_choosers", PLACE),
    (
        "upload-arm",
        REQUEST,
        "upload_arm",
        {
            **PLACE,
            "name": "é report.pdf",
            "content": base64.b64encode(b"\x00\xfb\xff%PDF-1.7\n").decode(),
        },
    ),
    (
        "upload-arm-empty-file",
        REQUEST,
        "upload_arm",
        {**PLACE, "name": "empty", "content": base64.b64encode(b"").decode()},
    ),
    ("upload-answered", REQUEST, "upload_answered", {**PLACE, "window": 12884901890}),
    (
        "upload-answered-without-a-window",
        REQUEST,
        "upload_answered",
        {**PLACE, "window": None},
    ),
    ("upload-disarm", REQUEST, "upload_disarm", PLACE),
    (
        "pan-alike",
        REQUEST,
        "pan_alike",
        {"tab": TAB, "pointer": [10.5, 20.0], "finger": [300.0, 410.25]},
    ),
    ("field-focused", REQUEST, "field_focused", {"tab": TAB}),
    ("field-paste", REQUEST, "field_paste", {"tab": TAB, "text": "pasted\ntext é"}),
    (
        "field-fill",
        REQUEST,
        "field_fill",
        {"tab": TAB, "username": "user", "password": "secret", "code": "123456"},
    ),
    ("field-fill-code-only", REQUEST, "field_fill", {"tab": TAB, "code": "123456"}),
    (
        "stream-start-encoded",
        REQUEST,
        "stream_start",
        {
            "stream": 1,
            "tab": TAB,
            "source": COMPOSITOR_SOURCE,
            "encoded": {
                "codec": "h264",
                "stills": True,
                "profile": "constrained-baseline",
                "bitrate": 2_000_000,
                "max_fps": 30,
                "width": 756,
                "height": 491,
            },
        },
    ),
    (
        "stream-start-stills-only",
        REQUEST,
        "stream_start",
        {
            "stream": 2,
            "tab": TAB,
            "source": COMPOSITOR_SOURCE,
            "encoded": {"codec": "png", "stills": False, "profile": "constrained-high"},
        },
    ),
    (
        "stream-start-frames",
        REQUEST,
        "stream_start",
        {
            "stream": 3,
            "tab": TAB,
            "width": SCREEN_WIDTH,
            "height": SCREEN_HEIGHT,
            "quality": STREAM_FRAME_QUALITY / 100,
            "intervalMs": 1000 / STREAM_FRAMES_PER_SECOND,
            "snapshotSpacing": STREAM_SNAPSHOT_SPACING,
            "source": SNAPSHOT_SOURCE,
        },
    ),
    (
        "stream-control-bitrate-and-keyframe",
        REQUEST,
        "stream_control",
        {"stream": 1, "bitrate": 500_000, "keyframe": True},
    ),
    (
        "stream-control-crop",
        REQUEST,
        "stream_control",
        {"stream": 1, "crop": {"x": 4, "y": 8, "width": 640, "height": 360}},
    ),
    (
        "stream-control-clear-crop",
        REQUEST,
        "stream_control",
        {"stream": 1, "max_fps": 30, "crop": None},
    ),
    (
        "stream-control-size",
        REQUEST,
        "stream_control",
        {"stream": 1, "width": 756, "height": 491},
    ),
    ("stream-control-nothing", REQUEST, "stream_control", {"stream": 1}),
    ("stream-stop", REQUEST, "stream_stop", {"stream": 1}),
    ("window-room", REQUEST, "window_room", {"tab": TAB}),
    ("window-size", REQUEST, "window_size", {"tab": TAB, "width": 1280, "height": 720}),
    ("window-size-restore", REQUEST, "window_size", {"tab": TAB}),
)


class _Sender:
    def __init__(self, channel: FirefoxChannel) -> None:
        self._connected = channel

    def _channel(self) -> FirefoxChannel:
        return self._connected


async def _connected() -> tuple[
    FirefoxChannel, asyncio.StreamReader, asyncio.StreamWriter
]:
    broker, browser = socket.socketpair()
    reader, writer = await asyncio.open_connection(sock=browser)
    writer.write(encode_message(HELLO))
    channel = await FirefoxChannel.handshake(broker)
    await read_frame(reader)
    return channel, reader, writer


async def _answer(
    reader: asyncio.StreamReader,
    writer: asyncio.StreamWriter,
    seen: list[Mapping[str, object]],
) -> None:
    while True:
        try:
            frame = await read_frame(reader)
        except ChannelClosedError:
            return
        assert isinstance(frame, MessageFrame)
        seen.append(frame.message)
        writer.write(
            encode_message(
                {"type": "response", "id": frame.message["id"], "result": None}
            )
        )


async def request_vectors() -> dict[str, object]:
    channel, reader, writer = await _connected()
    seen: list[Mapping[str, object]] = []
    answering = asyncio.ensure_future(_answer(reader, writer, seen))
    sender = cast("FirefoxDriver", _Sender(channel))
    try:
        for _name, through, method, params in REQUESTS:
            if through == LAUNCH:
                await channel.call(method, params, timeout=REQUEST_TIMEOUT_SECONDS)
            else:
                await FirefoxDriver._call(sender, method, params)
    finally:
        await channel.close()
        await answering
        writer.close()
    return {
        "cases": [
            {"name": name, "method": method, "request": request}
            for (name, _through, method, _params), request in zip(
                REQUESTS, seen, strict=True
            )
        ]
    }


BOOLEAN_ID_DIVERGENCE: Final = (
    "Python counts true as request 1 because bool is an int; the extension echoes "
    "the number it was sent, so Rust ignores a response whose id is not a number"
)
INCOMING: Final[tuple[tuple[str, Mapping[str, object]], ...]] = (
    ("result", {"type": "response", "id": 1, "result": {"url": "u", "n": [1, 2.5]}}),
    ("null-result", {"type": "response", "id": 1, "result": None}),
    ("no-result", {"type": "response", "id": 1}),
    (
        "error",
        {
            "type": "response",
            "id": 1,
            "error": {"class": "navigation_failed", "status": "NS_ERROR_UNKNOWN_HOST"},
        },
    ),
    (
        "error-beside-a-result",
        {"type": "response", "id": 1, "result": 5, "error": {"class": "stale"}},
    ),
    ("null-error", {"type": "response", "id": 1, "error": None}),
    ("unknown-id", {"type": "response", "id": 2, "result": 5}),
    ("zero-id", {"type": "response", "id": 0, "result": 5}),
    ("negative-id", {"type": "response", "id": -1, "result": 5}),
    ("float-id", {"type": "response", "id": 1.0, "result": 5}),
    ("string-id", {"type": "response", "id": "1", "result": 5}),
    ("missing-id", {"type": "response", "result": 5}),
    ("boolean-id", {"type": "response", "id": True, "result": 5}),
    ("request", {"type": "request", "id": 1, "method": "ping", "params": {}}),
    ("no-type", {"id": 1, "result": 5}),
    ("event", {"type": "event", "name": "tab_closed", "tab": "t2"}),
    ("event-without-a-tab", {"type": "event", "name": "tab_closed"}),
)
INCOMING_FOR_RUST: Final[Mapping[str, tuple[Mapping[str, object], str]]] = {
    "boolean-id": ({"kind": "ignored"}, BOOLEAN_ID_DIVERGENCE),
}


async def _incoming(name: str, message: Mapping[str, object]) -> dict[str, object]:
    channel, reader, writer = await _connected()
    events: list[Mapping[str, object]] = []
    channel.set_event_handler(events.append)
    outcome: dict[str, object]
    try:
        call = asyncio.ensure_future(channel.call("ping", timeout=HANDSHAKE_SECONDS))
        await read_frame(reader)
        writer.write(encode_message(message) + encode_message(SENTINEL))
        try:
            result = await call
        except Exception as error:  # noqa: BLE001
            outcome = {"kind": "error", "id": 1, "error": adapter_error(error)}
        else:
            outcome = (
                {"kind": "ignored"}
                if result == SENTINEL["result"]
                else {"kind": "result", "id": 1, "value": result}
            )
        if events:
            outcome = {"kind": "event"}
    finally:
        await channel.close()
        writer.close()
    entry: dict[str, object] = {"name": name, "message": message, "pending": [1]}
    if name in INCOMING_FOR_RUST:
        expected, divergence = INCOMING_FOR_RUST[name]
        return {
            **entry,
            "outcome": expected,
            "python": outcome,
            "divergence": divergence,
        }
    return {**entry, "outcome": outcome}


EVENTS: Final[tuple[Mapping[str, object], ...]] = (
    {
        "name": "tab_opened",
        "tab": TAB,
        "url": "https://example.test/",
        "title": "Example é",
        "opener": "t0",
        "jar": 7,
    },
    {"name": "tab_navigated", "tab": TAB, "url": "https://example.test/next"},
    {"name": "tab_closed", "tab": TAB},
    {"name": "file_chooser_opened", "tab": TAB},
    {"name": "print_requested", "tab": TAB},
    {"name": "external_app_requested", "tab": TAB, "scheme": "mailto"},
    {"name": "page_load", "tab": TAB, "url": "https://example.test/", "status": 200},
    {"name": "data_request", "tab": TAB, "request": "r1"},
    {"name": "data_request_ended", "tab": TAB, "request": "r1"},
    {
        "name": "data_response",
        "tab": TAB,
        "request": "r1",
        "url": "https://example.test/api",
        "declared": "application/json",
        "length": 12,
        "body": True,
    },
    {"name": "data_body", "tab": TAB, "request": "r1", "body": "eyJhIjoxfQ=="},
    {
        "name": "dialog_opened",
        "tab": TAB,
        "dialog": "d1",
        "kind": "prompt",
        "message": "Name?",
        "default": "",
    },
    {"name": "dialog_closed", "tab": TAB, "dialog": "d1"},
    {
        "name": "download_started",
        "tab": TAB,
        "download": "download-4",
        "filename": "report.pdf",
        "declared": "application/pdf",
    },
    {
        "name": "download_finished",
        "tab": TAB,
        "download": "download-4",
        "path": "/tmp/download-4",
    },
)


async def _delivered(event: Mapping[str, object]) -> Mapping[str, object]:
    channel, _reader, writer = await _connected()
    received: asyncio.Future[Mapping[str, object]] = (
        asyncio.get_running_loop().create_future()
    )
    channel.set_event_handler(received.set_result)
    try:
        writer.write(encode_message({"type": "event", **event}))
        return await asyncio.wait_for(received, HANDSHAKE_SECONDS)
    finally:
        await channel.close()
        writer.close()


async def incoming_vectors() -> dict[str, object]:
    return {
        "cases": [await _incoming(name, message) for name, message in INCOMING],
        "events": [await _delivered(event) for event in EVENTS],
    }


COVERED_DIVERGENCE: Final = (
    "Python prints a covering value that is not text with repr; the extension "
    "sends text, and Rust prints any other value as JSON"
)
ERROR_PAYLOADS: Final[tuple[tuple[str, object], ...]] = (
    (
        "navigation-status",
        {"class": "navigation_failed", "status": "NS_ERROR_UNKNOWN_HOST"},
    ),
    ("navigation-without-a-status", {"class": "navigation_failed"}),
    ("navigation-status-not-text", {"class": "navigation_failed", "status": 5}),
    ("keys-stopped-by-a-new-page", {"class": "focus_changed", "document": True}),
    ("keys-stopped-by-focus", {"class": "focus_changed", "document": False}),
    ("focus-changed-without-a-document", {"class": "focus_changed"}),
    ("focus-changed-document-one", {"class": "focus_changed", "document": 1}),
    ("focus-changed-document-zero", {"class": "focus_changed", "document": 0}),
    ("focus-changed-document-zero-float", {"class": "focus_changed", "document": 0.0}),
    ("focus-changed-document-text", {"class": "focus_changed", "document": "no"}),
    ("focus-changed-document-empty-text", {"class": "focus_changed", "document": ""}),
    ("focus-changed-document-empty-list", {"class": "focus_changed", "document": []}),
    ("focus-changed-document-list", {"class": "focus_changed", "document": [0]}),
    ("focus-changed-document-empty-object", {"class": "focus_changed", "document": {}}),
    ("focus-changed-document-null", {"class": "focus_changed", "document": None}),
    ("covered", {"class": "target_covered", "by": 'button "Accept all" é'}),
    ("covered-by-nothing-named", {"class": "target_covered"}),
    ("covered-by-null", {"class": "target_covered", "by": None}),
    ("covered-by-true", {"class": "target_covered", "by": True}),
    ("covered-by-false", {"class": "target_covered", "by": False}),
    ("covered-by-a-number", {"class": "target_covered", "by": -12}),
    ("covered-by-braces", {"class": "target_covered", "by": "{by} {0}"}),
    ("covered-by-an-object", {"class": "target_covered", "by": {"a": 1}}),
    (
        "content-unavailable-with-a-detail",
        {"class": "content_unavailable", "detail": "Missing host permission"},
    ),
    ("extra-fields", {"class": "stale", "detail": "x", "status": "NS_ERROR_FAILURE"}),
    ("unknown-class", {"class": "never_raised"}),
    ("empty-class", {"class": ""}),
    ("numeric-class", {"class": 5}),
    ("null-class", {"class": None}),
    ("no-class", {"status": "NS_ERROR_UNKNOWN_HOST"}),
    ("empty-object", {}),
    ("text", "boom"),
    ("null", None),
    ("number", 5),
    ("list", ["stale"]),
)
ERRORS_FOR_RUST: Final[Mapping[str, tuple[Mapping[str, object], str]]] = {
    "covered-by-an-object": (
        {
            "kind": "driver_failure",
            "stage": "target_validation",
            "cause": "invalid_target",
            "code": "invalid_target",
            "detail": 'the input point is covered by another element: {"a":1}',
        },
        COVERED_DIVERGENCE,
    ),
}
NAVIGATION_STATUSES: Final[tuple[object, ...]] = (
    *NAVIGATION_STATUS_REASONS,
    *(prefix for prefix, _reason in NAVIGATION_STATUS_PREFIXES),
    *(f"{prefix}X" for prefix, _reason in NAVIGATION_STATUS_PREFIXES),
    "SSL_ERROR_BAD_CERT_DOMAIN",
    "SEC_ERROR_UNKNOWN_ISSUER",
    "MOZILLA_PKIX_ERROR_SELF_SIGNED_CERT",
    "NS_ERROR_NET_ON_RESOLVED",
    "NS_ERROR_PROXY_BAD_GATEWAY",
    "NS_ERROR_UNKNOWN_HOSTS",
    "NS_ERROR_FAILURE",
    "NS_ERROR_NET",
    "NS_BINDING_ABORTED_",
    "ns_error_unknown_host",
    "ssl_error_bad_cert_domain",
    " NS_ERROR_UNKNOWN_HOST",
    "0x805a1ff3",
    "0x805A1FF3",
    "0x80004005",
    "",
    None,
    5,
    True,
    ["NS_ERROR_UNKNOWN_HOST"],
)


def _error(name: str, payload: object) -> dict[str, object]:
    entry: dict[str, object] = {"name": name, "payload": payload}
    measured = adapter_error(driver_error(payload))
    if name in ERRORS_FOR_RUST:
        expected, divergence = ERRORS_FOR_RUST[name]
        return {
            **entry,
            "error": expected,
            "python": measured,
            "divergence": divergence,
        }
    return {**entry, "error": measured}


def error_vectors() -> dict[str, object]:
    return {
        "classes": [
            _error(f"class-{name.replace('_', '-')}", {"class": name})
            for name in extension_error_classes()
        ]
        + [_error(name, payload) for name, payload in ERROR_PAYLOADS],
        "channel_lost": adapter_error(channel_lost()),
        "navigation": [
            {"status": status, "reason": navigation_reason(status).value}
            for status in NAVIGATION_STATUSES
        ],
    }


UNIT: Final[Mapping[str, object]] = {
    "type": "frame",
    "stream": 2,
    "codec": "h264",
    "composite": 7,
    "timestamp_us": 16_667,
    "key": True,
    "width": 1512,
    "height": 982,
    "profile": "42e01f",
    "source": {"x": 0, "y": 0, "width": 3024, "height": 1964},
    "device_pixel_ratio": 2,
}
STILL: Final[Mapping[str, object]] = {
    "type": "still",
    "stream": 2,
    "codec": "png",
    "composite": 7,
    "x": 10,
    "y": 20,
    "width": 300,
    "height": 40,
    "device_pixel_ratio": 2,
}
JPEG: Final[Mapping[str, object]] = {
    "type": "frame",
    "stream": 1,
    "width": 10,
    "height": 20,
}
SOURCE: Final = cast("Mapping[str, object]", UNIT["source"])
ANNEX_B: Final = b"\x00\x00\x00\x01\x67\x42\xe0\x1f"
PNG: Final = b"\x89PNG\r\n\x1a\n"
SOI: Final = b"\xff\xd8"
PAST_64_BITS: Final = 2**64
COUNT_DIVERGENCE: Final = (
    "Python takes a count of any size; the extension's numbers are doubles, and "
    "Rust drops a header whose count does not fit 64 bits"
)


def _without(header: Mapping[str, object], name: str) -> dict[str, object]:
    return {key: value for key, value in header.items() if key != name}


UNIT_CHANGES: Final[tuple[tuple[str, Mapping[str, object]], ...]] = (
    ("other-codec", {"codec": "vp8"}),
    ("jpeg-codec", {"codec": "jpeg"}),
    ("stream-zero", {"stream": 0}),
    ("stream-true", {"stream": True}),
    ("stream-float", {"stream": 2.0}),
    ("negative-composite", {"composite": -1}),
    ("fractional-timestamp", {"timestamp_us": 1.5}),
    ("key-one", {"key": 1}),
    ("key-null", {"key": None}),
    ("odd-width", {"width": 1511}),
    ("zero-height", {"height": 0}),
    ("float-height", {"height": 982.0}),
    ("uppercase-profile", {"profile": "42E01F"}),
    ("short-profile", {"profile": "42e0"}),
    ("long-profile", {"profile": "42e01f0"}),
    ("profile-with-a-newline", {"profile": "42e01f\n"}),
    ("profile-not-text", {"profile": 42}),
    ("empty-source", {"source": {**SOURCE, "width": 0}}),
    ("source-missing-a-side", {"source": {"x": 0, "y": 0, "width": 1}}),
    ("source-with-an-extra-field", {"source": {**SOURCE, "z": 0}}),
    ("source-negative-origin", {"source": {**SOURCE, "x": -1}}),
    ("source-not-an-object", {"source": [0, 0, 1, 1]}),
    ("zero-ratio", {"device_pixel_ratio": 0}),
    ("negative-ratio", {"device_pixel_ratio": -1.5}),
    ("boolean-ratio", {"device_pixel_ratio": True}),
    ("text-ratio", {"device_pixel_ratio": "2"}),
    ("extra-field", {"extra": 1}),
)
UNIT_KEPT: Final[tuple[tuple[str, Mapping[str, object]], ...]] = (
    ("delta-unit", {"key": False}),
    ("smallest-sides", {"width": 2, "height": 2}),
    ("fractional-ratio", {"device_pixel_ratio": 1.25}),
    ("zero-timestamp", {"timestamp_us": 0, "composite": 0}),
    ("offset-source", {"source": {"x": 4, "y": 8, "width": 1, "height": 1}}),
)
STILL_CHANGES: Final[tuple[tuple[str, Mapping[str, object]], ...]] = (
    ("jpeg-codec", {"codec": "jpeg"}),
    ("h264-codec", {"codec": "h264"}),
    ("negative-origin", {"x": -1}),
    ("zero-width", {"width": 0}),
    ("float-height", {"height": 2.0}),
    ("timestamp", {"timestamp_us": 1}),
    ("stream-zero", {"stream": 0}),
    ("zero-ratio", {"device_pixel_ratio": 0}),
)
STILL_KEPT: Final[tuple[tuple[str, Mapping[str, object]], ...]] = (
    ("odd-sides", {"width": 1, "height": 1}),
    ("origin", {"x": 0, "y": 0}),
    ("fractional-ratio", {"device_pixel_ratio": 2.5}),
)
JPEG_CHANGES: Final[tuple[tuple[str, Mapping[str, object]], ...]] = (
    ("named-codec", {"codec": "jpeg"}),
    ("extra-fields", {"tab": "t1", "composite": 3}),
    ("odd-sides", {"width": 11, "height": 21}),
    ("zero-stream", {"stream": 0}),
    ("zero-width", {"width": 0}),
    ("float-height", {"height": 20.0}),
    ("boolean-stream", {"stream": True}),
    ("null-codec", {"codec": None}),
    ("other-type", {"type": "still"}),
)
STREAM_HEADERS: Final[tuple[tuple[str, Mapping[str, object], bytes], ...]] = (
    ("unit", UNIT, ANNEX_B),
    ("still", STILL, PNG),
    ("jpeg", JPEG, SOI),
    ("unit-without-a-payload", UNIT, b""),
    ("still-without-a-payload", STILL, b""),
    ("jpeg-without-a-payload", JPEG, b""),
    ("unit-without-its-key", _without(UNIT, "key"), ANNEX_B),
    ("unit-without-its-type", _without(UNIT, "type"), ANNEX_B),
    ("still-without-its-ratio", _without(STILL, "device_pixel_ratio"), PNG),
    ("jpeg-without-its-width", _without(JPEG, "width"), SOI),
    ("jpeg-without-its-type", _without(JPEG, "type"), SOI),
    ("empty-header", {}, SOI),
    *((f"unit-{name}", {**UNIT, **change}, ANNEX_B) for name, change in UNIT_KEPT),
    *((f"unit-{name}", {**UNIT, **change}, ANNEX_B) for name, change in UNIT_CHANGES),
    *((f"still-{name}", {**STILL, **change}, PNG) for name, change in STILL_KEPT),
    *((f"still-{name}", {**STILL, **change}, PNG) for name, change in STILL_CHANGES),
    *((f"jpeg-{name}", {**JPEG, **change}, SOI) for name, change in JPEG_CHANGES),
    ("unit-stream-past-64-bits", {**UNIT, "stream": PAST_64_BITS}, ANNEX_B),
    ("still-composite-past-64-bits", {**STILL, "composite": PAST_64_BITS}, PNG),
    ("jpeg-width-past-64-bits", {**JPEG, "width": PAST_64_BITS}, SOI),
)
DROPPED_FOR_RUST: Final = frozenset(
    {
        "unit-stream-past-64-bits",
        "still-composite-past-64-bits",
        "jpeg-width-past-64-bits",
    }
)


def _classified(header: Mapping[str, object], payload: bytes) -> dict[str, object]:
    frame = BinaryFrame(header, payload)
    jpeg = frame_of(frame)
    if jpeg is not None:
        stream, shown = jpeg
        return {
            "kind": "jpeg",
            "stream": stream,
            "width": shown.width,
            "height": shown.height,
        }
    encoded = encoded_message(frame)
    if encoded is None:
        return {"kind": "dropped"}
    stream, message = encoded
    assert message.header == header
    return {
        "kind": "unit" if header["type"] == "frame" else "still",
        "stream": stream,
    }


def _stream_header(
    name: str, header: Mapping[str, object], payload: bytes
) -> dict[str, object]:
    entry: dict[str, object] = {
        "name": name,
        "header": header,
        "frame_hex": encode_binary(header, payload).hex(),
    }
    measured = _classified(header, payload)
    if name in DROPPED_FOR_RUST:
        return {
            **entry,
            "outcome": {"kind": "dropped"},
            "python": measured,
            "divergence": COUNT_DIVERGENCE,
        }
    return {**entry, "outcome": measured}


def stream_header_vectors() -> dict[str, object]:
    return {
        "cases": [
            _stream_header(name, header, payload)
            for name, header, payload in STREAM_HEADERS
        ]
    }


async def _fixtures() -> dict[str, object]:
    return {
        "frames.json": await frame_vectors(),
        "handshake.json": await handshake_vectors(),
        "requests.json": await request_vectors(),
        "incoming.json": await incoming_vectors(),
        "errors.json": error_vectors(),
        "stream-headers.json": stream_header_vectors(),
    }


def fixtures() -> dict[str, object]:
    return asyncio.run(_fixtures())


def render(content: object) -> str:
    return json.dumps(content, indent=2, ensure_ascii=False, allow_nan=False) + "\n"


def write(root: Path = FIXTURE_ROOT) -> None:
    root.mkdir(parents=True, exist_ok=True)
    for relative, content in fixtures().items():
        (root / relative).write_text(render(content), encoding="utf-8")


if __name__ == "__main__":
    write()
