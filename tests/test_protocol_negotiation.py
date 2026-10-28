from __future__ import annotations

import unittest
from typing import cast

from live_web.protocol import (
    BROKER_PROTOCOL_RANGE,
    PROTOCOL_MAJOR,
    SUPPORTED_MINORS,
    Handshake,
    ProtocolError,
    ProtocolRange,
    ProtocolVersion,
    negotiate,
    negotiate_handshake,
)


class NegotiationTests(unittest.TestCase):
    def test_selects_highest_common_minor(self) -> None:
        client = ProtocolRange(1, frozenset({0, 1}))
        broker = ProtocolRange(1, frozenset({0, 1, 2}))

        self.assertEqual(negotiate(client, broker), ProtocolVersion(1, 1))

    def test_older_client_is_accepted_at_its_own_minor(self) -> None:
        client = ProtocolRange(1, frozenset({0}))
        broker = ProtocolRange(1, frozenset({0, 1}))

        self.assertEqual(negotiate(client, broker), ProtocolVersion(1, 0))

    def test_major_mismatch_is_incompatible(self) -> None:
        client = ProtocolRange(2, frozenset({0}))

        with self.assertRaises(ProtocolError) as caught:
            negotiate(client, BROKER_PROTOCOL_RANGE)

        self.assertEqual(caught.exception.code, "incompatible_protocol")

    def test_empty_minor_intersection_is_incompatible(self) -> None:
        client = ProtocolRange(1, frozenset({5}))
        broker = ProtocolRange(1, frozenset({0, 1}))

        with self.assertRaises(ProtocolError) as caught:
            negotiate(client, broker)

        self.assertEqual(caught.exception.code, "incompatible_protocol")

    def test_shipped_broker_range_is_v1(self) -> None:
        self.assertEqual(PROTOCOL_MAJOR, 1)
        self.assertIn(0, SUPPORTED_MINORS)
        self.assertEqual(
            BROKER_PROTOCOL_RANGE, ProtocolRange(PROTOCOL_MAJOR, SUPPORTED_MINORS)
        )

    def test_handshake_negotiates_before_any_request(self) -> None:
        hello = {
            "type": "hello",
            "protocol": {"major": 1, "minors": [0]},
            "role": "events",
            "credential": "synthetic-credential-not-secret",
        }
        handshake = Handshake.parse(hello)

        self.assertEqual(
            negotiate_handshake(handshake, BROKER_PROTOCOL_RANGE), ProtocolVersion(1, 0)
        )

    def test_incompatible_handshake_fails_before_any_request(self) -> None:
        hello = {
            "type": "hello",
            "protocol": {"major": 2, "minors": [0]},
            "role": "command",
            "credential": "synthetic-credential-not-secret",
        }
        handshake = Handshake.parse(hello)

        with self.assertRaises(ProtocolError) as caught:
            negotiate_handshake(handshake, BROKER_PROTOCOL_RANGE)

        self.assertEqual(caught.exception.code, "incompatible_protocol")

    def test_incompatible_protocol_error_carries_detail(self) -> None:
        with self.assertRaises(ProtocolError) as caught:
            negotiate(ProtocolRange(3, frozenset({0})), BROKER_PROTOCOL_RANGE)

        message = caught.exception.to_message()
        self.assertEqual(message["type"], "error")
        self.assertEqual(
            cast("dict[str, object]", message["error"])["code"], "incompatible_protocol"
        )
        self.assertTrue(caught.exception.detail)


if __name__ == "__main__":
    unittest.main()
