from __future__ import annotations

import unittest

from live_web.protocol import ProtocolError
from live_web.tab_state import TabState
from tests.broker_test_support import FakeDriver


class TabStateTests(unittest.IsolatedAsyncioTestCase):
    async def test_tab_limit_error_reports_the_enforced_limit(self) -> None:
        tabs = TabState(
            FakeDriver(),
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.create("workspace-1")
        await tabs.create("workspace-1")

        with self.assertRaises(ProtocolError) as raised:
            await tabs.create("workspace-1")

        self.assertEqual("tab_limit_reached", raised.exception.code)
        self.assertEqual(
            "workspace already owns the maximum of 2 tabs", raised.exception.detail
        )

    async def test_clearing_tabs_fences_late_page_creation(self) -> None:
        tabs = TabState(
            FakeDriver(),
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.clear()

        with self.assertRaises(ProtocolError) as raised:
            await tabs.create("workspace-1")

        self.assertEqual("browser_state_changed", raised.exception.code)


if __name__ == "__main__":
    unittest.main()
