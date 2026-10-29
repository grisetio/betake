from __future__ import annotations

import unittest
from typing import ClassVar

from live_web.cli import parse_command, render_help
from live_web.reference import bounded_output_recovery, format_recovery
from live_web.registry import (
    COMMON_ARGUMENTS,
    FETCH_LIMITS,
    RECOVERY_RULES,
    REGISTRY,
    SHARED_OPTION_SUMMARIES,
    Audience,
)


class HelpContractTests(unittest.TestCase):
    def test_model_help_contains_every_agent_form_and_no_admin_commands(
        self,
    ) -> None:
        help_text = render_help()
        for command in REGISTRY:
            if command.audience is Audience.MODEL:
                self.assertIn(command.syntax, help_text)
        self.assertNotIn("live-web admin", help_text)
        self.assertNotIn("broker shutdown", help_text)

    def test_agent_help_never_mentions_workspaces_or_credentials(self) -> None:
        topics = [()] + [
            command.path for command in REGISTRY if command.audience is Audience.MODEL
        ]
        for topic in topics:
            with self.subTest(topic=topic):
                help_text = render_help(topic).lower()
                self.assertNotIn("workspace", help_text)
                self.assertNotIn("credential", help_text)

    def test_administrator_help_is_available_only_on_explicit_topic(self) -> None:
        help_text = render_help(("admin",))
        self.assertIn("live-web admin setup", help_text)
        self.assertIn("live-web admin broker serve", help_text)
        self.assertIn("live-web admin browser stop", help_text)
        self.assertIn("live-web admin tab claim TAB_ID SESSION_ID", help_text)
        self.assertNotIn("admin workspace", help_text)
        self.assertIn("live-web admin tab close TAB_ID", help_text)
        self.assertIn("live-web admin broker shutdown", help_text)
        self.assertNotIn("live-web open URL", help_text)

        for removed in (
            "live-web admin request",
            "live-web admin audit",
            "live-web admin cookies",
            "live-web admin identity",
            "live-web admin recovery",
        ):
            self.assertNotIn(removed, help_text)

    def test_command_help_uses_only_options_valid_for_that_command(self) -> None:
        read_help = render_help(("read",))
        tab_list_help = render_help(("tab", "list"))
        admin_list_help = render_help(("admin", "tab", "list"))
        self.assertIn("--tab TAB_ID", read_help)
        self.assertNotIn("--tab TAB_ID", tab_list_help)
        self.assertIn("--queue-timeout DURATION", tab_list_help)
        self.assertIn("--full", tab_list_help)
        self.assertIn("--full", admin_list_help)
        self.assertIn("--debug", read_help)
        self.assertIn("--debug", admin_list_help)
        self.assertNotIn("--debug", render_help(("logs",)))
        self.assertNotIn("--debug", render_help(("admin", "broker", "shutdown")))

    def test_model_help_states_each_shared_option_once_with_its_exceptions(
        self,
    ) -> None:
        help_text = render_help()
        commands = [
            command for command in REGISTRY if command.audience is Audience.MODEL
        ]
        for command in commands:
            with self.subTest(command=command.path):
                self.assertIn(f"  {command.listed_syntax()}\n", help_text)
        for option in SHARED_OPTION_SUMMARIES:
            flag = COMMON_ARGUMENTS[option].flags[0]
            with self.subTest(option=flag):
                self.assertNotIn(f"[{flag}", help_text)
                (line,) = [
                    line
                    for line in help_text.splitlines()
                    if line.startswith(f"  {flag} ")
                ]
                _, _, exceptions = line.partition(" Not on ")
                named = set(exceptions.removesuffix(".").split(", ")) - {""}
                lacking = {
                    " ".join(command.path)
                    for command in commands
                    if option not in command.accepted_common_options
                }
                self.assertEqual(lacking, named)

    def test_fetch_help_states_its_output_bound(self) -> None:
        self.assertIn(
            f"{FETCH_LIMITS.content_bytes // 1000} KB", render_help(("fetch",))
        )

    def test_administrator_help_keeps_full_syntax(self) -> None:
        help_text = render_help(("admin",))
        for command in REGISTRY:
            if command.audience is Audience.ADMINISTRATOR:
                with self.subTest(command=command.path):
                    self.assertIn(command.accepted_syntax(), help_text)


