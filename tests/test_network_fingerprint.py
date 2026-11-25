from __future__ import annotations

import hashlib
import socket
import ssl
import tempfile
import unittest
from collections.abc import Sequence
from pathlib import Path
from typing import Final, cast

from tests.hang_guard import HANG_GUARD_SECONDS
from tests.network_fingerprint import (
    CONTINUATION,
    END_HEADERS,
    END_STREAM,
    GREASE,
    H2_PREFACE,
    HEADERS,
    PRIORITY_FLAG,
    PRIORITY_UPDATE,
    QUIC,
    SETTINGS,
    VARIES,
    WINDOW_UPDATE,
    FrameBuffer,
    HeaderField,
    HpackDecoder,
    Http2Connection,
    Record,
    aes128_ctr,
    aes128_encrypt_block,
    aes128_round_keys,
    client_initial_keys,
    differences,
    first_handshake_message,
    frame,
    header_protection_mask,
    hpack_literal,
    http2_record,
    huffman_decode,
    ja3,
    ja4,
    parse_client_hello,
    quic_record,
    settings_payload,
    tls_record,
)
from tests.network_fingerprint_fixture import (
    DONE,
    LOOPBACK,
    ORIGIN_PLACEHOLDER,
    OVERRIDE_FILE,
    fingerprint_server,
    override_line,
)

CHROME_CIPHERS: Final = (
    0x1301,
    0x1302,
    0x1303,
    0xC02B,
    0xC02F,
    0xC02C,
    0xC030,
    0xCCA9,
    0xCCA8,
    0xC013,
    0xC014,
    0x009C,
    0x009D,
    0x002F,
    0x0035,
)
CHROME_SIGNATURE_ALGORITHMS: Final = (
    0x0403,
    0x0804,
    0x0401,
    0x0503,
    0x0805,
    0x0501,
    0x0806,
    0x0601,
)
GREASE_VALUES: Final = (0x0A0A, 0x3A3A, 0xFAFA)


def u16(value: int) -> bytes:
    return value.to_bytes(2, "big")


def vector(data: bytes, size: int) -> bytes:
    return len(data).to_bytes(size, "big") + data


def u16_vector(values: Sequence[int], size: int) -> bytes:
    return vector(b"".join(u16(value) for value in values), size)


def extension(kind: int, data: bytes = b"") -> bytes:
    return u16(kind) + vector(data, 2)


def key_share(*groups: tuple[int, int], fill: int = 0) -> bytes:
    return vector(
        b"".join(
            u16(group) + vector(bytes([fill]) * size, 2) for group, size in groups
        ),
        2,
    )


def alpn(*protocols: str) -> bytes:
    return vector(b"".join(vector(protocol.encode(), 1) for protocol in protocols), 2)


def ech_grease(aead: int, config_id: int, fill: int) -> bytes:
    return (
        b"\x00"
        + u16(0x0001)
        + u16(aead)
        + bytes([config_id])
        + vector(bytes([fill]) * 32, 2)
        + vector(bytes([fill]) * 144, 2)
    )


def client_hello(
    extensions: Sequence[bytes],
    *,
    ciphers: Sequence[int] = (0x1301, 0x1303, 0x1302),
    random: bytes = bytes(32),
    session_id: bytes = bytes(32),
) -> bytes:
    body = (
        u16(0x0303)
        + random
        + vector(session_id, 1)
        + u16_vector(ciphers, 2)
        + vector(b"\x00", 1)
        + vector(b"".join(extensions), 2)
    )
    return b"\x01" + len(body).to_bytes(3, "big") + body


def tls_records(message: bytes, size: int) -> bytes:
    return b"".join(
        b"\x16\x03\x01" + vector(message[start : start + size], 2)
        for start in range(0, len(message), size)
    )


