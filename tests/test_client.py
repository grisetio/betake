from __future__ import annotations

import errno
import unittest
from unittest import mock

from betake.client import (
    BROKER_DENIED,
    BROKER_UNREACHABLE,
    SESSION_ENVIRONMENT_VARIABLE,
    _identity,
    connect_failure,
)


class IdentityTests(unittest.TestCase):
    def test_identity_is_the_session_from_the_environment(self) -> None:
        with mock.patch.dict("os.environ", {SESSION_ENVIRONMENT_VARIABLE: "s1"}):
            self.assertEqual({"session": "s1"}, _identity())

    def test_identity_is_empty_without_a_session(self) -> None:
        with mock.patch.dict("os.environ", clear=True):
            self.assertEqual({}, _identity())


class ConnectFailureTests(unittest.TestCase):
    def test_failures_the_boundary_cannot_stage_name_no_errno(self) -> None:
        for number, expected in (
            (errno.EACCES, BROKER_DENIED),
            (errno.EPERM, BROKER_DENIED),
            (errno.EMFILE, BROKER_UNREACHABLE),
        ):
            with self.subTest(number=number):
                self.assertEqual(
                    expected, connect_failure(OSError(number, "platform text"))
                )


if __name__ == "__main__":
    unittest.main()
