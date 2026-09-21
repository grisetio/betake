from __future__ import annotations

import unittest

from tests.broker_test_support import FakeDriver
from live_web.protocol import ProtocolError
from live_web.tab_state import TabState


class TabStateTests(unittest.IsolatedAsyncioTestCase):
    async def test_tab_limit_error_reports_the_enforced_limit(self) -> None:
        tabs = TabState(
            FakeDriver(),
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.create("workspace-1")
        await tabs.create("workspace-1")

        with self.assertRaises(ProtocolError) as raised:
            await tabs.create("workspace-1")

        self.assertEqual("tab_limit_reached", raised.exception.code)
        self.assertEqual(
            "workspace already owns the maximum of 2 tabs", raised.exception.detail
        )


if __name__ == "__main__":
    unittest.main()
