"""Opt-in live tests for public Camoufox input actions (issue #37).

The suite runs every public input command against local fixture pages through
the broker and CLI. It stays browser-free unless ``LIVE_WEB_CAMOUFOX_SMOKE``
is set to ``1``.
"""

from __future__ import annotations

import os
import unittest
from typing import cast

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import (
    BROWSER_TIMEOUT,
    SMOKE_ENV,
    CamoufoxLiveHarness,
    snapshot_ref,
)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox action tests",
)
class CamoufoxActionTests(CamoufoxLiveHarness, unittest.TestCase):
    def test_public_input_commands_over_the_pinned_camoufox_core(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            started = self.admin_cli(
                admin_path, "browser", "start", "--timeout", BROWSER_TIMEOUT
            )
            self.assertEqual(0, started.returncode, started.stdout + started.stderr)
            workspace_path = self.create_workspace(admin_path)
            self.workspace_result(workspace_path, "tab", "new", self.pages.actions_url)
            self.workspace_result(workspace_path, "wait", "--text", "actions ready")

            # The pinned engine renders native option nodes without resolvable
            # snapshot refs. Role lookup keeps this input suite independent of
            # that observation limitation.
            def role_ref(role: str, name: str) -> str:
                result = self.workspace_result(
                    workspace_path,
                    "find",
                    "role",
                    role,
                    "--name",
                    name,
                    "--json",
                )
                matches_value = result["matches"]
                self.assertIsInstance(matches_value, list)
                matches = cast("list[object]", matches_value)
                self.assertEqual(1, len(matches))
                self.assertIsInstance(matches[0], dict)
                match = cast("dict[str, object]", matches[0])
                ref = match["ref"]
                self.assertIsInstance(ref, str)
                return cast("str", ref)

            self.assertEqual(
                {},
                self.workspace_result(
                    workspace_path, "click", role_ref("button", "Click target")
                ),
            )
            self.workspace_result(workspace_path, "wait", "--text", "clicked")
            self.assertEqual(
                {},
                self.workspace_result(
                    workspace_path, "hover", role_ref("button", "Hover target")
                ),
            )
            self.workspace_result(workspace_path, "wait", "--text", "hovered")
            self.assertEqual(
                {},
                self.workspace_result(
                    workspace_path, "check", role_ref("checkbox", "Toggle")
                ),
            )
            self.workspace_result(workspace_path, "wait", "--text", "checked")
            self.assertEqual(
                {},
                self.workspace_result(
                    workspace_path, "uncheck", role_ref("checkbox", "Toggle")
                ),
            )
            self.workspace_result(workspace_path, "wait", "--text", "unchecked")

            self.assertEqual(
                {},
                self.workspace_result(
                    workspace_path,
                    "fill",
                    role_ref("textbox", "Fill input"),
                    "replacement",
                ),
            )
            self.assertEqual(
                {"value": "replacement"},
                self.workspace_result(
                    workspace_path,
                    "get",
                    "value",
                    role_ref("textbox", "Fill input"),
                    "--json",
                ),
            )
            self.assertEqual(
                {},
                self.workspace_result(
                    workspace_path,
                    "type",
                    role_ref("textbox", "Type input"),
                    " appended",
                ),
            )
            self.assertEqual(
                {"value": "start appended"},
                self.workspace_result(
                    workspace_path,
                    "get",
                    "value",
                    role_ref("textbox", "Type input"),
                    "--json",
                ),
            )
            self.assertEqual(
                {},
                self.workspace_result(
                    workspace_path,
                    "press",
                    role_ref("textbox", "Press input"),
                    "Enter",
                ),
            )
            self.workspace_result(workspace_path, "wait", "--text", "pressed")
            self.assertEqual(
                {},
                self.workspace_result(
                    workspace_path,
                    "select",
                    role_ref("combobox", "Choice"),
                    "two",
                ),
            )
            self.workspace_result(workspace_path, "wait", "--text", "selected-two")
            self.assertEqual(
                {"value": "two"},
                self.workspace_result(
                    workspace_path,
                    "get",
                    "value",
                    role_ref("combobox", "Choice"),
                    "--json",
                ),
            )

            # Firefox retains one wheel transaction's scroll target briefly.
            # Exercise one target per contiguous direction sequence.
            pane_ref = role_ref("region", "Scroll pane")
            for direction in ("down", "up", "right", "left"):
                with self.subTest(scroll="element", direction=direction):
                    self.assertEqual(
                        {},
                        self.workspace_result(
                            workspace_path,
                            "scroll",
                            pane_ref,
                            direction,
                            "80",
                        ),
                    )
                    self.workspace_result(
                        workspace_path, "wait", "--text", f"pane-{direction}"
                    )

            # Leave the pointer over the inner scroller. Page scroll must
            # reset its target instead of inheriting this pointer position.
            self.assertEqual(
                {},
                self.workspace_result(
                    workspace_path, "hover", role_ref("region", "Scroll pane")
                ),
            )
            for direction in ("down", "up", "right", "left"):
                with self.subTest(scroll="page", direction=direction):
                    self.assertEqual(
                        {},
                        self.workspace_result(
                            workspace_path, "scroll", direction, "120"
                        ),
                    )
                    self.workspace_result(
                        workspace_path, "wait", "--text", f"page-{direction}"
                    )

            # The first route candidate is inside an open shadow-root scroller.
            # Page scroll must inspect the shadow tree and choose another point.
            self.assertEqual(
                {},
                self.workspace_result(
                    workspace_path,
                    "hover",
                    role_ref("region", "Shadow scroll pane"),
                ),
            )
            for direction in ("down", "up", "right", "left"):
                with self.subTest(scroll="page-shadow", direction=direction):
                    self.assertEqual(
                        {},
                        self.workspace_result(
                            workspace_path, "scroll", direction, "120"
                        ),
                    )
                    self.workspace_result(
                        workspace_path, "wait", "--text", f"page-{direction}"
                    )

            self.workspace_result(
                workspace_path,
                "tab",
                "new",
                self.pages.shadow_route_exhausted_url,
            )
            self.workspace_result(
                workspace_path, "wait", "--text", "shadow route exhaustion ready"
            )
            exhausted = self.workspace_error(
                workspace_path, "scroll", "down", "120", "--json"
            )
            self.assertEqual("browser_crashed", exhausted["code"])
            self.assertEqual(
                "action failed before visible input started", exhausted["detail"]
            )

            # Closed shadow roots cannot be inspected during preflight. A wheel
            # delivered there fails after the visible-input boundary.
            self.workspace_result(
                workspace_path,
                "tab",
                "new",
                self.pages.closed_shadow_route_url,
            )
            self.workspace_result(
                workspace_path, "wait", "--text", "shadow route exhaustion ready"
            )
            hidden_route = self.workspace_error(
                workspace_path, "scroll", "down", "120", "--json"
            )
            self.assertEqual("unknown_outcome", hidden_route["code"])
            self.assertEqual(
                "action outcome is unknown; inspect page state before continuing",
                hidden_route["detail"],
            )

            self.workspace_result(workspace_path, "tab", "new", self.pages.detach_url)
            detached_snapshot = self.workspace_result(
                workspace_path, "snapshot", "-i", "--json"
            )
            remove_ref = snapshot_ref(
                str(detached_snapshot["content"]), 'button "Remove me"'
            )
            self.workspace_result(workspace_path, "wait", "--text", "changed")
            stale = self.workspace_error(
                workspace_path, "click", f"@{remove_ref}", "--json"
            )
            self.assertEqual("stale_ref", stale["code"])
            self.assertNotIn("playwright", str(stale).lower())

            stopped = self.admin_cli(
                admin_path, "browser", "stop", "--timeout", BROWSER_TIMEOUT
            )
            self.assertEqual(0, stopped.returncode, stopped.stdout + stopped.stderr)


if __name__ == "__main__":
    unittest.main()
