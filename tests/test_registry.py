from __future__ import annotations

import random
import unittest
from typing import cast

from betake import registry
from betake.cli import parse_command, render_help
from betake.driver import ScrollDirection
from betake.firefox_input import EDITING, Plan, admitted_ms, key_named
from betake.input_pace import KEY_GAP, PAUSE_BEFORE_KEYS
from betake.protocol import STABLE_WARNING_CODES
from betake.registry import (
    COMMON_ARGUMENTS,
    HANDOFF_DEFAULT_TIMEOUT_MS,
    REGISTRY,
    TARGET_READY_GRACE_MS,
    AfterHandoff,
    Audience,
    CommandKind,
    CommonOption,
    Gate,
    InputLane,
    OutputBound,
    PlainResult,
)

AGENT_SYNTAXES = {
    "betake search QUERY [--limit N] [--private]",
    "betake fetch URL [URL...] [--from N] [--find PATTERN] [--private] [--full]",
    "betake open URL",
    "betake back",
    "betake forward",
    "betake reload",
    "betake read [@REF] [--full]",
    "betake snapshot [-i] [@REF] [--full]",
    "betake look [@REF] [--region X,Y,W,H]",
    "betake match X,Y,W,H [X,Y,W,H...] [--in X,Y,W,H] [--loose]",
    "betake measure X,Y,W,H",
    "betake orient X,Y,W,H",
    "betake save [@REF]",
    "betake data [SOURCE] [--find PATTERN] [--path PATH] [--full]",
    "betake find role ROLE [--name NAME] [--limit N] [--with-url] [--full]",
    "betake find label LABEL [--limit N] [--full]",
    "betake find text TEXT [--limit N] [--full]",
    "betake click [@REF] [--at X,Y]",
    "betake hover @REF",
    "betake check @REF",
    "betake uncheck @REF",
    "betake fill @REF TEXT",
    "betake type @REF TEXT",
    "betake press [@REF] KEY",
    (
        "betake drag [@REF] [@REF] [--from X,Y] [--to X,Y] [--by DX,DY] [--hold] "
        "[--release] [--measure X,Y,W,H]"
    ),
    "betake select @REF VALUE",
    "betake scroll [@REF] DIRECTION PIXELS",
    "betake upload @REF FILE",
    "betake dialog accept [TEXT]",
    "betake dialog dismiss",
    "betake wait @REF [--state visible|hidden]",
    "betake wait --url GLOB",
    "betake wait --text TEXT",
    "betake wait --download",
    "betake get url",
    "betake get title",
    "betake get text @REF [--full]",
    "betake get value @REF",
    "betake get attribute @REF NAME",
    "betake tab list [--full]",
    "betake tab new [URL] [--private]",
    "betake tab select TAB_ID",
    "betake tab close TAB_ID",
    "betake request status REQUEST_ID",
    "betake handoff REASON",
    "betake takeback",
    "betake logs [--failed] [--since DURATION] [--operation OPERATION] [--before SEQUENCE] [--full]",
    "betake logs export [--failed] [--since DURATION] [--operation OPERATION] [--before SEQUENCE] [--full]",
}

MAINTENANCE_SYNTAXES = {
    "betake detection report [--since DURATION] [--by-launch] [--full]",
    "betake report usage [--since DURATION]",
    "betake security status",
    "betake view status",
    "betake machine identity",
    "betake setup",
    "betake diagnostics capture start --operation OPERATION --duration DURATION --next-failure",
    "betake diagnostics capture status",
    "betake diagnostics capture stop",
    "betake diagnostics capture purge",
}