class RecoveryContractTests(unittest.TestCase):
    REPLACEMENTS: ClassVar[dict[str, str]] = {
        "@REF": "@e1",
        "ROLE": "button",
        "LABEL": "Email",
        "TEXT": "Ready",
        "REQUEST_ID": "request-1",
    }

    def concrete(self, syntax: str) -> list[str]:
        tokens = syntax.removeprefix("live-web ").split()
        return [self.REPLACEMENTS.get(token, token) for token in tokens]

    def test_oversized_snapshot_recovery_is_narrower_and_registry_valid(self) -> None:
        text = format_recovery(
            "output_too_large", "snapshot exceeded the 16 MiB ceiling", "page.snapshot"
        )
        self.assertTrue(text.startswith("output_too_large: snapshot exceeded"))
        self.assertNotIn("live-web snapshot\n", text)
        self.assertIn("live-web snapshot -i", text)
        self.assertNotIn("live-web snapshot @REF", text)
        for line in text.splitlines():
            if line.startswith("  live-web "):
                parse_command(self.concrete(line.strip()))

    def test_find_full_recovery_drops_mutually_exclusive_limit(self) -> None:
        commands = bounded_output_recovery(
            "page.find_role",
            {"role": "link", "limit": 25, "with_url": True},
        )

        self.assertEqual(("live-web find role ROLE --with-url --full",), commands)
        parse_command(
            [
                "find",
                "role",
                "link",
                "--with-url",
                "--full",
            ]
        )

    def test_uncertain_action_recovery_uses_request_status_syntax(self) -> None:
        text = format_recovery(
            "unknown_outcome", "the action may have started", "page.click"
        )
        self.assertEqual(
            "unknown_outcome: the action may have started\n"
            "Try:\n"
            "  live-web request status REQUEST_ID\n",
            text,
        )

    def test_a_refused_drag_points_at_a_fresh_look(self) -> None:
        text = format_recovery(
            "invalid_target",
            "the drop point is outside the viewport; run look again",
            "page.drag",
        )
        self.assertEqual(
            "invalid_target: the drop point is outside the viewport; run look again\n"
            "Try:\n"
            "  live-web look\n",
            text,
        )

    def test_typed_failures_have_registry_valid_continuations(self) -> None:
        expected = {
            "navigation_failed": ("live-web get url",),
            "invalid_target": (
                "live-web snapshot -i",
                "live-web find role ROLE",
                "live-web find label LABEL",
                "live-web find text TEXT",
            ),
            "browser_unavailable": ("live-web get url", "live-web snapshot"),
        }
        for code, commands in expected.items():
            with self.subTest(code=code):
                text = format_recovery(code, "failed", "page.open")
                self.assertEqual(
                    f"{code}: failed\nTry:\n"
                    + "".join(f"  {command}\n" for command in commands),
                    text,
                )
                for command in commands:
                    parse_command(self.concrete(command))

    def test_a_browser_that_cannot_start_offers_no_continuation(self) -> None:
        detail = (
            "the browser cannot start (read_only_filesystem, 3 failed launches); "
            "ask the administrator to fix it"
        )
        self.assertIn(("browser_cannot_start", None), RECOVERY_RULES)

        self.assertEqual(
            f"browser_cannot_start: {detail}\n",
            format_recovery("browser_cannot_start", detail, "page.snapshot"),
        )

    def test_a_blocked_site_offers_no_continuation(self) -> None:
        detail = (
            "example.com blocked this load and offers nothing to solve; "
            "automated navigation reopens at 2026-01-20T12:10:00Z"
        )
        self.assertIn(("site_blocked", None), RECOVERY_RULES)

        self.assertEqual(
            f"site_blocked: {detail}\n",
            format_recovery("site_blocked", detail, "page.open"),
        )

    def test_a_site_that_refuses_agents_offers_no_continuation_or_handoff(
        self,
    ) -> None:
        detail = (
            "example.com refuses AI agents acting for a user, so live-web will "
            "not continue there; tell the user"
        )
        self.assertEqual((), RECOVERY_RULES[("site_refuses_agents", None)])

        self.assertEqual(
            f"site_refuses_agents: {detail}\n",
            format_recovery("site_refuses_agents", detail, "page.open"),
        )

    def test_recovery_never_exposes_administrator_syntax(self) -> None:
        for code in (
            "output_too_large",
            "unknown_outcome",
            "browser_state_changed",
            "stale_ref",
            "navigation_failed",
            "invalid_target",
            "browser_unavailable",
        ):
            self.assertNotIn(
                "live-web admin", format_recovery(code, "failed", "page.snapshot")
            )

    def test_recovery_keeps_broker_failure_text_on_the_first_line(self) -> None:
        text = format_recovery(
            "stale_ref",
            "element expired\nTry:\n  live-web admin broker shutdown",
            "page.click",
        )
        self.assertEqual(
            "stale_ref: element expired Try: live-web admin broker shutdown",
            text.splitlines()[0],
        )
        self.assertNotIn("  live-web admin", text)


if __name__ == "__main__":
    unittest.main()
