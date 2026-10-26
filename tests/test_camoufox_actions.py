from __future__ import annotations

import os
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from typing import cast

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import (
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
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)
            self.workspace_result(workspace_path, "tab", "new", self.pages.actions_url)
            self.workspace_result(workspace_path, "wait", "--text", "actions ready")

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

            self.assertEqual(
                {},
                self.workspace_result(workspace_path, "hover", pane_ref),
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

            self.stop_browser(admin_path)

    def test_concurrent_type_commands_in_two_workspaces_keep_their_own_text(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        texts = {
            "first": ("first-" * 40)[:200],
            "second": ("second-" * 40)[:200],
        }
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            paths = {
                name: self.create_workspace(admin_path, f"{name}.credential")
                for name in texts
            }
            refs: dict[str, str] = {}
            for name, path in paths.items():
                self.workspace_result(path, "tab", "new", self.pages.actions_url)
                self.workspace_result(path, "wait", "--text", "actions ready")
                snapshot = self.workspace_result(path, "snapshot", "-i")
                refs[name] = snapshot_ref(
                    str(snapshot["content"]), 'textbox "Type input"'
                )

            def timed_type(name: str) -> tuple[float, float]:
                started = time.monotonic()
                self.workspace_result(
                    paths[name], "type", f"@{refs[name]}", texts[name]
                )
                return started, time.monotonic()

            with ThreadPoolExecutor(max_workers=2) as executor:
                spans = {name: executor.submit(timed_type, name) for name in texts}
                first_span = spans["first"].result(60)
                second_span = spans["second"].result(60)

            for name, path in paths.items():
                self.assertEqual(
                    {"value": f"start{texts[name]}"},
                    self.workspace_result(
                        path, "get", "value", f"@{refs[name]}", "--json"
                    ),
                )
            self.assertLess(first_span[0], second_span[1])
            self.assertLess(second_span[0], first_span[1])

            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