def chrome_hello(grease: int, random: bytes = bytes(32)) -> bytes:
    return client_hello(
        [
            extension(grease),
            extension(0x0000, vector(b"\x00" + vector(b"example.com", 2), 2)),
            extension(0x0017),
            extension(0xFF01, b"\x00"),
            extension(0x000A, u16_vector((grease, 0x001D, 0x0017, 0x0018), 2)),
            extension(0x000B, vector(b"\x00", 1)),
            extension(0x0023),
            extension(0x0010, alpn("h2", "http/1.1")),
            extension(0x0005, b"\x01\x00\x00\x00\x00"),
            extension(0x000D, u16_vector(CHROME_SIGNATURE_ALGORITHMS, 2)),
            extension(0x0012),
            extension(0x0033, key_share((grease, 1), (0x001D, 32), fill=random[0])),
            extension(0x002D, vector(b"\x01", 1)),
            extension(0x002B, u16_vector((grease, 0x0304, 0x0303), 1)),
            extension(0x001B, u16_vector((0x0002,), 1)),
            extension(0x4469, bytes.fromhex("0003026832")),
            extension(0x0015, bytes(40)),
            extension(grease, b"\x00"),
        ],
        ciphers=(grease, *CHROME_CIPHERS),
        random=random,
    )


class TlsClientHelloTests(unittest.TestCase):
    def test_ja4_matches_the_published_chrome_example(self) -> None:
        hello = parse_client_hello(chrome_hello(0x0A0A))

        self.assertEqual("t13d1516h2_8daaf6152771_e5627efa2ab1", ja4(hello))

    def test_ja3_leaves_grease_out(self) -> None:
        hello = parse_client_hello(chrome_hello(0x0A0A))

        self.assertEqual(
            "771,"
            + "-".join(str(value) for value in CHROME_CIPHERS)
            + ",0-23-65281-10-11-35-16-5-13-18-51-45-43-27-17513-21,29-23-24,0",
            ja3(hello),
        )

    def test_grease_values_and_random_bytes_do_not_change_the_record(self) -> None:
        records = [
            tls_record(parse_client_hello(chrome_hello(grease, bytes([index]) * 32)))
            for index, grease in enumerate(GREASE_VALUES)
        ]

        for record in records[1:]:
            self.assertEqual([], differences(records[0], record))
        hello = cast("Record", records[0]["client_hello"])
        self.assertEqual(GREASE, cast("list[str]", hello["cipher_suites"])[0])
        self.assertEqual(
            {"type": GREASE, "length": 0},
            cast("list[Record]", hello["extensions"])[0],
        )

    def test_the_record_keeps_order_and_contents(self) -> None:
        record = tls_record(
            parse_client_hello(
                client_hello(
                    [
                        extension(0x000A, u16_vector((0x11EC, 0x001D), 2)),
                        extension(0x0033, key_share((0x11EC, 1216), (0x001D, 32))),
                        extension(0x0010, alpn("h2", "http/1.1")),
                        extension(0x001C, u16(16385)),
                    ]
                )
            )
        )

        hello = cast("Record", record["client_hello"])
        self.assertEqual(["0x1301", "0x1303", "0x1302"], hello["cipher_suites"])
        self.assertEqual(32, hello["session_id_length"])
        self.assertEqual(
            [
                {
                    "type": "0x000a",
                    "name": "supported_groups",
                    "data": ["0x11ec", "0x001d"],
                },
                {
                    "type": "0x0033",
                    "name": "key_share",
                    "data": [
                        {"group": "0x11ec", "length": 1216},
                        {"group": "0x001d", "length": 32},
                    ],
                },
                {
                    "type": "0x0010",
                    "name": "application_layer_protocol_negotiation",
                    "data": ["h2", "http/1.1"],
                },
                {"type": "0x001c", "name": "record_size_limit", "data": 16385},
            ],
            hello["extensions"],
        )

    def test_a_reordered_extension_is_a_difference(self) -> None:
        first = extension(0x0017)
        second = extension(0xFF01, b"\x00")

        found = differences(
            tls_record(parse_client_hello(client_hello([first, second]))),
            tls_record(parse_client_hello(client_hello([second, first]))),
        )

        self.assertIn("client_hello.extensions[0].type", [path for path, *_ in found])

    def test_ech_grease_keeps_its_shape_and_drops_its_random_choices(self) -> None:
        records = [
            tls_record(
                parse_client_hello(
                    client_hello([extension(0xFE0D, ech_grease(aead, index, index))])
                )
            )
            for index, aead in enumerate((0x0001, 0x0003))
        ]
        other = tls_record(
            parse_client_hello(client_hello([extension(0xFE0D, ech_grease(2, 0, 0))]))
        )

        self.assertEqual([], differences(records[0], records[1]))
        self.assertEqual(
            [
                (
                    "client_hello.extensions[0].data.aead",
                    "0x0001|0x0003",
                    "0x0002",
                )
            ],
            differences(records[0], other),
        )

    def test_a_client_hello_across_records_is_reassembled(self) -> None:
        message = chrome_hello(0x0A0A)

        self.assertIsNone(first_handshake_message(tls_records(message, 100)[:150]))
        self.assertEqual(message, first_handshake_message(tls_records(message, 100)))