MAINTENANCE_PATHS = {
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

    def test_registry_contains_every_fixed_maintenance_command(self) -> None:
        maintenance_commands = {
            command for command in REGISTRY if command.audience is Audience.MAINTENANCE
        }
        self.assertEqual(
            MAINTENANCE_PATHS, {command.path for command in maintenance_commands}
        )
        self.assertEqual(
            MAINTENANCE_SYNTAXES,
            {command.syntax for command in maintenance_commands},
        )

    def test_every_declaration_has_complete_policy(self) -> None:
        operations = set()
        for command in REGISTRY:
            self.assertTrue(command.syntax.startswith("betake "))
            self.assertTrue(command.operation)
            self.assertIsInstance(command.audience, Audience)
            self.assertIsInstance(command.kind, CommandKind)
            self.assertIsInstance(command.input_lane, InputLane)
            self.assertIsInstance(command.targets_existing_tab, bool)
            self.assertIsInstance(command.gates, frozenset)
            self.assertTrue(all(isinstance(gate, Gate) for gate in command.gates))
            self.assertNotIn(command.operation, operations)
            operations.add(command.operation)

    def test_no_model_command_takes_a_session_from_the_agent(self) -> None:
        for command in REGISTRY:
            if command.audience is not Audience.MODEL:
                continue
            arguments = (
                *command.arguments,
                *(COMMON_ARGUMENTS[o] for o in command.accepted_common_options),
            )
            words = [
                *command.path,
                *(argument.name for argument in arguments),
                *(argument.metavar or "" for argument in arguments),
                *(flag for argument in arguments for flag in argument.flags),
            ]
            with self.subTest(command=command.syntax):
                self.assertEqual([], [w for w in words if "session" in w.lower()])

    def test_request_arguments_follow_the_declared_order(self) -> None:
        for command in REGISTRY:
            declared = [
                *(argument.name for argument in command.arguments),
                *(
                    COMMON_ARGUMENTS[option].name
                    for option in command.accepted_common_options
                    if option not in {CommonOption.JSON, CommonOption.DEBUG}
                ),
            ]
            given = dict.fromkeys(reversed(declared), "value")
            defaulted = list(command.arguments_with_defaults({}))
            with self.subTest(command=command.syntax):
                self.assertEqual(declared, list(command.arguments_with_defaults(given)))
                self.assertEqual(
                    [name for name in declared if name in defaulted], defaulted
                )

    def test_maintenance_commands_are_never_model_commands(self) -> None:
        self.assertEqual(
            {
                "detection.report",
                "usage.report",
                "machine.setup",
                "view.setup",
                "view.status",
                "security.status",
                "diagnostics.capture.start",
                "diagnostics.capture.status",
                "diagnostics.capture.stop",
                "diagnostics.capture.purge",
            },
            {
                command.operation
                for command in REGISTRY
                if command.audience is Audience.MAINTENANCE
            },
        )
        self.assertEqual(
            {Audience.MODEL, Audience.MAINTENANCE},
            {command.audience for command in REGISTRY},
        )

    def test_session_observation_and_action_classification_is_complete(self) -> None:
        observations = {
            command.operation
            for command in REGISTRY
            if command.audience is Audience.MODEL
            and command.kind is CommandKind.OBSERVATION
        }
        self.assertEqual(
            {
                "web.search",
                "web.fetch",
                "page.read",
                "page.snapshot",
                "page.look",
                "page.match",
                "page.measure",
                "page.orient",
                "page.save",
                "page.data",
                "page.find_role",
                "page.find_label",
                "page.find_text",
                "page.wait_ref",
                "page.wait_url",
                "page.wait_text",
                "page.wait_download",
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
            if command.audience is Audience.MODEL and command.kind is CommandKind.ACTION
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
                "tab.take_back",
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
                if command.audience is Audience.MODEL
                and command.kind is CommandKind.ACTION
            }
            - {"tab.new", "tab.take_back"},
            existing_tab_actions,
        )

    def test_every_model_command_declares_what_a_handoff_return_means_for_it(
        self,
    ) -> None:
        declared = {
            AfterHandoff.NO_TAB: {
                "web.search",
                "web.fetch",
                "tab.list",
                "tab.new",
                "logs.list",
                "logs.export",
                "request.status",
                "page.wait_download",
            },
            AfterHandoff.REPLACES_PAGE: {"page.open"},
            AfterHandoff.SHOWS_PAGE: {"page.read", "page.snapshot", "page.look"},
            AfterHandoff.UNGUARDED: {
                "page.match",
                "page.measure",
                "page.orient",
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
                "tab.select",
                "tab.close",
                "tab.handoff",
                "tab.take_back",
            },
            AfterHandoff.NEEDS_REF_OR_VIEW: {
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
            },
        }
        for command in REGISTRY:
            with self.subTest(operation=command.operation):
                if command.audience is Audience.MAINTENANCE:
                    self.assertIsNone(command.after_handoff)
                    continue
                assert command.after_handoff is not None
                self.assertIn(command.operation, declared[command.after_handoff])
        self.assertEqual(
            {operation for operations in declared.values() for operation in operations},
            {
                command.operation
                for command in REGISTRY
                if command.audience is Audience.MODEL
            },
        )

    def test_only_a_whole_page_view_or_a_new_page_lifts_the_handoff_block(
        self,
    ) -> None:
        def lifts(operation: str, **arguments: object) -> bool:
            command = registry.command_for_operation(operation)
            assert command is not None
            return command.lifts_handoff_block(
                command.arguments_with_defaults(arguments)
            )

        self.assertTrue(lifts("page.read"))
        self.assertTrue(lifts("page.snapshot", interactive=True))
        self.assertTrue(lifts("page.look"))
        self.assertTrue(lifts("page.open", url="https://example.test/"))
        self.assertFalse(lifts("page.read", ref="@e1"))
        self.assertFalse(lifts("page.snapshot", ref="@e1"))
        self.assertFalse(lifts("page.look", ref="@e1"))
        self.assertFalse(lifts("page.look", region=[0, 0, 10, 10]))
        self.assertFalse(lifts("page.find_label", label="Email"))
        self.assertFalse(lifts("page.click", ref="@e1"))

    def test_only_an_action_aimed_by_refs_alone_runs_on_a_handed_back_page(
        self,
    ) -> None:
        def blocked(operation: str, **arguments: object) -> bool:
            command = registry.command_for_operation(operation)
            assert command is not None
            return command.blocked_after_handoff(
                command.arguments_with_defaults(arguments)
            )

        self.assertFalse(blocked("page.click", ref="@e1"))
        self.assertFalse(blocked("page.press", ref="@e1", key="Enter"))
        self.assertFalse(blocked("page.drag", ref="@e1", to_ref="@e2"))
        self.assertFalse(blocked("page.drag", ref="@e1", by=[5, 0]))
        self.assertFalse(blocked("page.open", url="https://example.test/"))
        self.assertFalse(blocked("page.find_label", label="Email"))
        self.assertTrue(blocked("page.click", at=[1, 1]))
        self.assertTrue(blocked("page.click", ref="@e1", at=[1, 1]))
        self.assertTrue(blocked("page.drag", ref="@e1", to_point=[1, 1]))
        self.assertTrue(blocked("page.press", key="Enter"))
        self.assertTrue(blocked("page.scroll", direction="down", pixels=100))
        self.assertTrue(blocked("page.back"))
        self.assertTrue(blocked("dialog.dismiss"))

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

    def test_the_broker_refuses_the_values_the_cli_refuses(self) -> None:
        refused = {
            "page.type": {"ref": "@e1٣", "text": "hi"},
            "page.scroll": {"direction": "down", "pixels": 10**23},
            "page.click": {"ref": "@e1", "timeout_ms": 2**31},
            "page.hover": {"ref": "@e1", "queue_timeout_ms": 2**53},
            "page.fill": {"ref": "@e1", "text": "caf\udce9"},
            "web.search": {"query": "news", "limit": True},
        }
        for operation, arguments in refused.items():
            command = registry.command_for_operation(operation)
            assert command is not None
            with self.subTest(operation=operation), self.assertRaises(ValueError):
                command.validate_wire_arguments(arguments)
        scroll = registry.command_for_operation("page.scroll")
        assert scroll is not None
        scroll.validate_wire_arguments(
            {"direction": "down", "pixels": registry.WIRE_INTEGER_LIMIT}
        )

    def test_the_broker_refuses_a_path_index_the_cli_refuses(self) -> None:
        data = registry.command_for_operation("page.data")
        assert data is not None

        data.validate_wire_arguments(
            {"source": "s", "path": f"$.a[0][{registry.WIRE_INTEGER_LIMIT}]"}
        )
        refused = {
            "$.a[03]": r"^PATH index \[03\] has leading zeros; write \[3\]$",
            "$.a[99999999999999999999999]": (
                rf"^PATH index must be at most {registry.WIRE_INTEGER_LIMIT}$"
            ),
        }
        for path, message in refused.items():
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, message):
                data.validate_wire_arguments({"source": "s", "path": path})

    def test_durations_resolve_exactly_to_whole_milliseconds(self) -> None:
        timeout = registry.COMMON_ARGUMENTS[registry.CommonOption.TIMEOUT]
        self.assertEqual(1_500, timeout.parse_cli_value("1.50s"))
        self.assertEqual(9, timeout.parse_cli_value("0.0000025h"))
        self.assertEqual(500, timeout.parse_cli_value(".5s"))
        self.assertEqual(5_000, timeout.parse_cli_value("5.s"))
        for text in ("1.0000001s", "0.5ms", ".s", "s", ".٥s", "05s", "1s "):
            with self.subTest(text=text), self.assertRaises(ValueError):
                timeout.parse_cli_value(text)

    def test_a_queue_timeout_may_run_past_the_browser_timer(self) -> None:
        hover = registry.command_for_operation("page.hover")
        assert hover is not None
        hover.validate_wire_arguments(
            {"ref": "@e1", "queue_timeout_ms": registry.BROWSER_TIMER_LIMIT_MS + 1}
        )

    def test_a_deeply_nested_value_is_an_invalid_shape(self) -> None:
        typed = registry.command_for_operation("page.type")
        assert typed is not None
        nested: list[object] = []
        for _ in range(10_000):
            nested = [nested]
        with self.assertRaisesRegex(ValueError, "^text has an invalid text value$"):
            typed.validate_wire_arguments({"ref": "@e1", "text": nested})

    def test_a_ref_shaped_key_is_never_pressed(self) -> None:
        press = registry.command_for_operation("page.press")
        assert press is not None
        refused = {
            "@e1": "KEY is missing after @REF",
            "@e1٣": "@REF must be a broker ref such as @e1",
            f"@e{registry.WIRE_INTEGER_LIMIT + 1}": (
                "@REF must be a broker ref such as @e1"
            ),
        }
        for key, message in refused.items():
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, message):
                press.validate_wire_arguments({"key": key})
            with self.subTest(argv=key), self.assertRaisesRegex(ValueError, message):
                parse_command(["press", key])
        press.validate_wire_arguments({"key": "@"})

    def test_a_look_region_is_a_box_with_a_visible_area(self) -> None:
        look = registry.command_for_operation("page.look")
        assert look is not None

        self.assertEqual(
            [5, 6, 70, 80],
            parse_command(["look", "--region", "5,6,70,80"]).arguments["region"],
        )
        look.validate_wire_arguments({"region": [0, 0, 1, 1]})
        for text in ("5,6,0,80", "5,6,70", "x,6,70,80", "5,6,70,80,1"):
            with (
                self.subTest(text=text),
                self.assertRaisesRegex(ValueError, "X,Y,WIDTH,HEIGHT"),
            ):
                parse_command(["look", "--region", text])
        for value in ([0, 0, 0, 1], [0, 0, 1], [0, -1, 1, 1], [0, 0, 1.5, 1]):
            with self.subTest(value=value), self.assertRaises(ValueError):
                look.validate_wire_arguments({"region": value})

    def test_drag_without_a_ref_needs_one_end(self) -> None:
        drag = registry.command_for_operation("page.drag")
        assert drag is not None

        drag.validate_wire_arguments({"from_point": [1, 2], "to_point": [3, 4]})
        drag.validate_wire_arguments({"from_point": [1, 2], "by": [3, 0]})
        drag.validate_wire_arguments({"to_point": [3, 4], "hold": True})
        drag.validate_wire_arguments({"by": [3, 0], "hold": False})
        for invalid in (
            {"from_point": [1, 2]},
            {"hold": True},
            {"from_point": [1, 2], "to_point": [3, 4], "by": [3, 0]},
            {"from_point": [1, 2], "to_ref": "@e2"},
        ):
            with (
                self.subTest(arguments=invalid),
                self.assertRaisesRegex(
                    ValueError, "drag without a @REF needs --to X,Y or --by DX,DY"
                ),
            ):
                drag.validate_wire_arguments(invalid)

    def test_drag_release_stands_alone(self) -> None:
        drag = registry.command_for_operation("page.drag")
        assert drag is not None

        drag.validate_wire_arguments({"release": True, "hold": False})
        for extra in (
            {"hold": True},
            {"by": [1, 0]},
            {"to_point": [1, 1]},
            {"from_point": [1, 1]},
            {"ref": "@e1"},
        ):
            with (
                self.subTest(extra=extra),
                self.assertRaisesRegex(ValueError, "--release takes no"),
            ):
                drag.validate_wire_arguments({"release": True, **extra})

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
        command = registry.command_for_operation("diagnostics.capture.start")
        assert command is not None
        self.assertEqual(
            "betake diagnostics capture start --operation OPERATION "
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
        self.assertEqual("diagnostics.capture.start", parsed.operation)
        self.assertEqual(3_600_000, parsed.arguments["duration_ms"])
        self.assertTrue(parsed.arguments["next_failure"])
        with self.assertRaisesRegex(
            ValueError, "required option missing: --next-failure"
        ):
            parse_command(
                [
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
        }
        waits = {
            "page.wait_ref",
            "page.wait_url",
            "page.wait_text",
            "page.wait_download",
        }
        for command in REGISTRY:
            with self.subTest(operation=command.operation):
                if command.operation in navigation | waits:
                    self.assertEqual(30_000, command.timeout_default_ms)
                elif command.operation == "tab.handoff":
                    self.assertEqual(
                        HANDOFF_DEFAULT_TIMEOUT_MS, command.timeout_default_ms
                    )
                elif command.kind is CommandKind.ACTION:
                    self.assertEqual(10_000, command.timeout_default_ms)

    def test_type_limit_grows_with_its_text_unless_given(self) -> None:
        text = "Long-Text! " * 200
        self.assertEqual(
            10_000 + 300 * len(text),
            parse_command(["type", "@e1", text]).arguments["timeout_ms"],
        )
        self.assertEqual(
            5_000,
            parse_command(["type", "@e1", text, "--timeout", "5s"]).arguments[
                "timeout_ms"
            ],
        )

    def test_type_limit_admits_the_keys_of_a_long_shifted_text(self) -> None:
        text = "A" * 5_000
        limit = cast(
            "int", parse_command(["type", "@e1", text]).arguments["timeout_ms"]
        )
        for seed in range(5):
            with self.subTest(seed=seed):
                plan = Plan(random.Random(seed))
                plan.wait(PAUSE_BEFORE_KEYS.high)
                plan.chord(tuple(key_named(name) for name in EDITING.to_end))
                plan.wait(KEY_GAP.high)
                plan.type(text)
                self.assertLess(admitted_ms(plan) + TARGET_READY_GRACE_MS, limit)

    def test_type_states_its_default_limit_in_help(self) -> None:
        self.assertIn(
            "--timeout defaults to 10s plus 0.3s per character",
            render_help(("type",)).replace("\n      ", " "),
        )

    def test_only_the_download_wait_names_what_its_timeout_means(self) -> None:
        self.assertEqual(
            {"page.wait_download"},
            {
                command.operation
                for command in REGISTRY
                if command.wait_timeout_detail is not None
            },
        )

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
                "page.match": (PlainResult.IMAGE_MATCHES, None),
                "page.measure": (PlainResult.IMAGE_CHANGE, None),
                "page.orient": (PlainResult.ROUND_TURNS, None),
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
                "tab.handoff": (PlainResult.HANDOFF_STARTED, None),
                "tab.take_back": (PlainResult.HANDOFF, None),
                "page.wait_download": (PlainResult.LATE_DOWNLOADS, None),
                "logs.list": (PlainResult.LOG_LIST, None),
                "logs.export": (PlainResult.LOG_EXPORT, "content"),
                "detection.report": (PlainResult.DETECTION_REPORT, None),
                "usage.report": (PlainResult.USAGE_REPORT, None),
                "security.status": (PlainResult.SECURITY_STATUS, None),
                "machine.setup": (PlainResult.FIELD, "report"),
                "view.status": (PlainResult.FIELD, "report"),
                "diagnostics.capture.start": (PlainResult.FIELD, "warning"),
                "diagnostics.capture.status": (PlainResult.CAPTURE_STATUS, None),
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
                "detection.report": "rows",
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
            "detection.report",
            "usage.report",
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
        self.assertEqual({Gate.BROWSER_RUNNING}, set(Gate))

    def test_runtime_browser_gate_matches_operations_that_require_a_context(
        self,
    ) -> None:
        browser_independent = {
            "request.status",
            "page.wait_download",
            "tab.take_back",
            "logs.list",
            "logs.export",
            "detection.report",
            "usage.report",
            "machine.setup",
            "view.setup",
            "view.status",
            "security.status",
            "diagnostics.capture.start",
            "diagnostics.capture.status",
            "diagnostics.capture.stop",
            "diagnostics.capture.purge",
        }
        self.assertEqual(
            {command.operation for command in REGISTRY} - browser_independent,
            {
                command.operation
                for command in REGISTRY
                if Gate.BROWSER_RUNNING in command.gates
            },
        )


if __name__ == "__main__":
    unittest.main()
