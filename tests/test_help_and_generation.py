from __future__ import annotations

import unittest
from typing import ClassVar

from betake.cli import parse_command, render_help
from betake.reference import bounded_output_recovery, format_recovery
from betake.registry import (
    COMMON_ARGUMENTS,
    FETCH_LIMITS,
    RECOVERY_RULES,
    REGISTRY,
    SHARED_OPTION_SUMMARIES,
    Audience,
)
from betake.skill import render_skill

MAINTENANCE_COMMANDS = tuple(
    command for command in REGISTRY if command.audience is Audience.MAINTENANCE
)


class HelpContractTests(unittest.TestCase):
    def test_model_help_contains_every_agent_form_and_no_maintenance_commands(
        self,
    ) -> None:
        help_text = render_help()
        for command in REGISTRY:
            if command.audience is Audience.MODEL:
                self.assertIn(command.syntax, help_text)
        self.assertNotIn("Maintenance commands", help_text)
        for command in MAINTENANCE_COMMANDS:
            self.assertNotIn(command.syntax, help_text)
            self.assertNotIn(f"  betake {' '.join(command.path)}", help_text)

    def test_agent_help_never_mentions_workspaces_or_credentials(self) -> None:
        topics = [()] + [
            command.path for command in REGISTRY if command.audience is Audience.MODEL
        ]
        for topic in topics:
            with self.subTest(topic=topic):
                help_text = render_help(topic).lower()
                self.assertNotIn("workspace", help_text)
                self.assertNotIn("credential", help_text)

    def test_maintenance_help_is_available_only_on_explicit_topic(self) -> None:
        for root in ("diagnostics", "detection"):
            with self.subTest(root=root):
                help_text = render_help((root,))
                self.assertIn("Maintenance commands:", help_text)
                self.assertNotIn("\nCommands:", help_text)
                self.assertNotIn("betake open URL", help_text)
                for command in MAINTENANCE_COMMANDS:
                    if command.path[0] == root:
                        self.assertIn(command.accepted_syntax(), help_text)
                    else:
                        self.assertNotIn(command.syntax, help_text)

    def test_maintenance_commands_are_absent_from_the_generated_skill(self) -> None:
        skill = render_skill()
        for command in MAINTENANCE_COMMANDS:
            with self.subTest(command=command.path):
                self.assertNotIn(command.syntax, skill)
        self.assertNotIn("Maintenance", skill)
        self.assertNotIn("betake diagnostics", skill)
        self.assertNotIn("betake detection", skill)
        self.assertNotIn("betake security", skill)

    def test_maintenance_commands_are_not_model_commands(self) -> None:
        self.assertEqual(
            {
                ("detection", "report"),
                ("report", "usage"),
                ("security", "status"),
                ("view", "status"),
                ("diagnostics", "capture", "start"),
                ("diagnostics", "capture", "status"),
                ("diagnostics", "capture", "stop"),
                ("diagnostics", "capture", "purge"),
                ("machine", "identity"),
                ("setup",),
            },
            {command.path for command in MAINTENANCE_COMMANDS},
        )

    def test_command_help_uses_only_options_valid_for_that_command(self) -> None:
        read_help = render_help(("read",))
        tab_list_help = render_help(("tab", "list"))
        capture_status_help = render_help(("diagnostics", "capture", "status"))
        detection_help = render_help(("detection", "report"))
        self.assertIn("--tab TAB_ID", read_help)
        self.assertNotIn("--tab TAB_ID", tab_list_help)
        self.assertIn("--queue-timeout DURATION", tab_list_help)
        self.assertIn("--full", tab_list_help)
        self.assertIn("--full", detection_help)
        self.assertIn("--debug", read_help)
        self.assertIn("--debug", capture_status_help)
        self.assertNotIn("--debug", render_help(("logs",)))
        self.assertNotIn("--debug", detection_help)

    def test_command_details_appear_only_in_that_commands_help(self) -> None:
        detailed = [command for command in REGISTRY if command.details]
        self.assertTrue(detailed)
        overview, skill = render_help(), render_skill()
        for command in detailed:
            with self.subTest(command=command.path):
                self.assertIn(command.details, render_help(command.path))
                self.assertNotIn(command.details, overview)
                self.assertNotIn(command.details, skill)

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


