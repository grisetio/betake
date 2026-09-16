from __future__ import annotations

import unittest

from live_web.protocol import (
    OPERATION_INTRODUCED_MINOR,
    ProtocolError,
    ensure_operation_available,
)
from live_web.registry import REGISTRY


class CompatibilityTests(unittest.TestCase):
    def test_v1_operation_is_available_at_negotiated_minor_zero(self) -> None:
        ensure_operation_available("page.open", 0)

    def test_unknown_operation_is_unsupported(self) -> None:
        # An operation a newer same-major broker knows but this v1.0
        # contract does not is typed as unsupported, never inferred from
        # malformed output.
        with self.assertRaises(ProtocolError) as caught:
            ensure_operation_available("page.export_session", 0)

        self.assertEqual(caught.exception.code, "unsupported_operation")

    def test_deferred_v1_operations_are_unsupported(self) -> None:
        for operation in (
            "admin.request.list",
            "admin.request.status",
            "admin.audit.list",
            "admin.cookies.import",
            "admin.identity.reset",
            "admin.recovery.status",
            "admin.recovery.retry",
        ):
            with self.subTest(operation=operation), self.assertRaises(ProtocolError):
                ensure_operation_available(operation, 0)

    def test_operation_introduced_after_negotiated_minor_is_unsupported(self) -> None:
        introduced = {"page.read": 0, "page.future": 1}

        with self.assertRaises(ProtocolError) as caught:
            ensure_operation_available("page.future", 0, introduced=introduced)

        self.assertEqual(caught.exception.code, "unsupported_operation")
        self.assertIn("page.future", caught.exception.detail)

    def test_operation_available_at_its_introduced_minor(self) -> None:
        introduced = {"page.future": 1}

        ensure_operation_available("page.future", 1, introduced=introduced)

    def test_operation_table_covers_every_registry_operation_at_minor_zero(
        self,
    ) -> None:
        self.assertEqual(
            set(OPERATION_INTRODUCED_MINOR), {command.operation for command in REGISTRY}
        )
        self.assertTrue(
            all(minor == 0 for minor in OPERATION_INTRODUCED_MINOR.values())
        )

    def test_unsupported_operation_error_carries_stable_code(self) -> None:
        with self.assertRaises(ProtocolError) as caught:
            ensure_operation_available("page.export_session", 0)

        message = caught.exception.to_message()
        self.assertEqual(message["error"]["code"], "unsupported_operation")  # type: ignore[index]


if __name__ == "__main__":
    unittest.main()