class HpackTests(unittest.TestCase):
    def test_huffman_decoding_matches_rfc_7541(self) -> None:
        self.assertEqual(
            b"www.example.com",
            huffman_decode(bytes.fromhex("f1e3c2e5f23a6ba0ab90f4ff")),
        )

    def test_the_rfc_7541_request_examples_decode_in_sequence(self) -> None:
        decoder = HpackDecoder()
        blocks = (
            "828684418cf1e3c2e5f23a6ba0ab90f4ff",
            "828684be5886a8eb10649cbf",
            "828785bf408825a849e95ba97d7f8925a849e95bb8e8b4bf",
        )

        decoded = [
            [
                (field.name, field.value)
                for field in decoder.decode(bytes.fromhex(block))
            ]
            for block in blocks
        ]

        common = [(":method", "GET"), (":scheme", "http"), (":path", "/")]
        authority = (":authority", "www.example.com")
        self.assertEqual(
            [
                [*common, authority],
                [*common, authority, ("cache-control", "no-cache")],
                [
                    (":method", "GET"),
                    (":scheme", "https"),
                    (":path", "/index.html"),
                    authority,
                    ("custom-key", "custom-value"),
                ],
            ],
            decoded,
        )
        self.assertEqual(164, decoder.table_size())

    def test_never_indexed_fields_are_marked(self) -> None:
        self.assertEqual(
            [HeaderField("password", "secret", "never_indexed")],
            HpackDecoder().decode(bytes.fromhex("100870617373776f726406736563726574")),
        )


def request_block(path: str, authority: str) -> bytes:
    return b"".join(
        hpack_literal(name, value)
        for name, value in (
            (":method", "GET"),
            (":path", path),
            (":authority", authority),
            (":scheme", "https"),
            ("referer", f"https://{authority}/netfp/page"),
        )
    )


class Http2Tests(unittest.TestCase):
    def test_frames_are_split_however_the_bytes_arrive(self) -> None:
        data = frame(SETTINGS, 0, 0, settings_payload([(1, 65536)])) + frame(
            WINDOW_UPDATE, 0, 0, (12517377).to_bytes(4, "big")
        )
        buffer = FrameBuffer()

        frames = [
            *buffer.feed(data[:5]),
            *buffer.feed(data[5:20]),
            *buffer.feed(data[20:]),
        ]

        self.assertEqual([SETTINGS, WINDOW_UPDATE], [found.kind for found in frames])

    def test_the_record_separates_the_opening_from_requests(self) -> None:
        authority = f"{LOOPBACK}:4433"
        block = request_block("/netfp/page", authority)
        priority = (0).to_bytes(4, "big") + bytes([41])
        frames = (
            frame(
                SETTINGS,
                0,
                0,
                settings_payload([(1, 65536), (2, 0), (4, 131072), (5, 16384)]),
            )
            + frame(WINDOW_UPDATE, 0, 0, (12517377).to_bytes(4, "big"))
            + frame(HEADERS, END_STREAM | PRIORITY_FLAG, 1, priority + block[:10])
            + frame(CONTINUATION, END_HEADERS, 1, block[10:])
            + frame(PRIORITY_UPDATE, 0, 0, (1).to_bytes(4, "big") + b"u=1")
        )
        connection = Http2Connection()
        for received in FrameBuffer().feed(frames):
            connection.receive(received)

        record = http2_record(
            connection,
            {f"https://{authority}": ORIGIN_PLACEHOLDER, authority: ORIGIN_PLACEHOLDER},
        )

        self.assertEqual(
            {
                "opening": [
                    {
                        "type": "SETTINGS",
                        "flags": [],
                        "settings": [
                            ["HEADER_TABLE_SIZE", 65536],
                            ["ENABLE_PUSH", 0],
                            ["INITIAL_WINDOW_SIZE", 131072],
                            ["MAX_FRAME_SIZE", 16384],
                        ],
                    },
                    {
                        "type": "WINDOW_UPDATE",
                        "flags": [],
                        "stream": 0,
                        "increment": 12517377,
                    },
                ],
                "requests": {
                    "/netfp/page": {
                        "flags": ["END_STREAM", "PRIORITY"],
                        "priority": {
                            "exclusive": False,
                            "depends_on": 0,
                            "weight": 42,
                        },
                        "headers": [
                            [":method", "GET"],
                            [":path", "/netfp/page"],
                            [":authority", ORIGIN_PLACEHOLDER],
                            [":scheme", "https"],
                            ["referer", f"{ORIGIN_PLACEHOLDER}/netfp/page"],
                        ],
                        "never_indexed": [],
                    }
                },
                "later": [
                    {
                        "type": "PRIORITY_UPDATE",
                        "flags": [],
                        "stream": "/netfp/page",
                        "priority": "u=1",
                    }
                ],
                "table_size_updates": [],
            },
            record,
        )


