from __future__ import annotations

import unittest

from live_web.protocol import (
    ConnectionRole,
    Handshake,
    HandshakeResult,
    ProtocolError,
    ProtocolViolation,
)
from live_web.registry import Authority


def hello_message() -> dict[str, object]:
    return {
        "type": "hello",
        "protocol": {"major": 1, "minors": [0]},
        "role": "command",
    }


def administrator_hello_message() -> dict[str, object]:
    return {**hello_message(), "credential": "synthetic-credential-not-secret"}


def welcome_message() -> dict[str, object]:
    return {
        "type": "welcome",
        "protocol": {"major": 1, "minor": 0},
        "broker_instance_id": "broker-instance-1",
        "principal": "session-research",
        "authority": "session",
        "session": {"id": "session-research"},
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
                self.assertIsNone(handshake.credential)
                self.assertIsNone(handshake.session)
                self.assertIsNone(handshake.client)
                self.assertIsNone(handshake.package_version)

    def test_parses_a_named_session(self) -> None:
        message = hello_message()
        message["session"] = "research"

        handshake = Handshake.parse(message)

        self.assertEqual("research", handshake.session)
        self.assertIsNone(handshake.credential)

    def test_parses_an_administrator_hello(self) -> None:
        handshake = Handshake.parse(administrator_hello_message())

        self.assertEqual("synthetic-credential-not-secret", handshake.credential)
        self.assertIsNone(handshake.session)

    def test_credential_and_session_are_mutually_exclusive(self) -> None:
        message = administrator_hello_message()
        message["session"] = "research"

        with self.assertRaises(ProtocolViolation) as caught:
            Handshake.parse(message)

        self.assertEqual(caught.exception.reason, "invalid_handshake")

    def test_invalid_session_values_fail_with_the_stable_code(self) -> None:
        for label, value in {
            "empty": "",
            "too long": "s" * 257,
            "control character": "line\nbreak",
        }.items():
            with self.subTest(case=label):
                message = hello_message()
                message["session"] = value

                with self.assertRaises(ProtocolError) as caught:
                    Handshake.parse(message)

                self.assertEqual("invalid_session", caught.exception.code)

    def test_representation_does_not_expose_credential(self) -> None:
        handshake = Handshake.parse(administrator_hello_message())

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
        base = administrator_hello_message()
        cases: dict[str, dict[str, object]] = {
            "missing protocol": {k: v for k, v in base.items() if k != "protocol"},
            "protocol not an object": {**base, "protocol": [1, [0]]},
            "unknown role": {**base, "role": "control"},
            "missing role": {k: v for k, v in base.items() if k != "role"},
            "empty credential": {**base, "credential": ""},
            "non-string credential": {**base, "credential": 7},
            "non-string session": {**hello_message(), "session": 7},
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
        self.assertEqual(result.principal, "session-research")
        self.assertIs(result.authority, Authority.SESSION)
        self.assertEqual(result.session_id, "session-research")

    def test_administrator_welcome_has_no_session_scope(self) -> None:
        message = welcome_message()
        message["authority"] = "administrator"
        message["session"] = None

        result = HandshakeResult.parse(message)

        self.assertIs(result.authority, Authority.ADMINISTRATOR)
        self.assertIsNone(result.session_id)

    def test_unknown_optional_welcome_fields_are_ignored(self) -> None:
        message = welcome_message()
        message["future_capability"] = {"added_in_minor": 1}

        result = HandshakeResult.parse(message)

        self.assertEqual(result.minor, 0)

    def test_invalid_welcome_is_rejected(self) -> None:
        cases: dict[str, object] = {
            "missing broker instance": {"broker_instance_id": None},
            "unknown authority": {"authority": "root"},
            "session authority without scope": {"session": None},
            "session without id": {"session": {}},
            "administrator with session scope": {
                "authority": "administrator",
                "session": {"id": "session-research"},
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
