from __future__ import annotations

import unittest

from live_web import registry
from live_web.cli import parse_command
from live_web.driver import ScrollDirection
from live_web.protocol import STABLE_WARNING_CODES
from live_web.registry import (
    HANDOFF_DEFAULT_TIMEOUT_MS,
    REGISTRY,
    Audience,
    Authority,
    CommandKind,
    CommonOption,
    CoordinationTurn,
    Gate,
    InputLane,
    OutputBound,
    PlainResult,
)

AGENT_SYNTAXES = {
    "live-web search QUERY [--limit N] [--private]",
    "live-web fetch URL [URL...] [--from N] [--find PATTERN] [--private] [--full]",
    "live-web open URL",
    "live-web back",
    "live-web forward",
    "live-web reload",
    "live-web read [@REF] [--full]",
    "live-web snapshot [-i] [@REF] [--full]",
    "live-web look [@REF]",
    "live-web save @REF",
    "live-web data [SOURCE] [--find PATTERN] [--path PATH] [--full]",
    "live-web find role ROLE [--name NAME] [--limit N] [--with-url] [--full]",
    "live-web find label LABEL [--limit N] [--full]",
    "live-web find text TEXT [--limit N] [--full]",
    "live-web click [@REF] [--at X,Y]",
    "live-web hover @REF",
    "live-web check @REF",
    "live-web uncheck @REF",
    "live-web fill @REF TEXT",
    "live-web type @REF TEXT",
    "live-web press [@REF] KEY",
    "live-web drag [@REF] [@REF] [--from X,Y] [--to X,Y] [--by DX,DY]",
    "live-web select @REF VALUE",
    "live-web scroll [@REF] DIRECTION PIXELS",
    "live-web upload @REF FILE",
    "live-web dialog accept [TEXT]",
    "live-web dialog dismiss",
    "live-web wait @REF [--state visible|hidden]",
    "live-web wait --url GLOB",
    "live-web wait --text TEXT",
    "live-web get url",
    "live-web get title",
    "live-web get text @REF [--full]",
    "live-web get value @REF",
    "live-web get attribute @REF NAME",
    "live-web tab list [--full]",
    "live-web tab new [URL] [--private]",
    "live-web tab select TAB_ID",
    "live-web tab close TAB_ID",
    "live-web request status REQUEST_ID",
    "live-web handoff REASON",
    "live-web logs [--failed] [--since DURATION] [--operation OPERATION] [--before SEQUENCE] [--full]",
    "live-web logs export [--failed] [--since DURATION] [--operation OPERATION] [--before SEQUENCE] [--full]",
}

ADMIN_SYNTAXES = {
    "live-web admin setup",
    "live-web admin status",
    "live-web admin detection report [--since DURATION] [--by-launch] [--full]",
    "live-web admin diagnostics capture start --operation OPERATION --duration DURATION --next-failure",
    "live-web admin diagnostics capture status",
    "live-web admin diagnostics capture stop",
    "live-web admin diagnostics capture purge",
    "live-web admin logs [--session SESSION_ID] [--failed] [--since DURATION] [--operation OPERATION] [--before SEQUENCE] [--full]",
    "live-web admin logs export [--session SESSION_ID] [--failed] [--since DURATION] [--operation OPERATION] [--before SEQUENCE] [--full]",
    "live-web admin browser start",
    "live-web admin browser stop",
    "live-web admin takeover begin",
    "live-web admin takeover release",
    "live-web admin tab list [--full]",
    "live-web admin tab claim TAB_ID SESSION_ID",
    "live-web admin tab release TAB_ID",
    "live-web admin tab close TAB_ID",
    "live-web admin login URL",
    "live-web admin broker serve",
    "live-web admin broker shutdown",
}

ADMIN_PATHS = {
    ("admin", "setup"),
    ("admin", "status"),
    ("admin", "detection", "report"),
    ("admin", "diagnostics", "capture", "start"),
    ("admin", "diagnostics", "capture", "status"),
    ("admin", "diagnostics", "capture", "stop"),
    ("admin", "diagnostics", "capture", "purge"),
    ("admin", "logs"),
    ("admin", "logs", "export"),
    ("admin", "browser", "start"),
    ("admin", "browser", "stop"),
    ("admin", "takeover", "begin"),
    ("admin", "takeover", "release"),
    ("admin", "tab", "list"),
    ("admin", "tab", "claim"),
    ("admin", "tab", "release"),
    ("admin", "tab", "close"),
    ("admin", "login"),
    ("admin", "broker", "serve"),
    ("admin", "broker", "shutdown"),
}