def protected_initial(
    destination: bytes, crypto_frames: Sequence[tuple[int, bytes]], number: int
) -> bytes:
    keys = client_initial_keys(destination)
    plaintext = b"".join(
        b"\x06" + varint(offset) + varint(len(data)) + data
        for offset, data in crypto_frames
    )
    plaintext += bytes(1200 - len(destination) - len(plaintext))
    number_bytes = number.to_bytes(4, "big")
    nonce = bytes(
        a ^ b for a, b in zip(keys.iv, number.to_bytes(12, "big"), strict=True)
    )
    sealed = aes128_ctr(keys.key, nonce + (2).to_bytes(4, "big"), plaintext) + bytes(16)
    header = (
        b"\xc3"
        + (1).to_bytes(4, "big")
        + vector(destination, 1)
        + vector(b"\x01\x02\x03", 1)
        + varint(0)
        + (0x4000 | len(number_bytes) + len(sealed)).to_bytes(2, "big")
    )
    mask = header_protection_mask(keys.hp, sealed[:16])
    return (
        bytes([header[0] ^ mask[0] & 0x0F])
        + header[1:]
        + bytes(a ^ b for a, b in zip(number_bytes, mask[1:5], strict=True))
        + sealed
    )


def varint(value: int) -> bytes:
    if value < 0x40:
        return bytes([value])
    return (0x4000 | value).to_bytes(2, "big")


def quic_hello(order: Sequence[int]) -> bytes:
    extensions = {
        0x0017: extension(0x0017),
        0xFF01: extension(0xFF01, b"\x00"),
        0x0010: extension(0x0010, alpn("h3")),
        0x002B: extension(0x002B, u16_vector((0x0304,), 1)),
    }
    return client_hello([extensions[kind] for kind in order], session_id=b"")


class QuicInitialTests(unittest.TestCase):
    def test_aes_matches_fips_197(self) -> None:
        self.assertEqual(
            "69c4e0d86a7b0430d8cdb78070b4c55a",
            aes128_encrypt_block(
                aes128_round_keys(bytes(range(16))),
                bytes.fromhex("00112233445566778899aabbccddeeff"),
            ).hex(),
        )

    def test_initial_keys_and_mask_match_rfc_9001(self) -> None:
        keys = client_initial_keys(bytes.fromhex("8394c8f03e515708"))

        self.assertEqual("1f369613dd76d5467730efcbe3b1a22d", keys.key.hex())
        self.assertEqual("fa044b2f42a3fd3b46fb255c", keys.iv.hex())
        self.assertEqual("9f50449e04a0e810283a1e9933adedd2", keys.hp.hex())
        self.assertEqual(
            "437b9aec36",
            header_protection_mask(
                keys.hp, bytes.fromhex("d1b1c98dd7689fb8ec11d242b123dc9b")
            )[:5].hex(),
        )

    def test_a_split_client_hello_is_read_from_the_first_flight(self) -> None:
        hello = quic_hello((0x0017, 0xFF01, 0x0010, 0x002B))
        destination = bytes(range(8))
        first = protected_initial(destination, [(40, hello[40:])], 0)
        second = protected_initial(destination, [(0, hello[:40])], 1)

        record = quic_record([first, second, first])

        packets = cast("list[Record]", record["packets"])
        self.assertEqual(2, len(packets))
        self.assertEqual(
            {
                "version": "0x00000001",
                "type": "Initial",
                "destination_length": "8..20",
                "source_length": 3,
                "token_length": 0,
                "frames": ["CRYPTO"],
                "datagram_length": len(first),
            },
            packets[0],
        )
        self.assertEqual(tls_record(parse_client_hello(hello), QUIC), record["tls"])

    def test_permuted_extensions_and_initial_connection_ids_are_normalised(
        self,
    ) -> None:
        records = [
            quic_record([protected_initial(bytes(length), [(0, quic_hello(order))], 0)])
            for length, order in (
                (8, (0x0017, 0xFF01, 0x0010, 0x002B)),
                (20, (0x002B, 0x0010, 0xFF01, 0x0017)),
            )
        ]

        self.assertEqual([], differences(records[0], records[1]))
        self.assertEqual(VARIES, cast("Record", records[0]["tls"])["ja3"])


