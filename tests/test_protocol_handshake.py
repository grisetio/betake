from __future__ import annotations

import unittest

from live_web.protocol import (
    ConnectionRole,
    Handshake,
    HandshakeResult,
    ProtocolViolation,
)
from live_web.registry import Authority


def hello_message() -> dict[str, object]:
    return {
        "type": "hello",
        "protocol": {"major": 1, "minors": [0]},
        "role": "command",
        "credential": "synthetic-credential-not-secret",
    }


def welcome_message() -> dict[str, object]:
    return {
        "type": "welcome",
        "protocol": {"major": 1, "minor": 0},
        "broker_instance_id": "broker-instance-1",
        "principal": "ws-research",
        "authority": "workspace",
        "workspace": {"id": "ws-research"},
    }


class HandshakeTests(unittest.TestCase):
    def test_parses_command_and_event_hello(self) -> None:
        for role in ("command", "events"):
            with self.subTest(role=role):
                message = hello_message()
                message["role"] = role

                handshake = Handshake.parse(message)

                self.assertEqual(handshake.role, ConnectionRole(role))
                self.assertEqual(handshake.major, 1)
                self.assertEqual(handshake.minors, frozenset({0}))
                self.assertEqual(
                    handshake.credential, "synthetic-credential-not-secret"
                )
                self.assertIsNone(handshake.client)
                self.assertIsNone(handshake.package_version)

    def test_representation_does_not_expose_credential(self) -> None:
        handshake = Handshake.parse(hello_message())

        self.assertNotIn("synthetic-credential-not-secret", repr(handshake))

    def test_optional_client_diagnostics_are_kept(self) -> None:
        message = hello_message()
        message["client"] = "research-agent"
        message["package_version"] = "0.1.0"

        handshake = Handshake.parse(message)

        self.assertEqual(handshake.client, "research-agent")
        self.assertEqual(handshake.package_version, "0.1.0")

    def test_unknown_optional_hello_fields_are_ignored(self) -> None:
        message = hello_message()
        message["future_optional_field"] = {"added_in_minor": 1}

        handshake = Handshake.parse(message)

        self.assertEqual(handshake.role, ConnectionRole.COMMAND)

    def test_structurally_invalid_hello_is_rejected(self) -> None:
        base = hello_message()
        cases: dict[str, dict[str, object]] = {
            "missing protocol": {k: v for k, v in base.items() if k != "protocol"},
            "protocol not an object": {**base, "protocol": [1, [0]]},
            "unknown role": {**base, "role": "control"},
            "missing role": {k: v for k, v in base.items() if k != "role"},
            "empty credential": {**base, "credential": ""},
            "non-string credential": {**base, "credential": 7},
            "non-integer major": {**base, "protocol": {"major": "1", "minors": [0]}},
            "non-positive major": {**base, "protocol": {"major": 0, "minors": [0]}},
            "minors not a list": {**base, "protocol": {"major": 1, "minors": 0}},
            "non-integer minor": {**base, "protocol": {"major": 1, "minors": ["0"]}},
            "negative minor": {**base, "protocol": {"major": 1, "minors": [-1]}},
        }

        for label, message in cases.items():
            with self.subTest(case=label):
                with self.assertRaises(ProtocolViolation) as caught:
                    Handshake.parse(message)

                self.assertEqual(caught.exception.reason, "invalid_handshake")

    def test_wrong_message_type_is_rejected(self) -> None:
        message = hello_message()
        message["type"] = "request"

        with self.assertRaises(ProtocolViolation) as caught:
            Handshake.parse(message)

        self.assertEqual(caught.exception.reason, "invalid_handshake")


class HandshakeResultTests(unittest.TestCase):
    def test_parses_welcome(self) -> None:
        result = HandshakeResult.parse(welcome_message())

        self.assertEqual(result.major, 1)
        self.assertEqual(result.minor, 0)
        self.assertEqual(result.broker_instance_id, "broker-instance-1")
        self.assertEqual(result.principal, "ws-research")
        self.assertIs(result.authority, Authority.WORKSPACE)
        self.assertEqual(result.workspace_id, "ws-research")

    def test_administrator_welcome_has_no_workspace_scope(self) -> None:
        message = welcome_message()
        message["authority"] = "administrator"
        message["workspace"] = None

        result = HandshakeResult.parse(message)

        self.assertIs(result.authority, Authority.ADMINISTRATOR)
        self.assertIsNone(result.workspace_id)

    def test_unknown_optional_welcome_fields_are_ignored(self) -> None:
        message = welcome_message()
        message["future_capability"] = {"added_in_minor": 1}

        result = HandshakeResult.parse(message)

        self.assertEqual(result.minor, 0)

    def test_invalid_welcome_is_rejected(self) -> None:
        cases: dict[str, object] = {
            "missing broker instance": {"broker_instance_id": None},
            "unknown authority": {"authority": "root"},
            "workspace authority without scope": {"workspace": None},
            "workspace without id": {"workspace": {}},
            "administrator with workspace scope": {
                "authority": "administrator",
                "workspace": {"id": "ws-research"},
            },
            "non-integer selected minor": {"protocol": {"major": 1, "minor": "0"}},
            "non-positive selected major": {"protocol": {"major": 0, "minor": 0}},
            "negative selected minor": {"protocol": {"major": 1, "minor": -1}},
        }
        for label, overrides in cases.items():
            with self.subTest(case=label):
                message = dict(welcome_message())
                assert isinstance(overrides, dict)
                message.update(overrides)

                with self.assertRaises(ProtocolViolation) as caught:
                    HandshakeResult.parse(message)

                self.assertEqual(caught.exception.reason, "invalid_handshake")


if __name__ == "__main__":
    unittest.main()
