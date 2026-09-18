from __future__ import annotations

import unittest

from live_web.protocol import Acceptance, ProtocolViolation, Request, TerminalResult


class RequestMessageTests(unittest.TestCase):
    def test_request_carries_an_id_semantic_operation_and_typed_arguments(self) -> None:
        message = {
            "type": "request",
            "request_id": "9de9ddf5-e377-4469-be29-47e9b3b01cd1",
            "operation": "page.get_url",
            "arguments": {
                "tab_id": "tab-7",
                "queue_timeout_ms": 1500,
            },
        }

        request = Request.parse(message)

        self.assertEqual("9de9ddf5-e377-4469-be29-47e9b3b01cd1", request.request_id)
        self.assertEqual("page.get_url", request.operation)
        self.assertEqual(
            {"tab_id": "tab-7", "queue_timeout_ms": 1500}, request.arguments
        )
        self.assertEqual(message, request.to_message())
        self.assertNotIn("argv", request.to_message())
        self.assertNotIn("command", request.to_message())

    def test_request_id_is_bounded_by_utf8_bytes(self) -> None:
        boundary = {
            "type": "request",
            "request_id": "é" * 2_048,
            "operation": "page.get_url",
            "arguments": {},
        }

        self.assertEqual(boundary["request_id"], Request.parse(boundary).request_id)
        boundary["request_id"] += "é"
        with self.assertRaises(ProtocolViolation) as caught:
            Request.parse(boundary)

        self.assertEqual("invalid_request", caught.exception.reason)
        self.assertEqual(
            "request_id exceeds the 4096-byte UTF-8 limit", caught.exception.detail
        )

    def test_acceptance_and_success_result_keep_the_request_id(self) -> None:
        accepted_message = {
            "type": "accepted",
            "request_id": "9de9ddf5-e377-4469-be29-47e9b3b01cd1",
        }
        result_message = {
            "type": "result",
            "request_id": "9de9ddf5-e377-4469-be29-47e9b3b01cd1",
            "status": "succeeded",
            "result": {"url": "https://example.test/fake-tab"},
        }

        accepted = Acceptance.parse(accepted_message)
        result = TerminalResult.parse(result_message)

        self.assertEqual(accepted_message, accepted.to_message())
        self.assertEqual(result_message, result.to_message())
        self.assertTrue(result.succeeded)
        self.assertEqual({"url": "https://example.test/fake-tab"}, result.result)
        self.assertIsNone(result.error)

    def test_terminal_result_preserves_structured_warnings(self) -> None:
        message = {
            "type": "result",
            "request_id": "9de9ddf5-e377-4469-be29-47e9b3b01cd1",
            "status": "succeeded",
            "result": {"tabs": [], "count": 0, "limit": 8},
            "warnings": [
                {
                    "code": "popup_closed_tab_limit",
                    "detail": "popup tab-9 was closed",
                    "tab_id": "tab-9",
                    "limit": 8,
                }
            ],
        }

        result = TerminalResult.parse(message)

        self.assertEqual(message, result.to_message())
        self.assertEqual("popup_closed_tab_limit", result.warnings[0]["code"])

    def test_failed_result_carries_a_typed_error(self) -> None:
        message = {
            "type": "result",
            "request_id": "9de9ddf5-e377-4469-be29-47e9b3b01cd1",
            "status": "failed",
            "error": {"code": "not_found", "detail": "tab was not found"},
        }

        result = TerminalResult.parse(message)

        self.assertEqual(message, result.to_message())
        self.assertFalse(result.succeeded)
        assert result.error is not None
        self.assertEqual("not_found", result.error.code)
        self.assertEqual("tab was not found", result.error.detail)
        self.assertIsNone(result.result)


if __name__ == "__main__":
    unittest.main()