class RegistryContractTests(unittest.TestCase):
    def test_registry_contains_every_fixed_agent_syntax(self) -> None:
        self.assertEqual(
            AGENT_SYNTAXES,
            {
                command.syntax
                for command in REGISTRY
                if command.audience is Audience.MODEL
            },
        )

    def test_registry_contains_every_fixed_administrator_command(self) -> None:
        admin_commands = {
            command
            for command in REGISTRY
            if command.authority is Authority.ADMINISTRATOR
        }
        self.assertEqual(ADMIN_PATHS, {command.path for command in admin_commands})
        self.assertEqual(ADMIN_SYNTAXES, {command.syntax for command in admin_commands})

    def test_every_declaration_has_complete_policy(self) -> None:
        operations = set()
        for command in REGISTRY:
            self.assertTrue(command.syntax.startswith("live-web "))
            self.assertTrue(command.operation)
            self.assertIsInstance(command.audience, Audience)
            self.assertIsInstance(command.authority, Authority)
            self.assertIsInstance(command.kind, CommandKind)
            self.assertIsInstance(command.input_lane, InputLane)
            self.assertIsInstance(command.coordination_turn, CoordinationTurn)
            self.assertIsInstance(command.targets_existing_tab, bool)
            self.assertIsInstance(command.gates, frozenset)
            self.assertTrue(all(isinstance(gate, Gate) for gate in command.gates))
            self.assertNotIn(command.operation, operations)
            operations.add(command.operation)

    def test_administrator_coordination_turns_are_explicit(self) -> None:
        expected = {
            "admin.setup": CoordinationTurn.NONE,
            "admin.broker.serve": CoordinationTurn.NONE,
            "admin.status": CoordinationTurn.NONE,
            "admin.detection.report": CoordinationTurn.NONE,
            "admin.diagnostics.capture.start": CoordinationTurn.NONE,
            "admin.diagnostics.capture.status": CoordinationTurn.NONE,
            "admin.diagnostics.capture.stop": CoordinationTurn.NONE,
            "admin.diagnostics.capture.purge": CoordinationTurn.NONE,
            "admin.logs.list": CoordinationTurn.NONE,
            "admin.logs.export": CoordinationTurn.NONE,
            "admin.browser.start": CoordinationTurn.NONE,
            "admin.browser.stop": CoordinationTurn.NONE,
            "admin.takeover.begin": CoordinationTurn.NONE,
            "admin.takeover.release": CoordinationTurn.NONE,
            "admin.tab.list": CoordinationTurn.NONE,
            "admin.tab.claim": CoordinationTurn.SESSION,
            "admin.tab.release": CoordinationTurn.TAB,
            "admin.tab.close": CoordinationTurn.TAB,
            "admin.login": CoordinationTurn.NONE,
            "admin.broker.shutdown": CoordinationTurn.NONE,
        }
        self.assertEqual(
            expected,
            {
                command.operation: command.coordination_turn
                for command in REGISTRY
                if command.authority is Authority.ADMINISTRATOR
            },
        )

    def test_session_observation_and_action_classification_is_complete(self) -> None:
        observations = {
            command.operation
            for command in REGISTRY
            if command.authority is Authority.SESSION
            and command.kind is CommandKind.OBSERVATION
        }
        self.assertEqual(
            {
                "web.search",
                "web.fetch",
                "page.read",
                "page.snapshot",
                "page.look",
                "page.save",
                "page.data",
                "page.find_role",
                "page.find_label",
                "page.find_text",
                "page.wait_ref",
                "page.wait_url",
                "page.wait_text",
                "page.get_url",
                "page.get_title",
                "page.get_text",
                "page.get_value",
                "page.get_attribute",
                "tab.list",
                "request.status",
                "logs.list",
                "logs.export",
            },
            observations,
        )
        actions = {
            command.operation
            for command in REGISTRY
            if command.authority is Authority.SESSION
            and command.kind is CommandKind.ACTION
        }
        self.assertEqual(
            {
                "page.open",
                "page.back",
                "page.forward",
                "page.reload",
                "page.click",
                "page.hover",
                "page.check",
                "page.uncheck",
                "page.fill",
                "page.type",
                "page.press",
                "page.drag",
                "page.select",
                "page.scroll",
                "page.upload",
                "dialog.accept",
                "dialog.dismiss",
                "tab.new",
                "tab.select",
                "tab.close",
                "tab.handoff",
            },
            actions,
        )

    def test_session_actions_target_existing_tabs_except_tab_new(self) -> None:
        existing_tab_actions = {
            command.operation for command in REGISTRY if command.targets_existing_tab
        }
        self.assertEqual(
            {
                command.operation
                for command in REGISTRY
                if command.authority is Authority.SESSION
                and command.kind is CommandKind.ACTION
            }
            - {"tab.new"},
            existing_tab_actions,
        )

    def test_find_wire_validation_requires_positive_limits_and_link_urls(self) -> None:
        role = registry.command_for_operation("page.find_role")
        label = registry.command_for_operation("page.find_label")
        assert role is not None
        assert label is not None

        role.validate_wire_arguments(
            {"role": "link", "limit": 4, "full": False, "with_url": True}
        )
        with self.assertRaises(ValueError):
            role.validate_wire_arguments(
                {"role": "button", "limit": 4, "full": False, "with_url": True}
            )
        with self.assertRaises(ValueError):
            role.validate_wire_arguments(
                {"role": "link", "limit": 4, "full": True, "with_url": False}
            )
        label.validate_wire_arguments({"label": "Email", "limit": 4, "full": False})
        with self.assertRaises(ValueError):
            label.validate_wire_arguments({"label": "Email", "limit": 0, "full": False})

    def test_click_needs_a_ref_or_a_point(self) -> None:
        click = registry.command_for_operation("page.click")
        assert click is not None

        click.validate_wire_arguments({"ref": "@e1"})
        click.validate_wire_arguments({"at": [10, 20]})
        with self.assertRaisesRegex(ValueError, "click needs a @REF or --at X,Y"):
            click.validate_wire_arguments({})

    def test_drag_without_a_ref_needs_a_start_and_one_end(self) -> None:
        drag = registry.command_for_operation("page.drag")
        assert drag is not None

        drag.validate_wire_arguments({"from_point": [1, 2], "to_point": [3, 4]})
        drag.validate_wire_arguments({"from_point": [1, 2], "by": [3, 0]})
        for invalid in (
            {"to_point": [3, 4]},
            {"from_point": [1, 2]},
            {"from_point": [1, 2], "to_point": [3, 4], "by": [3, 0]},
            {"from_point": [1, 2], "to_ref": "@e2"},
        ):
            with (
                self.subTest(arguments=invalid),
                self.assertRaisesRegex(
                    ValueError, "drag without a @REF needs --from X,Y"
                ),
            ):
                drag.validate_wire_arguments(invalid)

    def test_semantic_find_commands_share_find_option_policy(self) -> None:
        commands = [
            registry.command_for_operation(operation)
            for operation in (
                "page.find_role",
                "page.find_label",
                "page.find_text",
            )
        ]
        self.assertTrue(all(command is not None for command in commands))
        declared = [command for command in commands if command is not None]
        limits = [
            next(argument for argument in command.arguments if argument.name == "limit")
            for command in declared
        ]

        self.assertIs(limits[0], limits[1])
        self.assertIs(limits[1], limits[2])
        self.assertIs(
            declared[0].mutually_exclusive_arguments,
            declared[1].mutually_exclusive_arguments,
        )
        self.assertIs(
            declared[1].mutually_exclusive_arguments,
            declared[2].mutually_exclusive_arguments,
        )

    def test_scroll_directions_match_the_driver_contract(self) -> None:
        command = registry.command_for_operation("page.scroll")
        assert command is not None
        direction = next(
            argument for argument in command.arguments if argument.name == "direction"
        )
        self.assertEqual(
            tuple(member.value for member in ScrollDirection), direction.choices
        )

    def test_diagnostics_capture_requires_next_failure_and_caps_duration(self) -> None:
        command = registry.command_for_operation("admin.diagnostics.capture.start")
        assert command is not None
        self.assertEqual(
            "live-web admin diagnostics capture start --operation OPERATION "
            "--duration DURATION --next-failure",
            command.syntax,
        )

        duration = next(
            argument for argument in command.arguments if argument.name == "duration_ms"
        )
        self.assertEqual(3_600_000, duration.parse_cli_value("1h"))
        with self.assertRaisesRegex(ValueError, "must not exceed"):
            duration.parse_cli_value("3601s")

        parsed = parse_command(
            [
                "admin",
                "diagnostics",
                "capture",
                "start",
                "--operation",
                "page.snapshot",
                "--duration",
                "1h",
                "--next-failure",
            ]
        )
        self.assertEqual("admin.diagnostics.capture.start", parsed.operation)
        self.assertEqual(3_600_000, parsed.arguments["duration_ms"])
        self.assertTrue(parsed.arguments["next_failure"])
        with self.assertRaisesRegex(
            ValueError, "required option missing: --next-failure"
        ):
            parse_command(
                [
                    "admin",
                    "diagnostics",
                    "capture",
                    "start",
                    "--operation",
                    "page.snapshot",
                    "--duration",
                    "1h",
                ]
            )
        with self.assertRaisesRegex(ValueError, "must not exceed"):
            parse_command(
                [
                    "admin",
                    "diagnostics",
                    "capture",
                    "start",
                    "--operation",
                    "page.snapshot",
                    "--duration",
                    "3601s",
                    "--next-failure",
                ]
            )

        valid_arguments = {
            "operation": "page.snapshot",
            "duration_ms": 3_600_000,
            "next_failure": True,
        }
        command.validate_wire_arguments(valid_arguments)
        with self.assertRaises(ValueError):
            command.validate_wire_arguments(
                {**valid_arguments, "duration_ms": 3_600_001}
            )
        with self.assertRaisesRegex(
            ValueError, "missing required arguments: next_failure"
        ):
            command.validate_wire_arguments(
                {"operation": "page.snapshot", "duration_ms": 1}
            )

    def test_registry_declares_fixed_execution_timeout_defaults(self) -> None:
        navigation = {
            "page.open",
            "page.back",
            "page.forward",
            "page.reload",
            "admin.login",
        }
        waits = {"page.wait_ref", "page.wait_url", "page.wait_text"}
        paced = {"page.type"}
        for command in REGISTRY:
            with self.subTest(operation=command.operation):
                if command.operation in navigation | waits | paced:
                    self.assertEqual(30_000, command.timeout_default_ms)
                elif command.operation == "tab.handoff":
                    self.assertEqual(
                        HANDOFF_DEFAULT_TIMEOUT_MS, command.timeout_default_ms
                    )
                elif command.kind is CommandKind.ACTION:
                    self.assertEqual(10_000, command.timeout_default_ms)

    def test_session_actions_using_visible_input_are_explicit(self) -> None:
        lane_operations = {
            command.operation
            for command in REGISTRY
            if command.input_lane is InputLane.REQUIRED
        }
        self.assertEqual(
            {
                "page.click",
                "page.hover",
                "page.check",
                "page.uncheck",
                "page.fill",
                "page.type",
                "page.press",
                "page.drag",
                "page.select",
                "page.scroll",
                "page.upload",
                "dialog.accept",
                "dialog.dismiss",
            },
            lane_operations,
        )

    def test_plain_result_rendering_is_declared_in_the_registry(self) -> None:
        rendered = {
            command.operation: (command.plain_result, command.plain_result_field)
            for command in REGISTRY
            if command.plain_result is not PlainResult.NONE
        }
        self.assertEqual(
            {
                "web.search": (PlainResult.SEARCH_RESULTS, None),
                "web.fetch": (PlainResult.FETCH_PAGES, None),
                "page.open": (PlainResult.NAVIGATION, None),
                **{
                    f"page.{name}": (PlainResult.ACTION_CHANGES, None)
                    for name in (
                        "click",
                        "hover",
                        "check",
                        "uncheck",
                        "fill",
                        "type",
                        "press",
                        "drag",
                        "select",
                        "scroll",
                        "upload",
                    )
                },
                "dialog.accept": (PlainResult.ACTION_CHANGES, None),
                "dialog.dismiss": (PlainResult.ACTION_CHANGES, None),
                "page.read": (PlainResult.CONTENT, "content"),
                "page.snapshot": (PlainResult.CONTENT, "content"),
                "page.look": (PlainResult.IMAGE, None),
                "page.save": (PlainResult.SAVED, None),
                "page.data": (PlainResult.CONTENT, "content"),
                "page.find_role": (PlainResult.MATCH_LIST, None),
                "page.find_label": (PlainResult.MATCH_LIST, None),
                "page.find_text": (PlainResult.MATCH_LIST, None),
                "page.get_url": (PlainResult.FIELD, "url"),
                "page.get_title": (PlainResult.FIELD, "title"),
                "page.get_text": (PlainResult.CONTENT, "content"),
                "page.get_value": (PlainResult.FIELD, "value"),
                "page.get_attribute": (PlainResult.FIELD, "value"),
                "tab.list": (PlainResult.TAB_LIST, None),
                "tab.new": (PlainResult.FIELD, "tab_id"),
                "tab.select": (PlainResult.FIELD, "tab_id"),
                "tab.handoff": (PlainResult.HANDOFF, None),
                "logs.list": (PlainResult.LOG_LIST, None),
                "logs.export": (PlainResult.LOG_EXPORT, "content"),
                "admin.logs.list": (PlainResult.LOG_LIST, None),
                "admin.logs.export": (PlainResult.LOG_EXPORT, "content"),
                "admin.detection.report": (PlainResult.DETECTION_REPORT, None),
                "admin.diagnostics.capture.start": (PlainResult.FIELD, "warning"),
                "admin.diagnostics.capture.status": (PlainResult.CAPTURE_STATUS, None),
                "admin.status": (PlainResult.STATUS, None),
            },
            rendered,
        )

    def test_bounded_result_fields_are_declared_in_the_registry(self) -> None:
        self.assertEqual(
            {
                "page.read": "content",
                "page.data": "content",
                "page.snapshot": "content",
                "page.find_role": "matches",
                "page.find_label": "matches",
                "page.find_text": "matches",
                "page.get_text": "content",
                "tab.list": "tabs",
                "admin.tab.list": "tabs",
                "admin.detection.report": "rows",
            },
            {
                command.operation: command.output_bound_field
                for command in REGISTRY
                if command.output_bound is not OutputBound.NONE
            },
        )

    def test_bounded_results_derive_full_from_declared_common_options(self) -> None:
        bounded = {
            command.operation
            for command in REGISTRY
            if command.output_bound is not OutputBound.NONE
        }
        full = {
            command.operation
            for command in REGISTRY
            if CommonOption.FULL in command.accepted_common_options
        }
        self_bounded_commands = {
            "logs.list",
            "logs.export",
            "admin.logs.list",
            "admin.logs.export",
            "web.fetch",
        }
        self.assertEqual(bounded | self_bounded_commands, full)
        self.assertEqual(
            self_bounded_commands,
            {
                command.operation
                for command in REGISTRY
                if CommonOption.FULL in command.declared_common_options
            },
        )

    def test_debug_is_declared_for_broker_operations_except_logs_and_services(
        self,
    ) -> None:
        excluded = {
            "logs.list",
            "logs.export",
            "admin.logs.list",
            "admin.logs.export",
            "admin.setup",
            "admin.detection.report",
            "admin.broker.serve",
            "admin.broker.shutdown",
        }
        self.assertEqual(
            {command.operation for command in REGISTRY} - excluded,
            {
                command.operation
                for command in REGISTRY
                if CommonOption.DEBUG in command.accepted_common_options
            },
        )

    def test_every_recovery_rule_uses_declared_registry_tags(self) -> None:
        target_tags = {tag for command in REGISTRY for tag in command.recovery_tags}
        rule_tags = {tag for tags in registry.RECOVERY_RULES.values() for tag in tags}
        self.assertEqual(target_tags, rule_tags)
        self.assertTrue(all(tag in registry.RECOVERY_ARGUMENTS for tag in target_tags))

    def test_every_warning_recovery_rule_names_a_stable_warning_and_declared_tags(
        self,
    ) -> None:
        target_tags = {tag for command in REGISTRY for tag in command.recovery_tags}
        for code, tags in registry.WARNING_RECOVERY_RULES.items():
            with self.subTest(code=code):
                self.assertIn(code, STABLE_WARNING_CODES)
                self.assertTrue(set(tags) <= target_tags)

    def test_gate_contract_contains_only_v1_gates(self) -> None:
        self.assertEqual({Gate.BROWSER_RUNNING, Gate.HTTPS_URL}, set(Gate))

    def test_runtime_browser_gate_matches_operations_that_require_a_context(
        self,
    ) -> None:
        browser_independent = {
            "request.status",
            "logs.list",
            "logs.export",
            "admin.logs.list",
            "admin.logs.export",
            "admin.setup",
            "admin.broker.serve",
            "admin.status",
            "admin.detection.report",
            "admin.diagnostics.capture.start",
            "admin.diagnostics.capture.status",
            "admin.diagnostics.capture.stop",
            "admin.diagnostics.capture.purge",
            "admin.browser.start",
            "admin.browser.stop",
            "admin.broker.shutdown",
        }
        self.assertEqual(
            {command.operation for command in REGISTRY} - browser_independent,
            {
                command.operation
                for command in REGISTRY
                if Gate.BROWSER_RUNNING in command.gates
            },
        )

    def test_https_url_gate_is_limited_to_administrator_login(self) -> None:
        for command in REGISTRY:
            if command.operation == "admin.login":
                self.assertIn(Gate.HTTPS_URL, command.gates)
            else:
                self.assertNotIn(Gate.HTTPS_URL, command.gates)


if __name__ == "__main__":
    unittest.main()
