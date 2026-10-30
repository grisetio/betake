from __future__ import annotations

import unittest
from unittest import mock

from live_web.client import SESSION_ENVIRONMENT_VARIABLE, _identity


class IdentityTests(unittest.TestCase):
    def test_identity_is_the_session_from_the_environment(self) -> None:
        with mock.patch.dict("os.environ", {SESSION_ENVIRONMENT_VARIABLE: "s1"}):
            self.assertEqual({"session": "s1"}, _identity())

    def test_identity_is_empty_without_a_session(self) -> None:
        with mock.patch.dict("os.environ", clear=True):
            self.assertEqual({}, _identity())


if __name__ == "__main__":
    unittest.main()
