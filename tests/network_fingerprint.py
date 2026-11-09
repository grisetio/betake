from __future__ import annotations

import hashlib
import hmac
from collections.abc import Callable, Iterator, Mapping, Sequence
from dataclasses import dataclass, field
from typing import Final, cast

Record = dict[str, object]
Difference = tuple[str, object, object]

TLS_HANDSHAKE: Final = 22
CLIENT_HELLO: Final = 1
GREASE: Final = "GREASE"
VARIES: Final = "<varies>"
TCP: Final = "t"
QUIC: Final = "q"
TLS_VERSIONS: Final[Mapping[int, str]] = {
    0x0304: "13",
    0x0303: "12",
    0x0302: "11",
    0x0301: "10",
    0x0300: "s3",
}
EXTENSION_NAMES: Final[Mapping[int, str]] = {
    0x0000: "server_name",
    0x0005: "status_request",
    0x000A: "supported_groups",
    0x000B: "ec_point_formats",
    0x000D: "signature_algorithms",
    0x0010: "application_layer_protocol_negotiation",
    0x0012: "signed_certificate_timestamp",
    0x0015: "padding",
    0x0017: "extended_master_secret",
    0x001B: "compress_certificate",
    0x001C: "record_size_limit",
    0x0022: "delegated_credentials",
    0x0023: "session_ticket",
    0x0029: "pre_shared_key",
    0x002A: "early_data",
    0x002B: "supported_versions",
    0x002C: "cookie",
    0x002D: "psk_key_exchange_modes",
    0x0033: "key_share",
    0x0039: "quic_transport_parameters",
    0xFE0D: "encrypted_client_hello",
    0xFF01: "renegotiation_info",
}
SNI_EXTENSION: Final = 0x0000
SUPPORTED_GROUPS_EXTENSION: Final = 0x000A
POINT_FORMATS_EXTENSION: Final = 0x000B
SIGNATURE_ALGORITHMS_EXTENSION: Final = 0x000D
ALPN_EXTENSION: Final = 0x0010
SUPPORTED_VERSIONS_EXTENSION: Final = 0x002B
JA4_UNSORTED_EXTENSIONS: Final = frozenset({SNI_EXTENSION, ALPN_EXTENSION})


class ParseError(ValueError):
    pass


def is_grease(value: int) -> bool:
    return value & 0x0F0F == 0x0A0A and value >> 8 == value & 0xFF


def code(value: int) -> str:
    return GREASE if is_grease(value) else f"0x{value:04x}"


class Reader:
    def __init__(self, data: bytes) -> None:
        self.data = data
        self.offset = 0

    @property
    def remaining(self) -> int:
        return len(self.data) - self.offset

    def take(self, count: int) -> bytes:
        if count < 0 or count > self.remaining:
            raise ParseError(f"wanted {count} bytes, {self.remaining} left")
        chunk = self.data[self.offset : self.offset + count]
        self.offset += count
        return chunk

    def uint(self, size: int) -> int:
        return int.from_bytes(self.take(size), "big")

    def vector(self, length_size: int) -> bytes:
        return self.take(self.uint(length_size))

    def varint(self) -> int:
        first = self.uint(1)
        value = first & 0x3F
        for _ in range((1 << (first >> 6)) - 1):
            value = value << 8 | self.uint(1)
        return value

    def varint_vector(self) -> bytes:
        return self.take(self.varint())

    def rest(self) -> bytes:
        return self.take(self.remaining)