class DifferencesTests(unittest.TestCase):
    def test_paths_name_each_difference(self) -> None:
        self.assertEqual(
            [
                ("a.b[1]", 2, 3),
                ("a.c", [1], [1, 2]),
                ("d", "x", None),
                ("e", None, "y"),
            ],
            differences(
                {"a": {"b": [1, 2], "c": [1]}, "d": "x"},
                {"a": {"b": [1, 3], "c": [1, 2]}, "e": "y"},
            ),
        )


def http2_request(server_port: int, path: str) -> bytes:
    return (
        H2_PREFACE
        + frame(SETTINGS, 0, 0, settings_payload([(4, 131072)]))
        + frame(
            HEADERS,
            END_STREAM | END_HEADERS,
            1,
            request_block(path, f"{LOOPBACK}:{server_port}"),
        )
    )


class FingerprintServerTests(unittest.TestCase):
    def client(self, cafile: Path, protocols: Sequence[str]) -> ssl.SSLContext:
        context = ssl.create_default_context(cafile=cafile)
        context.set_alpn_protocols(list(protocols))
        return context

    def test_a_page_request_is_captured_from_its_client_hello_on(self) -> None:
        with fingerprint_server() as server:
            context = self.client(server.certificate.certificate, ["h2"])
            with (
                socket.create_connection((LOOPBACK, server.port)) as raw,
                context.wrap_socket(raw, server_hostname=LOOPBACK) as tls,
            ):
                presented = tls.getpeercert(binary_form=True)
                tls.sendall(http2_request(server.port, DONE))
                server.wait_for(DONE, HANG_GUARD_SECONDS)
            record = server.capture()

        assert presented is not None
        digest = hashlib.sha256(presented).hexdigest().upper()
        self.assertEqual(
            ":".join(digest[index : index + 2] for index in range(0, 64, 2)),
            server.certificate.sha256,
        )
        self.assertEqual([DONE], record["served"])
        [connection] = cast("list[Record]", record["connections"])
        self.assertEqual("h2", connection["alpn"])
        tls_part = cast("Record", connection["tls"])
        extensions = cast(
            "list[Record]", cast("Record", tls_part["client_hello"])["extensions"]
        )
        self.assertIn(
            ["h2"],
            [entry["data"] for entry in extensions if entry["type"] == "0x0010"],
        )
        http2 = cast("Record", connection["http2"])
        request = cast("dict[str, Record]", http2["requests"])[DONE]
        self.assertIn(
            [":authority", ORIGIN_PLACEHOLDER], cast("list[object]", request["headers"])
        )

    def test_connections_that_request_no_fixture_path_are_left_out(self) -> None:
        with fingerprint_server() as server:
            context = self.client(server.certificate.certificate, ["http/1.1"])
            with (
                socket.create_connection((LOOPBACK, server.port)) as raw,
                context.wrap_socket(raw, server_hostname=LOOPBACK) as tls,
            ):
                tls.sendall(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
                self.assertIn(b"404 Not Found", tls.recv(4096))
            record = server.capture()

        self.assertEqual({"connections": [], "served": [], "quic": None}, record)

    def test_the_profile_trusts_only_the_servers_port(self) -> None:
        with fingerprint_server() as server, tempfile.TemporaryDirectory() as profile:
            server.trust_in(Path(profile))

            self.assertEqual(
                override_line(server.port, server.certificate.sha256),
                (Path(profile) / OVERRIDE_FILE).read_text(encoding="utf-8"),
            )
        self.assertEqual(
            f"{LOOPBACK}:4433:\tOID.2.16.840.1.101.3.4.2.1\tAB:CD\t\n",
            override_line(4433, "AB:CD"),
        )


if __name__ == "__main__":
    unittest.main()
