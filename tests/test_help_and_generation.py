from __future__ import annotations

import io
import tempfile
import unittest
from pathlib import Path
from typing import ClassVar

from live_web.cli import parse_command, render_help
from live_web.generate_reference import DEFAULT_REFERENCE
from live_web.generate_reference import main as generate_main
from live_web.output_bounds import (
    DEFAULT_CONTENT_BYTES,
    DEFAULT_LIST_ITEMS,
    HARD_OUTPUT_BYTES,
)
from live_web.protocol import MAX_FRAME_BYTES
from live_web.reference import (
    bounded_output_recovery,
    format_recovery,
    render_command_reference,
)
from live_web.registry import REGISTRY, Audience, CommonOption


class HelpContractTests(unittest.TestCase):
    def test_model_help_contains_every_workspace_form_and_no_admin_commands(
        self,
    ) -> None:
        help_text = render_help()
        for command in REGISTRY:
            if command.audience is Audience.MODEL:
                self.assertIn(command.syntax, help_text)
        self.assertNotIn("live-web admin", help_text)
        self.assertNotIn("broker shutdown", help_text)

    def test_administrator_help_is_available_only_on_explicit_topic(self) -> None:
        help_text = render_help(("admin",))
        self.assertIn("live-web admin setup", help_text)
        self.assertIn("live-web admin broker serve", help_text)
        self.assertIn("live-web admin browser stop", help_text)
        self.assertIn("live-web admin workspace rotate WORKSPACE_ID", help_text)
        self.assertIn("live-web admin workspace close WORKSPACE_ID", help_text)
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
        admin_list_help = render_help(("admin", "workspace", "list"))
        self.assertIn("--tab TAB_ID", read_help)
        self.assertNotIn("--tab TAB_ID", tab_list_help)
        self.assertIn("--queue-timeout DURATION", tab_list_help)
        self.assertIn("--full", tab_list_help)
        self.assertIn("--full", admin_list_help)
        self.assertIn("--debug", read_help)
        self.assertIn("--debug", admin_list_help)
        self.assertNotIn("--debug", render_help(("logs",)))
        self.assertNotIn("--debug", render_help(("admin", "broker", "shutdown")))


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

    def test_recovery_never_exposes_administrator_syntax(self) -> None:
        for code in (
            "output_too_large",
            "unknown_outcome",
            "browser_state_changed",
            "stale_ref",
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


class GeneratedReferenceContractTests(unittest.TestCase):
    def test_model_synopses_omit_debug_while_cli_help_keeps_accepted_syntax(
        self,
    ) -> None:
        help_text = render_help()
        debug_commands = [
            command
            for command in REGISTRY
            if command.audience is Audience.MODEL
            and CommonOption.DEBUG in command.accepted_common_options
        ]
        self.assertTrue(debug_commands)
        for command in debug_commands:
            with self.subTest(command=command.path):
                self.assertIn(command.accepted_syntax(), help_text)

        reference = render_command_reference()
        synopses = [
            line for line in reference.splitlines() if line.startswith("`live-web ")
        ]
        self.assertTrue(synopses)
        self.assertFalse(
            [synopsis for synopsis in synopses if "--debug" in synopsis],
            "model command synopses must not repeat the common --debug option",
        )
        self.assertEqual(1, reference.count("`--debug`"))
        self.assertIn(
            "`--debug` is accepted by every command above except "
            "`live-web logs` and `live-web logs export`.",
            reference,
        )

    def test_committed_reference_is_fresh(self) -> None:
        self.assertEqual(render_command_reference(), DEFAULT_REFERENCE.read_text())

    def test_reference_scopes_output_bounds_to_commands_with_full(self) -> None:
        reference = render_command_reference()
        self.assertIn("Commands that show `[--full]`", reference)
        self.assertIn("16,384 UTF-8 bytes", reference)
        self.assertIn("100 items", reference)
        self.assertIn("16 MiB hard ceiling", reference)
        self.assertIn("64 MiB protocol frame limit", reference)

    def test_reference_has_model_commands_and_no_administrator_operations(self) -> None:
        reference = render_command_reference()
        self.assertIn("live-web open URL", reference)
        self.assertIn("live-web request status REQUEST_ID", reference)
        self.assertNotIn("live-web admin", reference)
        self.assertNotIn("broker shutdown", reference)

    def test_protocol_output_bounds_match_runtime_constants(self) -> None:
        protocol = (DEFAULT_REFERENCE.parents[1] / "protocol.md").read_text()
        self.assertIn(
            f"Content defaults to {DEFAULT_CONTENT_BYTES:,} UTF-8 bytes.", protocol
        )
        self.assertIn(
            f"return at most {DEFAULT_LIST_ITEMS} complete items by default", protocol
        )
        self.assertIn(f"capped at {HARD_OUTPUT_BYTES // (1024 * 1024)} MiB", protocol)
        self.assertIn(
            f"complete encoded terminal result exceeds "
            f"{MAX_FRAME_BYTES // (1024 * 1024)} MiB",
            protocol,
        )

    def test_browser_free_check_fails_for_stale_artifact(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "command-reference.md"
            path.write_text("stale\n")
            stderr = io.StringIO()
            status = generate_main(["--check", str(path)], stderr=stderr)
        self.assertEqual(1, status)
        self.assertIn("stale generated command reference", stderr.getvalue())

    def test_generator_writes_an_artifact_that_passes_freshness_check(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "nested" / "command-reference.md"
            self.assertEqual(0, generate_main(["--write", str(path)]))
            self.assertEqual(0, generate_main(["--check", str(path)]))
            self.assertEqual(render_command_reference(), path.read_text())


if __name__ == "__main__":
    unittest.main()