def uint16s(data: bytes) -> list[int]:
    reader = Reader(data)
    return [reader.uint(2) for _ in range(reader.remaining // 2)]


def uint32s(data: bytes) -> list[int]:
    reader = Reader(data)
    return [reader.uint(4) for _ in range(reader.remaining // 4)]


def handshake_message(handshake: bytes) -> bytes | None:
    if len(handshake) < 4:
        return None
    end = 4 + int.from_bytes(handshake[1:4], "big")
    return handshake[:end] if len(handshake) >= end else None


def first_handshake_message(records: bytes) -> bytes | None:
    reader = Reader(records)
    handshake = b""
    while reader.remaining >= 5:
        content_type = reader.uint(1)
        reader.uint(2)
        length = reader.uint(2)
        if reader.remaining < length:
            return None
        if content_type != TLS_HANDSHAKE:
            raise ParseError(f"record type {content_type} before the ClientHello")
        handshake += reader.take(length)
        message = handshake_message(handshake)
        if message is not None:
            return message
    return None


@dataclass(frozen=True)
class Extension:
    kind: int
    data: bytes


@dataclass(frozen=True)
class ClientHello:
    legacy_version: int
    random: bytes
    session_id: bytes
    cipher_suites: tuple[int, ...]
    compression_methods: bytes
    extensions: tuple[Extension, ...]

    def extension(self, kind: int) -> bytes | None:
        for extension in self.extensions:
            if extension.kind == kind:
                return extension.data
        return None

    def uint16_list(self, kind: int, length_size: int) -> list[int]:
        data = self.extension(kind)
        return [] if data is None else uint16s(Reader(data).vector(length_size))


def parse_client_hello(message: bytes) -> ClientHello:
    reader = Reader(message)
    if reader.uint(1) != CLIENT_HELLO:
        raise ParseError("the handshake message is not a ClientHello")
    body = Reader(reader.take(reader.uint(3)))
    legacy_version = body.uint(2)
    random = body.take(32)
    session_id = body.vector(1)
    cipher_suites = tuple(uint16s(body.vector(2)))
    compression_methods = body.vector(1)
    extensions: list[Extension] = []
    if body.remaining:
        listed = Reader(body.vector(2))
        while listed.remaining:
            kind = listed.uint(2)
            extensions.append(Extension(kind, listed.vector(2)))
    if body.remaining:
        raise ParseError("bytes follow the ClientHello's extensions")
    return ClientHello(
        legacy_version,
        random,
        session_id,
        cipher_suites,
        compression_methods,
        tuple(extensions),
    )


def codes(values: Sequence[int]) -> list[str]:
    return [code(value) for value in values]


def server_names(data: bytes) -> list[object]:
    listed = Reader(Reader(data).vector(2))
    names: list[object] = []
    while listed.remaining:
        kind = listed.uint(1)
        names.append({"type": kind, "name": listed.vector(2).decode("ascii")})
    return names


def alpn_protocols(data: bytes) -> list[str]:
    listed = Reader(Reader(data).vector(2))
    protocols: list[str] = []
    while listed.remaining:
        protocols.append(listed.vector(1).decode("ascii"))
    return protocols


def key_shares(data: bytes) -> list[object]:
    listed = Reader(Reader(data).vector(2))
    shares: list[object] = []
    while listed.remaining:
        group = listed.uint(2)
        shares.append({"group": code(group), "length": len(listed.vector(2))})
    return shares


def status_request(data: bytes) -> object:
    reader = Reader(data)
    return {
        "type": reader.uint(1),
        "responder_ids": reader.vector(2).hex(),
        "extensions": reader.vector(2).hex(),
    }


ECH_GREASE_AEADS: Final = frozenset({0x0001, 0x0003})
ECH_GREASE_AEADS_SHOWN: Final = "|".join(
    code(aead) for aead in sorted(ECH_GREASE_AEADS)
)


def encrypted_client_hello(data: bytes) -> object:
    reader = Reader(data)
    kind = reader.uint(1)
    if kind != 0:
        return {"type": kind, "length": len(data)}
    kdf = reader.uint(2)
    aead = reader.uint(2)
    reader.uint(1)
    return {
        "type": kind,
        "kdf": code(kdf),
        "aead": ECH_GREASE_AEADS_SHOWN if aead in ECH_GREASE_AEADS else code(aead),
        "config_id": VARIES,
        "enc_length": len(reader.vector(2)),
        "payload_length": len(reader.vector(2)),
    }


def pre_shared_key(data: bytes) -> object:
    reader = Reader(data)
    identities = Reader(reader.vector(2))
    identity_lengths: list[int] = []
    while identities.remaining:
        identity_lengths.append(len(identities.vector(2)))
        identities.uint(4)
    binders = Reader(reader.vector(2))
    binder_lengths: list[int] = []
    while binders.remaining:
        binder_lengths.append(len(binders.vector(1)))
    return {"identity_lengths": identity_lengths, "binder_lengths": binder_lengths}


TRANSPORT_PARAMETER_NAMES: Final[Mapping[int, str]] = {
    0x00: "original_destination_connection_id",
    0x01: "max_idle_timeout",
    0x02: "stateless_reset_token",
    0x03: "max_udp_payload_size",
    0x04: "initial_max_data",
    0x05: "initial_max_stream_data_bidi_local",
    0x06: "initial_max_stream_data_bidi_remote",
    0x07: "initial_max_stream_data_uni",
    0x08: "initial_max_streams_bidi",
    0x09: "initial_max_streams_uni",
    0x0A: "ack_delay_exponent",
    0x0B: "max_ack_delay",
    0x0C: "disable_active_migration",
    0x0D: "preferred_address",
    0x0E: "active_connection_id_limit",
    0x0F: "initial_source_connection_id",
    0x10: "retry_source_connection_id",
    0x11: "version_information",
    0x20: "max_datagram_frame_size",
    0x2AB2: "grease_quic_bit",
}
VARINT_TRANSPORT_PARAMETERS: Final = frozenset(
    {0x01, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0E, 0x20}
)
CONNECTION_ID_TRANSPORT_PARAMETERS: Final = frozenset({0x00, 0x0F, 0x10})
VERSION_INFORMATION_PARAMETER: Final = 0x11


def is_grease_transport_parameter(kind: int) -> bool:
    return kind >= 27 and (kind - 27) % 31 == 0


def is_grease_quic_version(version: int) -> bool:
    return version & 0x0F0F0F0F == 0x0A0A0A0A


def transport_parameter_value(kind: int, value: bytes) -> object:
    if kind in VARINT_TRANSPORT_PARAMETERS:
        return Reader(value).varint()
    if kind in CONNECTION_ID_TRANSPORT_PARAMETERS:
        return {"length": len(value)}
    if kind == VERSION_INFORMATION_PARAMETER:
        return [
            GREASE if is_grease_quic_version(version) else f"0x{version:08x}"
            for version in uint32s(value)
        ]
    return value.hex()


def transport_parameters(data: bytes) -> list[object]:
    reader = Reader(data)
    parameters: list[object] = []
    while reader.remaining:
        kind = reader.varint()
        value = reader.varint_vector()
        if is_grease_transport_parameter(kind):
            parameters.append({"id": GREASE})
        else:
            parameters.append(
                {
                    "id": TRANSPORT_PARAMETER_NAMES.get(kind, f"0x{kind:x}"),
                    "value": transport_parameter_value(kind, value),
                }
            )
    return parameters


ExtensionReader = Callable[[bytes], object]
EXTENSION_READERS: Final[Mapping[int, ExtensionReader]] = {
    0x0000: server_names,
    0x0005: status_request,
    0x000A: lambda data: codes(uint16s(Reader(data).vector(2))),
    0x000B: lambda data: list(Reader(data).vector(1)),
    0x000D: lambda data: codes(uint16s(Reader(data).vector(2))),
    0x0010: alpn_protocols,
    0x0015: lambda data: {"length": len(data)},
    0x001B: lambda data: codes(uint16s(Reader(data).vector(1))),
    0x001C: lambda data: Reader(data).uint(2),
    0x0022: lambda data: codes(uint16s(Reader(data).vector(2))),
    0x0023: lambda data: {"length": len(data)},
    0x0029: pre_shared_key,
    0x002B: lambda data: codes(uint16s(Reader(data).vector(1))),
    0x002D: lambda data: list(Reader(data).vector(1)),
    0x0033: key_shares,
    0x0039: transport_parameters,
    0xFE0D: encrypted_client_hello,
}


def extension_record(extension: Extension) -> Record:
    if is_grease(extension.kind):
        return {"type": GREASE, "length": len(extension.data)}
    reader = EXTENSION_READERS.get(extension.kind)
    return {
        "type": code(extension.kind),
        "name": EXTENSION_NAMES.get(extension.kind, "unknown"),
        "data": extension.data.hex() if reader is None else reader(extension.data),
    }


def client_hello_record(hello: ClientHello) -> Record:
    return {
        "legacy_version": code(hello.legacy_version),
        "random_length": len(hello.random),
        "session_id_length": len(hello.session_id),
        "cipher_suites": codes(hello.cipher_suites),
        "compression_methods": list(hello.compression_methods),
        "extensions": [extension_record(extension) for extension in hello.extensions],
    }


def without_grease(values: Sequence[int]) -> list[int]:
    return [value for value in values if not is_grease(value)]


def ja3(hello: ClientHello) -> str:
    point_formats = hello.extension(POINT_FORMATS_EXTENSION)
    return ",".join(
        (
            str(hello.legacy_version),
            "-".join(str(value) for value in without_grease(hello.cipher_suites)),
            "-".join(
                str(extension.kind)
                for extension in hello.extensions
                if not is_grease(extension.kind)
            ),
            "-".join(
                str(value)
                for value in without_grease(
                    hello.uint16_list(SUPPORTED_GROUPS_EXTENSION, 2)
                )
            ),
            ""
            if point_formats is None
            else "-".join(str(value) for value in Reader(point_formats).vector(1)),
        )
    )


def ja3_hash(hello: ClientHello) -> str:
    return hashlib.md5(ja3(hello).encode(), usedforsecurity=False).hexdigest()


def truncated_sha256(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()[:12] if text else "0" * 12


def ja4(hello: ClientHello, transport: str = TCP) -> str:
    versions = without_grease(hello.uint16_list(SUPPORTED_VERSIONS_EXTENSION, 1))
    version = TLS_VERSIONS.get(max(versions, default=hello.legacy_version), "00")
    ciphers = without_grease(hello.cipher_suites)
    extensions = [e.kind for e in hello.extensions if not is_grease(e.kind)]
    alpn = hello.extension(ALPN_EXTENSION)
    protocols = alpn_protocols(alpn) if alpn is not None else []
    first = protocols[0] if protocols else ""
    head = (
        f"{transport}{version}{'d' if SNI_EXTENSION in extensions else 'i'}"
        f"{min(len(ciphers), 99):02d}{min(len(extensions), 99):02d}"
        f"{f'{first[0]}{first[-1]}' if first else '00'}"
    )
    sorted_extensions = ",".join(
        f"{kind:04x}"
        for kind in sorted(extensions)
        if kind not in JA4_UNSORTED_EXTENSIONS
    )
    algorithms = ",".join(
        f"{value:04x}"
        for value in without_grease(
            hello.uint16_list(SIGNATURE_ALGORITHMS_EXTENSION, 2)
        )
    )
    return "_".join(
        (
            head,
            truncated_sha256(",".join(f"{value:04x}" for value in sorted(ciphers))),
            truncated_sha256(
                f"{sorted_extensions}_{algorithms}" if algorithms else sorted_extensions
            ),
        )
    )


PERMUTING_TRANSPORTS: Final = frozenset({QUIC})


def tls_record(hello: ClientHello, transport: str = TCP) -> Record:
    record = client_hello_record(hello)
    if transport not in PERMUTING_TRANSPORTS:
        return {
            "client_hello": record,
            "ja3": ja3(hello),
            "ja3_hash": ja3_hash(hello),
            "ja4": ja4(hello, transport),
        }
    extensions = cast("list[Record]", record["extensions"])
    return {
        "client_hello": {
            **record,
            "extensions": sorted(
                extensions, key=lambda extension: str(extension["type"])
            ),
        },
        "ja3": VARIES,
        "ja3_hash": VARIES,
        "ja4": ja4(hello, transport),
    }


HUFFMAN_CODES: Final = (
    "1ff8:13 7fffd8:23 fffffe2:28 fffffe3:28 fffffe4:28 fffffe5:28 fffffe6:28 "
    "fffffe7:28 fffffe8:28 ffffea:24 3ffffffc:30 fffffe9:28 fffffea:28 3ffffffd:30 "
    "fffffeb:28 fffffec:28 fffffed:28 fffffee:28 fffffef:28 ffffff0:28 ffffff1:28 "
    "ffffff2:28 3ffffffe:30 ffffff3:28 ffffff4:28 ffffff5:28 ffffff6:28 ffffff7:28 "
    "ffffff8:28 ffffff9:28 ffffffa:28 ffffffb:28 14:6 3f8:10 3f9:10 ffa:12 1ff9:13 "
    "15:6 f8:8 7fa:11 3fa:10 3fb:10 f9:8 7fb:11 fa:8 16:6 17:6 18:6 0:5 1:5 2:5 19:6 "
    "1a:6 1b:6 1c:6 1d:6 1e:6 1f:6 5c:7 fb:8 7ffc:15 20:6 ffb:12 3fc:10 1ffa:13 21:6 "
    "5d:7 5e:7 5f:7 60:7 61:7 62:7 63:7 64:7 65:7 66:7 67:7 68:7 69:7 6a:7 6b:7 6c:7 "
    "6d:7 6e:7 6f:7 70:7 71:7 72:7 fc:8 73:7 fd:8 1ffb:13 7fff0:19 1ffc:13 3ffc:14 "
    "22:6 7ffd:15 3:5 23:6 4:5 24:6 5:5 25:6 26:6 27:6 6:5 74:7 75:7 28:6 29:6 2a:6 "
    "7:5 2b:6 76:7 2c:6 8:5 9:5 2d:6 77:7 78:7 79:7 7a:7 7b:7 7ffe:15 7fc:11 3ffd:14 "
    "1ffd:13 ffffffc:28 fffe6:20 3fffd2:22 fffe7:20 fffe8:20 3fffd3:22 3fffd4:22 "
    "3fffd5:22 7fffd9:23 3fffd6:22 7fffda:23 7fffdb:23 7fffdc:23 7fffdd:23 7fffde:23 "
    "ffffeb:24 7fffdf:23 ffffec:24 ffffed:24 3fffd7:22 7fffe0:23 ffffee:24 7fffe1:23 "
    "7fffe2:23 7fffe3:23 7fffe4:23 1fffdc:21 3fffd8:22 7fffe5:23 3fffd9:22 7fffe6:23 "
    "7fffe7:23 ffffef:24 3fffda:22 1fffdd:21 fffe9:20 3fffdb:22 3fffdc:22 7fffe8:23 "
    "7fffe9:23 1fffde:21 7fffea:23 3fffdd:22 3fffde:22 fffff0:24 1fffdf:21 3fffdf:22 "
    "7fffeb:23 7fffec:23 1fffe0:21 1fffe1:21 3fffe0:22 1fffe2:21 7fffed:23 3fffe1:22 "
    "7fffee:23 7fffef:23 fffea:20 3fffe2:22 3fffe3:22 3fffe4:22 7ffff0:23 3fffe5:22 "
    "3fffe6:22 7ffff1:23 3ffffe0:26 3ffffe1:26 fffeb:20 7fff1:19 3fffe7:22 7ffff2:23 "
    "3fffe8:22 1ffffec:25 3ffffe2:26 3ffffe3:26 3ffffe4:26 7ffffde:27 7ffffdf:27 "
    "3ffffe5:26 fffff1:24 1ffffed:25 7fff2:19 1fffe3:21 3ffffe6:26 7ffffe0:27 "
    "7ffffe1:27 3ffffe7:26 7ffffe2:27 fffff2:24 1fffe4:21 1fffe5:21 3ffffe8:26 "
    "3ffffe9:26 ffffffd:28 7ffffe3:27 7ffffe4:27 7ffffe5:27 fffec:20 fffff3:24 "
    "fffed:20 1fffe6:21 3fffe9:22 1fffe7:21 1fffe8:21 7ffff3:23 3fffea:22 3fffeb:22 "
    "1ffffee:25 1ffffef:25 fffff4:24 fffff5:24 3ffffea:26 7ffff4:23 3ffffeb:26 "
    "7ffffe6:27 3ffffec:26 3ffffed:26 7ffffe7:27 7ffffe8:27 7ffffe9:27 7ffffea:27 "
    "7ffffeb:27 ffffffe:28 7ffffec:27 7ffffed:27 7ffffee:27 7ffffef:27 7fffff0:27 "
    "3ffffee:26 3fffffff:30"
)
HUFFMAN_EOS: Final = 256
HUFFMAN_SYMBOLS: Final[Mapping[tuple[int, int], int]] = {
    (int(value, 16), int(bits)): symbol
    for symbol, (value, bits) in enumerate(
        entry.split(":") for entry in HUFFMAN_CODES.split()
    )
}
STATIC_TABLE: Final[tuple[tuple[str, str], ...]] = (
    (":authority", ""),
    (":method", "GET"),
    (":method", "POST"),
    (":path", "/"),
    (":path", "/index.html"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "200"),
    (":status", "204"),
    (":status", "206"),
    (":status", "304"),
    (":status", "400"),
    (":status", "404"),
    (":status", "500"),
    ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"),
    ("accept-language", ""),
    ("accept-ranges", ""),
    ("accept", ""),
    ("access-control-allow-origin", ""),
    ("age", ""),
    ("allow", ""),
    ("authorization", ""),
    ("cache-control", ""),
    ("content-disposition", ""),
    ("content-encoding", ""),
    ("content-language", ""),
    ("content-length", ""),
    ("content-location", ""),
    ("content-range", ""),
    ("content-type", ""),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("expect", ""),
    ("expires", ""),
    ("from", ""),
    ("host", ""),
    ("if-match", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("if-range", ""),
    ("if-unmodified-since", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("max-forwards", ""),
    ("proxy-authenticate", ""),
    ("proxy-authorization", ""),
    ("range", ""),
    ("referer", ""),
    ("refresh", ""),
    ("retry-after", ""),
    ("server", ""),
    ("set-cookie", ""),
    ("strict-transport-security", ""),
    ("transfer-encoding", ""),
    ("user-agent", ""),
    ("vary", ""),
    ("via", ""),
    ("www-authenticate", ""),
)
HPACK_ENTRY_OVERHEAD: Final = 32
HPACK_DEFAULT_TABLE_SIZE: Final = 4096


def huffman_decode(data: bytes) -> bytes:
    decoded = bytearray()
    value = 0
    bits = 0
    for byte in data:
        for shift in range(7, -1, -1):
            value = value << 1 | (byte >> shift) & 1
            bits += 1
            symbol = HUFFMAN_SYMBOLS.get((value, bits))
            if symbol is None:
                if bits > 30:
                    raise ParseError("the Huffman code matches no symbol")
                continue
            if symbol == HUFFMAN_EOS:
                raise ParseError("the Huffman string carries EOS")
            decoded.append(symbol)
            value = 0
            bits = 0
    if bits > 7 or value != (1 << bits) - 1:
        raise ParseError("the Huffman string has invalid padding")
    return bytes(decoded)


@dataclass(frozen=True)
class HeaderField:
    name: str
    value: str
    representation: str


@dataclass
class HpackDecoder:
    max_size: int = HPACK_DEFAULT_TABLE_SIZE
    dynamic: list[tuple[str, str]] = field(default_factory=list)
    size_updates: list[int] = field(default_factory=list)

    def entry(self, index: int) -> tuple[str, str]:
        if 1 <= index <= len(STATIC_TABLE):
            return STATIC_TABLE[index - 1]
        offset = index - len(STATIC_TABLE) - 1
        if 0 <= offset < len(self.dynamic):
            return self.dynamic[offset]
        raise ParseError(f"HPACK index {index} is outside the tables")

    def table_size(self) -> int:
        return sum(
            len(name) + len(value) + HPACK_ENTRY_OVERHEAD
            for name, value in self.dynamic
        )

    def evict(self) -> None:
        while self.dynamic and self.table_size() > self.max_size:
            self.dynamic.pop()

    def add(self, name: str, value: str) -> None:
        self.dynamic.insert(0, (name, value))
        self.evict()

    def decode(self, block: bytes) -> list[HeaderField]:
        reader = Reader(block)
        fields: list[HeaderField] = []
        while reader.remaining:
            first = reader.data[reader.offset]
            if first & 0x80:
                name, value = self.entry(hpack_integer(reader, 7))
                fields.append(HeaderField(name, value, "indexed"))
            elif first & 0x40:
                name, value = self.literal(reader, 6)
                self.add(name, value)
                fields.append(HeaderField(name, value, "incremental"))
            elif first & 0x20:
                self.max_size = hpack_integer(reader, 5)
                self.size_updates.append(self.max_size)
                self.evict()
            else:
                representation = "never_indexed" if first & 0x10 else "not_indexed"
                name, value = self.literal(reader, 4)
                fields.append(HeaderField(name, value, representation))
        return fields

    def literal(self, reader: Reader, prefix: int) -> tuple[str, str]:
        index = hpack_integer(reader, prefix)
        name = self.entry(index)[0] if index else hpack_string(reader)
        return name, hpack_string(reader)


def hpack_integer(reader: Reader, prefix: int) -> int:
    limit = (1 << prefix) - 1
    value = reader.uint(1) & limit
    if value < limit:
        return value
    shift = 0
    while True:
        byte = reader.uint(1)
        value += (byte & 0x7F) << shift
        shift += 7
        if not byte & 0x80:
            return value


def hpack_string(reader: Reader) -> str:
    huffman = reader.data[reader.offset] & 0x80
    data = reader.take(hpack_integer(reader, 7))
    return (huffman_decode(data) if huffman else data).decode("latin-1")


H2_PREFACE: Final = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"
H2_FRAME_HEADER: Final = 9
FRAME_NAMES: Final[Mapping[int, str]] = {
    0x0: "DATA",
    0x1: "HEADERS",
    0x2: "PRIORITY",
    0x3: "RST_STREAM",
    0x4: "SETTINGS",
    0x5: "PUSH_PROMISE",
    0x6: "PING",
    0x7: "GOAWAY",
    0x8: "WINDOW_UPDATE",
    0x9: "CONTINUATION",
    0x10: "PRIORITY_UPDATE",
}
SETTING_NAMES: Final[Mapping[int, str]] = {
    0x1: "HEADER_TABLE_SIZE",
    0x2: "ENABLE_PUSH",
    0x3: "MAX_CONCURRENT_STREAMS",
    0x4: "INITIAL_WINDOW_SIZE",
    0x5: "MAX_FRAME_SIZE",
    0x6: "MAX_HEADER_LIST_SIZE",
    0x8: "ENABLE_CONNECT_PROTOCOL",
    0x9: "NO_RFC7540_PRIORITIES",
}
DATA: Final = 0x0
HEADERS: Final = 0x1
PRIORITY: Final = 0x2
RST_STREAM: Final = 0x3
SETTINGS: Final = 0x4
PING: Final = 0x6
GOAWAY: Final = 0x7
WINDOW_UPDATE: Final = 0x8
CONTINUATION: Final = 0x9
PRIORITY_UPDATE: Final = 0x10
END_STREAM: Final = 0x1
ACK: Final = 0x1
END_HEADERS: Final = 0x4
PADDED: Final = 0x8
PRIORITY_FLAG: Final = 0x20
FLAG_NAMES: Final[Mapping[int, Mapping[int, str]]] = {
    DATA: {END_STREAM: "END_STREAM", PADDED: "PADDED"},
    HEADERS: {
        END_STREAM: "END_STREAM",
        END_HEADERS: "END_HEADERS",
        PADDED: "PADDED",
        PRIORITY_FLAG: "PRIORITY",
    },
    SETTINGS: {ACK: "ACK"},
    PING: {ACK: "ACK"},
    CONTINUATION: {END_HEADERS: "END_HEADERS"},
}


@dataclass(frozen=True)
class Frame:
    kind: int
    flags: int
    stream: int
    payload: bytes

    @property
    def flag_names(self) -> list[str]:
        names = FLAG_NAMES.get(self.kind, {})
        return [
            names.get(bit, f"0x{bit:02x}")
            for bit in (1 << shift for shift in range(8))
            if self.flags & bit
        ]


@dataclass
class FrameBuffer:
    pending: bytes = b""

    def feed(self, data: bytes) -> list[Frame]:
        self.pending += data
        frames: list[Frame] = []
        while len(self.pending) >= H2_FRAME_HEADER:
            length = int.from_bytes(self.pending[:3], "big")
            end = H2_FRAME_HEADER + length
            if len(self.pending) < end:
                break
            header = Reader(self.pending[:H2_FRAME_HEADER])
            header.uint(3)
            kind = header.uint(1)
            flags = header.uint(1)
            stream = header.uint(4) & 0x7FFFFFFF
            frames.append(Frame(kind, flags, stream, self.pending[H2_FRAME_HEADER:end]))
            self.pending = self.pending[end:]
        return frames


def frame(kind: int, flags: int, stream: int, payload: bytes = b"") -> bytes:
    return (
        len(payload).to_bytes(3, "big")
        + bytes((kind, flags))
        + stream.to_bytes(4, "big")
        + payload
    )


def settings_payload(settings: Sequence[tuple[int, int]]) -> bytes:
    return b"".join(
        kind.to_bytes(2, "big") + value.to_bytes(4, "big") for kind, value in settings
    )


def hpack_literal(name: str, value: str) -> bytes:
    encoded = b"\x00"
    for text in (name, value):
        data = text.encode("latin-1")
        encoded += hpack_length(len(data)) + data
    return encoded


def hpack_length(length: int) -> bytes:
    if length < 0x7F:
        return bytes((length,))
    remainder = length - 0x7F
    encoded = bytearray((0x7F,))
    while remainder >= 0x80:
        encoded.append(remainder & 0x7F | 0x80)
        remainder >>= 7
    encoded.append(remainder)
    return bytes(encoded)


def unpadded(frame: Frame) -> Reader:
    reader = Reader(frame.payload)
    if frame.flags & PADDED:
        padding = reader.uint(1)
        return Reader(reader.take(reader.remaining - padding))
    return reader


def priority_fields(reader: Reader) -> Record:
    dependency = reader.uint(4)
    return {
        "exclusive": bool(dependency >> 31),
        "depends_on": dependency & 0x7FFFFFFF,
        "weight": reader.uint(1) + 1,
    }


def control_frame_record(frame: Frame, label: Callable[[int], object]) -> Record:
    name = FRAME_NAMES.get(frame.kind, f"0x{frame.kind:02x}")
    record: Record = {"type": name, "flags": frame.flag_names}
    reader = Reader(frame.payload)
    if frame.kind == SETTINGS:
        record["settings"] = [
            [SETTING_NAMES.get(kind, f"0x{kind:x}"), value]
            for kind, value in (
                (reader.uint(2), reader.uint(4)) for _ in range(reader.remaining // 6)
            )
        ]
    elif frame.kind == WINDOW_UPDATE:
        record["stream"] = label(frame.stream)
        record["increment"] = reader.uint(4) & 0x7FFFFFFF
    elif frame.kind == PRIORITY:
        record["stream"] = label(frame.stream)
        record.update(priority_fields(reader))
    elif frame.kind == PRIORITY_UPDATE:
        record["stream"] = label(reader.uint(4) & 0x7FFFFFFF)
        record["priority"] = reader.rest().decode("ascii")
    elif frame.kind == RST_STREAM:
        record["stream"] = label(frame.stream)
        record["error"] = reader.uint(4)
    elif frame.kind == GOAWAY:
        reader.uint(4)
        record["error"] = reader.uint(4)
    elif frame.kind == PING:
        record["length"] = len(frame.payload)
    elif frame.kind == DATA:
        record["stream"] = label(frame.stream)
        record["length"] = len(frame.payload)
    else:
        record["stream"] = label(frame.stream)
        record["length"] = len(frame.payload)
    return record


@dataclass(frozen=True)
class HeaderBlock:
    stream: int
    flags: tuple[str, ...]
    priority: Record | None
    fields: tuple[HeaderField, ...]

    def pseudo(self, name: str) -> str | None:
        for header in self.fields:
            if header.name == name:
                return header.value
        return None


@dataclass
class Http2Connection:
    decoder: HpackDecoder = field(default_factory=HpackDecoder)
    frames: list[Frame] = field(default_factory=list)
    blocks: list[HeaderBlock] = field(default_factory=list)
    pending: tuple[Frame, Record | None, bytes] | None = None

    def receive(self, frame: Frame) -> HeaderBlock | None:
        self.frames.append(frame)
        if frame.kind == HEADERS:
            reader = unpadded(frame)
            priority = priority_fields(reader) if frame.flags & PRIORITY_FLAG else None
            self.pending = (frame, priority, reader.rest())
        elif frame.kind == CONTINUATION and self.pending is not None:
            opened, priority, block = self.pending
            self.pending = (opened, priority, block + frame.payload)
        else:
            return None
        if not frame.flags & END_HEADERS:
            return None
        opened, priority, block = self.pending
        self.pending = None
        decoded = HeaderBlock(
            opened.stream,
            tuple(opened.flag_names),
            priority,
            tuple(self.decoder.decode(block)),
        )
        self.blocks.append(decoded)
        return decoded

    def path_of(self, stream: int) -> str | int:
        for block in self.blocks:
            if block.stream == stream:
                return block.pseudo(":path") or stream
        return stream


def replaced(value: str, replacements: Mapping[str, str]) -> str:
    for old, new in replacements.items():
        value = value.replace(old, new)
    return value


def http2_record(
    connection: Http2Connection, replacements: Mapping[str, str]
) -> Record:
    def label(stream: int) -> object:
        path = connection.path_of(stream)
        return replaced(path, replacements) if isinstance(path, str) else path

    opening: list[Record] = []
    later: list[Record] = []
    started = False
    for received in connection.frames:
        if received.kind in {HEADERS, CONTINUATION}:
            started = True
            continue
        if received.kind == DATA or (
            received.kind in {SETTINGS, PING} and received.flags & ACK
        ):
            continue
        (later if started else opening).append(control_frame_record(received, label))
    requests: dict[str, Record] = {}
    for block in connection.blocks:
        path = replaced(block.pseudo(":path") or "", replacements)
        requests[path] = {
            "flags": list(block.flags),
            "priority": block.priority,
            "headers": [
                [header.name, replaced(header.value, replacements)]
                for header in block.fields
            ],
            "never_indexed": sorted(
                {
                    header.name
                    for header in block.fields
                    if header.representation == "never_indexed"
                }
            ),
        }
    return {
        "opening": opening,
        "requests": requests,
        "later": sorted(later, key=lambda record: repr(sorted(record.items()))),
        "table_size_updates": list(connection.decoder.size_updates),
    }


def _xtime(value: int) -> int:
    value <<= 1
    return (value ^ 0x11B) if value & 0x100 else value


def _rotate_left(value: int, shift: int) -> int:
    return (value << shift | value >> (8 - shift)) & 0xFF


def _aes_sbox() -> tuple[int, ...]:
    box = [0] * 256
    p = q = 1
    while True:
        p = p ^ (p << 1 & 0xFF) ^ (0x1B if p & 0x80 else 0)
        q ^= q << 1
        q ^= q << 2
        q ^= q << 4
        q &= 0xFF
        if q & 0x80:
            q ^= 0x09
        box[p] = (
            q
            ^ _rotate_left(q, 1)
            ^ _rotate_left(q, 2)
            ^ _rotate_left(q, 3)
            ^ _rotate_left(q, 4)
            ^ 0x63
        )
        if p == 1:
            break
    box[0] = 0x63
    return tuple(box)


AES_SBOX: Final = _aes_sbox()


def aes128_round_keys(key: bytes) -> list[list[int]]:
    words = [list(key[index : index + 4]) for index in range(0, 16, 4)]
    constant = 1
    for index in range(4, 44):
        word = list(words[index - 1])
        if index % 4 == 0:
            word = [AES_SBOX[byte] for byte in word[1:] + word[:1]]
            word[0] ^= constant
            constant = _xtime(constant)
        words.append([a ^ b for a, b in zip(words[index - 4], word, strict=True)])
    return [
        [byte for word in words[r * 4 : r * 4 + 4] for byte in word] for r in range(11)
    ]


def _mix_column(column: list[int]) -> list[int]:
    total = column[0] ^ column[1] ^ column[2] ^ column[3]
    return [
        column[index] ^ total ^ _xtime(column[index] ^ column[(index + 1) % 4])
        for index in range(4)
    ]


def aes128_encrypt_block(round_keys: list[list[int]], block: bytes) -> bytes:
    state = [a ^ b for a, b in zip(block, round_keys[0], strict=True)]
    for round_index in range(1, 11):
        state = [AES_SBOX[byte] for byte in state]
        state = [state[(index + 4 * (index % 4)) % 16] for index in range(16)]
        if round_index < 10:
            state = [
                byte
                for column in range(0, 16, 4)
                for byte in _mix_column(state[column : column + 4])
            ]
        state = [a ^ b for a, b in zip(state, round_keys[round_index], strict=True)]
    return bytes(state)


def aes128_ctr(key: bytes, counter_block: bytes, data: bytes) -> bytes:
    round_keys = aes128_round_keys(key)
    prefix = counter_block[:12]
    counter = int.from_bytes(counter_block[12:], "big")
    output = bytearray()
    for start in range(0, len(data), 16):
        stream = aes128_encrypt_block(
            round_keys,
            prefix + ((counter + start // 16) & 0xFFFFFFFF).to_bytes(4, "big"),
        )
        output.extend(a ^ b for a, b in zip(data[start : start + 16], stream))
    return bytes(output)


QUIC_V1: Final = 0x00000001
QUIC_V1_INITIAL_SALT: Final = bytes.fromhex("38762cf7f55934b34d179ae6a4c80cadccbb7f0a")
GCM_TAG: Final = 16
QUIC_SAMPLE_OFFSET: Final = 4
QUIC_SAMPLE: Final = 16


def hkdf_extract(salt: bytes, material: bytes) -> bytes:
    return hmac.new(salt, material, hashlib.sha256).digest()


def hkdf_expand_label(secret: bytes, label: str, length: int) -> bytes:
    full = b"tls13 " + label.encode()
    info = length.to_bytes(2, "big") + bytes((len(full),)) + full + b"\x00"
    output = b""
    block = b""
    counter = 1
    while len(output) < length:
        block = hmac.new(
            secret, block + info + bytes((counter,)), hashlib.sha256
        ).digest()
        output += block
        counter += 1
    return output[:length]


@dataclass(frozen=True)
class QuicKeys:
    key: bytes
    iv: bytes
    hp: bytes


def client_initial_keys(destination: bytes) -> QuicKeys:
    secret = hkdf_expand_label(
        hkdf_extract(QUIC_V1_INITIAL_SALT, destination), "client in", 32
    )
    return QuicKeys(
        hkdf_expand_label(secret, "quic key", 16),
        hkdf_expand_label(secret, "quic iv", 12),
        hkdf_expand_label(secret, "quic hp", 16),
    )


def header_protection_mask(hp: bytes, sample: bytes) -> bytes:
    return aes128_encrypt_block(aes128_round_keys(hp), sample)


@dataclass(frozen=True)
class QuicPacket:
    version: int
    packet_type: int
    destination: bytes
    source: bytes
    token_length: int
    packet_number_length: int
    plaintext: bytes | None


QUIC_PACKET_TYPES: Final[Mapping[int, str]] = {
    0: "Initial",
    1: "0-RTT",
    2: "Handshake",
    3: "Retry",
}


def quic_packets(datagram: bytes) -> Iterator[QuicPacket]:
    remaining = datagram
    while remaining and remaining[0] & 0x80:
        reader = Reader(remaining)
        first = reader.uint(1)
        version = reader.uint(4)
        destination = reader.vector(1)
        source = reader.vector(1)
        packet_type = first >> 4 & 0x3
        if version != QUIC_V1 or packet_type != 0:
            yield QuicPacket(version, packet_type, destination, source, 0, 0, None)
            return
        token_length = len(reader.varint_vector())
        length = reader.varint()
        start = reader.offset
        end = start + length
        keys = client_initial_keys(destination)
        mask = header_protection_mask(
            keys.hp,
            remaining[
                start + QUIC_SAMPLE_OFFSET : start + QUIC_SAMPLE_OFFSET + QUIC_SAMPLE
            ],
        )
        number_length = ((first ^ mask[0]) & 0x3) + 1
        number = bytes(
            a ^ b
            for a, b in zip(
                remaining[start : start + number_length], mask[1:], strict=False
            )
        )
        nonce = bytes(
            a ^ b
            for a, b in zip(
                keys.iv, int.from_bytes(number, "big").to_bytes(12, "big"), strict=True
            )
        )
        ciphertext = remaining[start + number_length : end - GCM_TAG]
        yield QuicPacket(
            version,
            packet_type,
            destination,
            source,
            token_length,
            number_length,
            aes128_ctr(keys.key, nonce + (2).to_bytes(4, "big"), ciphertext),
        )
        remaining = remaining[end:]


QUIC_PADDING: Final = 0x00
QUIC_PING: Final = 0x01
QUIC_ACK: Final = 0x02
QUIC_ACK_ECN: Final = 0x03
QUIC_CRYPTO: Final = 0x06
QUIC_CONNECTION_CLOSE: Final = 0x1C


def quic_frames(plaintext: bytes) -> Iterator[tuple[str, int, bytes]]:
    reader = Reader(plaintext)
    while reader.remaining:
        kind = reader.varint()
        if kind == QUIC_PADDING:
            continue
        if kind == QUIC_PING:
            yield ("PING", 0, b"")
        elif kind == QUIC_CRYPTO:
            offset = reader.varint()
            yield ("CRYPTO", offset, reader.varint_vector())
        elif kind in {QUIC_ACK, QUIC_ACK_ECN}:
            reader.varint()
            reader.varint()
            ranges = reader.varint()
            reader.varint()
            for _ in range(ranges * 2):
                reader.varint()
            if kind == QUIC_ACK_ECN:
                for _ in range(3):
                    reader.varint()
            yield ("ACK", 0, b"")
        elif kind == QUIC_CONNECTION_CLOSE:
            yield ("CONNECTION_CLOSE", 0, b"")
            return
        else:
            raise ParseError(f"QUIC frame 0x{kind:x} in an Initial packet")


def quic_crypto_stream(chunks: Sequence[tuple[int, bytes]]) -> bytes:
    assembled = b""
    for offset, data in sorted(chunks):
        if offset > len(assembled):
            break
        assembled += data[len(assembled) - offset :]
    return assembled


INITIAL_DESTINATION_LENGTHS: Final = range(8, 21)
INITIAL_DESTINATION_LENGTHS_SHOWN: Final = (
    f"{INITIAL_DESTINATION_LENGTHS.start}..{INITIAL_DESTINATION_LENGTHS.stop - 1}"
)


def initial_destination_length(destination: bytes) -> object:
    if len(destination) in INITIAL_DESTINATION_LENGTHS:
        return INITIAL_DESTINATION_LENGTHS_SHOWN
    return len(destination)


def quic_record(datagrams: Sequence[bytes]) -> Record:
    chunks: list[tuple[int, bytes]] = []
    packets: list[Record] = []
    destination: bytes | None = None
    for datagram in datagrams:
        for packet in quic_packets(datagram):
            if destination is None:
                destination = packet.destination
            if packet.destination != destination:
                continue
            frames: list[str] = []
            if packet.plaintext is not None:
                for name, offset, data in quic_frames(packet.plaintext):
                    frames.append(name)
                    if name == "CRYPTO":
                        chunks.append((offset, data))
            packets.append(
                {
                    "version": f"0x{packet.version:08x}",
                    "type": QUIC_PACKET_TYPES[packet.packet_type],
                    "destination_length": initial_destination_length(
                        packet.destination
                    ),
                    "source_length": len(packet.source),
                    "token_length": packet.token_length,
                    "frames": sorted(set(frames)),
                    "datagram_length": len(datagram),
                }
            )
        message = handshake_message(quic_crypto_stream(chunks))
        if message is not None:
            break
    else:
        message = None
    return {
        "packets": packets,
        "tls": None
        if message is None
        else tls_record(parse_client_hello(message), QUIC),
    }


def differences(
    reference: object, candidate: object, path: str = ""
) -> list[Difference]:
    if isinstance(reference, dict) and isinstance(candidate, dict):
        found: list[Difference] = []
        keys = list(reference) + [key for key in candidate if key not in reference]
        for key in keys:
            child = f"{path}.{key}" if path else str(key)
            if key not in candidate:
                found.append((child, reference[key], None))
            elif key not in reference:
                found.append((child, None, candidate[key]))
            else:
                found.extend(differences(reference[key], candidate[key], child))
        return found
    if isinstance(reference, list) and isinstance(candidate, list):
        if len(reference) != len(candidate):
            return [(path, reference, candidate)]
        found = []
        for index, (left, right) in enumerate(zip(reference, candidate, strict=True)):
            found.extend(differences(left, right, f"{path}[{index}]"))
        return found
    return [] if reference == candidate else [(path, reference, candidate)]