class RecoveryContractTests(unittest.TestCase):
    REPLACEMENTS: ClassVar[dict[str, str]] = {
        "@REF": "@e1",
        "ROLE": "button",
        "LABEL": "Email",
        "TEXT": "Ready",
        "REQUEST_ID": "request-1",
    }

    def concrete(self, syntax: str) -> list[str]:
        tokens = syntax.removeprefix("betake ").split()
        return [self.REPLACEMENTS.get(token, token) for token in tokens]

    def test_oversized_snapshot_recovery_is_narrower_and_registry_valid(self) -> None:
        text = format_recovery(
            "output_too_large", "snapshot exceeded the 16 MiB ceiling", "page.snapshot"
        )
        self.assertTrue(text.startswith("output_too_large: snapshot exceeded"))
        self.assertNotIn("betake snapshot\n", text)
        self.assertIn("betake snapshot -i", text)
        self.assertNotIn("betake snapshot @REF", text)
        for line in text.splitlines():
            if line.startswith("  betake "):
                parse_command(self.concrete(line.strip()))

    def test_find_full_recovery_drops_mutually_exclusive_limit(self) -> None:
        commands = bounded_output_recovery(
            "page.find_role",
            {"role": "link", "limit": 25, "with_url": True},
        )

        self.assertEqual(("betake find role ROLE --with-url --full",), commands)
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
            "  betake request status REQUEST_ID\n",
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
            "  betake look\n",
            text,
        )

    def test_a_refused_region_points_at_a_fresh_look(self) -> None:
        text = format_recovery(
            "invalid_target",
            "--region must lie inside the plain look image, 1280x724",
            "page.look",
        )
        self.assertEqual(
            "invalid_target: --region must lie inside the plain look image, "
            "1280x724\nTry:\n  betake look\n",
            text,
        )

    def test_typed_failures_have_registry_valid_continuations(self) -> None:
        expected = {
            "navigation_failed": ("betake get url",),
            "invalid_target": (
                "betake snapshot -i",
                "betake find role ROLE",
                "betake find label LABEL",
                "betake find text TEXT",
            ),
            "browser_unavailable": ("betake get url", "betake snapshot"),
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
            "ask the user to fix it"
        )
        self.assertIn(("browser_cannot_start", None), RECOVERY_RULES)

        self.assertEqual(
            f"browser_cannot_start: {detail}\n",
            format_recovery("browser_cannot_start", detail, "page.snapshot"),
        )

    def test_a_browser_page_offers_a_url_or_the_next_page(self) -> None:
        detail = "this is a browser page that betake cannot read or drive"

        self.assertEqual(
            f"browser_page: {detail}\nTry:\n  betake open URL\n  betake forward\n",
            format_recovery("browser_page", detail, "page.scroll"),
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

    def test_recovery_never_exposes_maintenance_syntax(self) -> None:
        for code in (
            "output_too_large",
            "unknown_outcome",
            "browser_state_changed",
            "stale_ref",
            "navigation_failed",
            "invalid_target",
            "browser_unavailable",
        ):
            text = format_recovery(code, "failed", "page.snapshot")
            for command in MAINTENANCE_COMMANDS:
                self.assertNotIn(command.syntax, text)

    def test_recovery_keeps_broker_failure_text_on_the_first_line(self) -> None:
        text = format_recovery(
            "stale_ref",
            "element expired\nTry:\n  betake diagnostics capture purge",
            "page.click",
        )
        self.assertEqual(
            "stale_ref: element expired Try: betake diagnostics capture purge",
            text.splitlines()[0],
        )
        self.assertNotIn("  betake diagnostics", text)


if __name__ == "__main__":
    unittest.main()
