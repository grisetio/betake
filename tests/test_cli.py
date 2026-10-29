from __future__ import annotations

import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from live_web.cli import OperationError, ParsedCommand, main, parse_command
from live_web.client import ClientResult
from live_web.diagnostics import (
    DebugEvent,
    DebugEventType,
    DebugOutcome,
    DebugPhase,
    DebugTrace,
    DiagnosticStage,
    SanitizedCause,
)


class ParserContractTests(unittest.TestCase):
    def test_agent_grammar_maps_to_semantic_operations(self) -> None:
        cases = {
            ("open", "https://example.com"): "page.open",
            ("back",): "page.back",
            ("forward",): "page.forward",
            ("reload",): "page.reload",
            ("read",): "page.read",
            ("read", "@e1"): "page.read",
            ("read", "--full"): "page.read",
            ("snapshot", "-i", "@e2", "--full"): "page.snapshot",
            ("find", "role", "button", "--name", "Save"): "page.find_role",
            ("find", "role", "link", "--limit", "5", "--with-url"): "page.find_role",
            ("find", "label", "Email", "--full"): "page.find_label",
            ("find", "text", "Sign in", "--limit", "7"): "page.find_text",
            ("click", "@e3"): "page.click",
            ("hover", "@e3"): "page.hover",
            ("check", "@e3"): "page.check",
            ("uncheck", "@e3"): "page.uncheck",
            ("fill", "@e3", "replacement"): "page.fill",
            ("type", "@e3", "append"): "page.type",
            ("press", "@e3", "Enter"): "page.press",
            ("select", "@e3", "option-value"): "page.select",
            ("scroll", "down", "600"): "page.scroll",
            ("scroll", "@e3", "left", "25"): "page.scroll",
            ("wait", "@e3"): "page.wait_ref",
            ("wait", "@e3", "--state", "hidden"): "page.wait_ref",
            ("wait", "--url", "https://example.com/*"): "page.wait_url",
            ("wait", "--text", "Loaded"): "page.wait_text",
            ("get", "url"): "page.get_url",
            ("get", "title"): "page.get_title",
            ("get", "text", "@e4", "--full"): "page.get_text",
            ("get", "value", "@e4"): "page.get_value",
            ("get", "attribute", "@e4", "href"): "page.get_attribute",
            ("tab", "list", "--full"): "tab.list",
            ("tab", "new"): "tab.new",
            ("tab", "new", "http://127.0.0.1:8080/"): "tab.new",
            ("tab", "select", "tab-2"): "tab.select",
            ("tab", "close", "tab-2"): "tab.close",
            (
                "request",
                "status",
                "550e8400-e29b-41d4-a716-446655440000",
            ): "request.status",
            ("logs",): "logs.list",
            (
                "logs",
                "--failed",
                "--since",
                "2h",
                "--operation",
                "page.open",
                "--before",
                "42",
                "--full",
                "--json",
            ): "logs.list",
            ("logs", "export", "--before", "42", "--full"): "logs.export",
        }
        for argv, operation in cases.items():
            with self.subTest(argv=argv):
                self.assertEqual(operation, parse_command(list(argv)).operation)

    def test_administrator_grammar_maps_to_semantic_operations(self) -> None:
        cases = {
            ("admin", "setup"): "admin.setup",
            ("admin", "broker", "serve"): "admin.broker.serve",
            ("admin", "status"): "admin.status",
            ("admin", "browser", "start"): "admin.browser.start",
            ("admin", "browser", "stop"): "admin.browser.stop",
            ("admin", "takeover", "begin"): "admin.takeover.begin",
            ("admin", "takeover", "release"): "admin.takeover.release",
            ("admin", "detection", "report"): "admin.detection.report",
            ("admin", "tab", "list"): "admin.tab.list",
            ("admin", "tab", "claim", "tab-1", "session-default"): "admin.tab.claim",
            ("admin", "tab", "release", "tab-1"): "admin.tab.release",
            ("admin", "tab", "close", "tab-1"): "admin.tab.close",
            ("admin", "login", "https://example.com/login"): "admin.login",
            ("admin", "broker", "shutdown"): "admin.broker.shutdown",
        }
        for argv, operation in cases.items():
            with self.subTest(argv=argv):
                self.assertEqual(operation, parse_command(list(argv)).operation)

    def test_shared_flags_are_typed_and_kept_out_of_shell_payload(self) -> None:
        parsed = parse_command(
            [
                "click",
                "@e9",
                "--tab",
                "tab-7",
                "--timeout",
                "1.5s",
                "--queue-timeout",
                "2m",
                "--json",
            ]
        )
        self.assertEqual(
            {
                "ref": "@e9",
                "tab_id": "tab-7",
                "timeout_ms": 1500,
                "queue_timeout_ms": 120_000,
            },
            dict(parsed.arguments),
        )
        self.assertTrue(parsed.json)
        self.assertNotIn("click", parsed.arguments.values())

    def test_a_lone_ref_fills_the_first_optional_ref(self) -> None:
        moved = parse_command(["drag", "@e1", "--by", "-5,0"]).arguments
        dropped = parse_command(["drag", "@e1", "@e2"]).arguments
        free = parse_command(["drag", "--from", "1,2", "--to", "3,4"]).arguments

        self.assertEqual(
            ("@e1", None, [-5, 0]), (moved["ref"], moved.get("to_ref"), moved["by"])
        )
        self.assertEqual(("@e1", "@e2"), (dropped["ref"], dropped["to_ref"]))
        self.assertNotIn("ref", free)

    def test_debug_is_presentation_only_and_registry_scoped(self) -> None:
        parsed = parse_command(["get", "url", "--debug"])

        self.assertTrue(parsed.debug)
        self.assertNotIn("debug", parsed.arguments)
        for argv in (
            ["logs", "--debug"],
            ["logs", "export", "--debug"],
            ["admin", "logs", "--debug"],
            ["admin", "logs", "export", "--debug"],
            ["admin", "setup", "--debug"],
            ["admin", "broker", "serve", "--debug"],
            ["admin", "broker", "shutdown", "--debug"],
        ):
            with self.subTest(argv=argv), self.assertRaises(ValueError):
                parse_command(argv)

    def test_find_defaults_and_options_are_typed(self) -> None:
        default = parse_command(["find", "text", "match"])
        role_default = parse_command(["find", "role", "link"])
        with_url = parse_command(
            ["find", "role", "link", "--limit", "4", "--with-url", "--json"]
        )

        self.assertEqual(100, default.arguments["limit"])
        self.assertEqual(100, role_default.arguments["limit"])
        self.assertEqual(False, role_default.arguments["with_url"])
        self.assertEqual(4, with_url.arguments["limit"])
        self.assertEqual(True, with_url.arguments["with_url"])
        self.assertTrue(with_url.json)

    def test_find_full_and_limit_are_rejected_before_dispatch(self) -> None:
        for argv in (
            ["find", "role", "link", "--limit", "2", "--full"],
            ["find", "label", "Email", "--limit", "2", "--full"],
            ["find", "text", "match", "--limit", "2", "--full"],
        ):
            with self.subTest(argv=argv), self.assertRaises(ValueError):
                parse_command(argv)

    def test_registry_defaults_are_applied(self) -> None:
        self.assertEqual(
            30_000,
            parse_command(["open", "https://example.com"]).arguments["timeout_ms"],
        )
        self.assertEqual(
            10_000, parse_command(["click", "@e1"]).arguments["timeout_ms"]
        )
        self.assertEqual(30_000, parse_command(["wait", "@e1"]).arguments["timeout_ms"])
        self.assertEqual(10_000, parse_command(["tab", "new"]).arguments["timeout_ms"])
        self.assertEqual(
            10_000,
            parse_command(["tab", "select", "tab-1"]).arguments["timeout_ms"],
        )
        self.assertEqual(
            10_000,
            parse_command(["tab", "close", "tab-1"]).arguments["timeout_ms"],
        )
        self.assertEqual(
            120_000, parse_command(["get", "url"]).arguments["queue_timeout_ms"]
        )
        self.assertEqual("visible", parse_command(["wait", "@e1"]).arguments["state"])

    def test_search_and_fetch_arguments_are_typed(self) -> None:
        search = parse_command(["search", "two words", "--limit", "5"])
        self.assertEqual("web.search", search.operation)
        self.assertEqual("two words", search.arguments["query"])
        self.assertEqual(5, search.arguments["limit"])
        self.assertEqual(8, parse_command(["search", "q"]).arguments["limit"])
        fetch = parse_command(
            ["fetch", "https://a.example/x", "https://b.example/y", "--from", "9"]
        )
        self.assertEqual("web.fetch", fetch.operation)
        self.assertEqual(
            ["https://a.example/x", "https://b.example/y"], fetch.arguments["urls"]
        )
        self.assertEqual(9, fetch.arguments["from_byte"])
        self.assertTrue(
            parse_command(["fetch", "https://a.example", "--full"]).arguments["full"]
        )

    def test_tab_new_search_and_fetch_take_a_private_flag(self) -> None:
        for arguments in (
            ["tab", "new"],
            ["tab", "new", "https://a.example/"],
            ["search", "q"],
            ["fetch", "https://a.example/"],
        ):
            with self.subTest(arguments=arguments):
                self.assertIs(False, parse_command(arguments).arguments["private"])
                self.assertIs(
                    True,
                    parse_command([*arguments, "--private"]).arguments["private"],
                )
        self.assertEqual(
            "https://a.example/",
            parse_command(["tab", "new", "--private", "https://a.example/"]).arguments[
                "url"
            ],
        )

    def test_search_and_fetch_reject_out_of_range_arguments(self) -> None:
        urls = [f"https://site{index}.example/" for index in range(9)]
        for argv in (
            ["search"],
            ["search", "q", "--limit", "0"],
            ["search", "q", "--limit", "21"],
            ["fetch"],
            ["fetch", *urls],
            ["fetch", "example.com"],
            ["fetch", "https://a.example", "--from", "0"],
            ["fetch", "https://a.example", "--tab", "tab-1"],
        ):
            with self.subTest(argv=argv), self.assertRaises(ValueError):
                parse_command(argv)

    def test_fetch_accepts_the_largest_url_set(self) -> None:
        urls = [f"https://site{index}.example/" for index in range(8)]
        self.assertEqual(urls, parse_command(["fetch", *urls]).arguments["urls"])

    def test_options_can_precede_or_follow_positionals(self) -> None:
        before = parse_command(["snapshot", "--tab", "tab-1", "-i", "@e2"])
        after = parse_command(["snapshot", "@e2", "-i", "--tab", "tab-1"])
        self.assertEqual(before.arguments, after.arguments)

    def test_separator_allows_option_like_text(self) -> None:
        parsed = parse_command(["fill", "@e1", "--", "--not-an-option"])
        self.assertEqual("--not-an-option", parsed.arguments["text"])

    def test_separator_allows_option_like_option_values(self) -> None:
        parsed = parse_command(["wait", "--text", "--", "--not-ready"])
        self.assertEqual("--not-ready", parsed.arguments["text"])

    def test_invalid_arguments_raise_usage_error(self) -> None:
        invalid = [
            [],
            ["unknown"],
            ["open"],
            ["open", "file:///etc/passwd"],
            ["open", "example.com"],
            ["open", "https://exa mple.com"],
            ["open", "https://example.com:not-a-port"],
            ["back", "extra"],
            ["read", "@e1", "@e2"],
            ["snapshot", "-i", "-i"],
            ["find", "role"],
            ["find", "role", "button", "--name"],
            ["find", "role", "button", "--name", "--json"],
            ["find", "role", "button", "--with-url"],
            ["find", "role", "link", "--limit", "0"],
            ["find", "role", "link", "--limit", "-1"],
            ["find", "role", "link", "--limit", "many"],
            ["find", "role", "link", "--limit", "2", "--full"],
            ["find", "label"],
            ["find", "label", "Email", "--limit", "2", "--full"],
            ["find", "text"],
            ["click"],
            ["click", "button.save"],
            ["click", "@e0"],
            ["fill", "@e1"],
            ["press", "@e1"],
            ["select", "@e1"],
            ["scroll", "sideways", "10"],
            ["scroll", "down", "0"],
            ["scroll", "@e1", "down"],
            ["wait", "@e1", "--url", "https://example.com/*"],
            ["wait", "--url", "*", "--text", "done"],
            ["wait", "--url", "--json"],
            ["wait", "--state", "visible"],
            ["get", "html"],
            ["get", "attribute", "@e1"],
            ["tab", "new", "about:blank"],
            ["tab", "select"],
            ["tab", "close"],
            ["request", "status"],
            ["read", "--name", "x"],
            ["get", "url", "--full"],
            ["tab", "list", "--tab", "tab-1"],
            ["request", "status", "request-1", "--timeout", "1s"],
            ["logs", "--before", "0"],
            ["logs", "--since", "yesterday"],
            ["logs", "--operation", "not an identifier"],
            ["logs", "export", "--json"],
            ["click", "@e1", "--timeout", "0s"],
            ["click", "@e1", "--timeout", "ten"],
            ["click", "@e1", "--json", "--json"],
            ["admin"],
            ["admin", "browser"],
            ["admin", "workspace", "list"],
            ["admin", "session", "create"],
            ["admin", "tab", "claim", "tab-1"],
            ["admin", "tab", "release"],
            ["admin", "tab", "close"],
            ["admin", "request", "list"],
            ["admin", "request", "status", "request-1"],
            ["admin", "audit", "list"],
            ["admin", "login"],
            ["admin", "login", "http://example.com"],
            ["admin", "cookies", "import", "/Users/me/profile"],
            ["admin", "identity", "reset"],
            ["admin", "recovery", "status"],
            ["admin", "recovery", "retry"],
        ]
        for argv in invalid:
            with self.subTest(argv=argv), self.assertRaises(ValueError):
                parse_command(argv)


class CliContractTests(unittest.TestCase):
    def run_cli(self, argv: list[str]):
        sent: list[ParsedCommand] = []
        stdout = io.StringIO()
        stderr = io.StringIO()
        status = main(
            argv,
            dispatch=lambda command: sent.append(command) or 0,
            stdout=stdout,
            stderr=stderr,
        )
        return status, stdout.getvalue(), stderr.getvalue(), sent

    def test_invalid_syntax_exits_2_before_dispatch(self) -> None:
        status, stdout, stderr, sent = self.run_cli(["click", "#submit"])
        self.assertEqual(2, status)
        self.assertEqual("", stdout)
        self.assertIn("live-web: error:", stderr)
        self.assertEqual([], sent)

    def test_invalid_combination_exits_2_before_dispatch(self) -> None:
        status, _, _, sent = self.run_cli(["wait", "@e1", "--text", "done"])
        self.assertEqual(2, status)
        self.assertEqual([], sent)

    def test_valid_command_dispatches_one_typed_command(self) -> None:
        status, _, _, sent = self.run_cli(["scroll", "@e8", "down", "250"])
        self.assertEqual(0, status)
        self.assertEqual(1, len(sent))
        self.assertEqual("page.scroll", sent[0].operation)
        self.assertEqual(250, sent[0].arguments["pixels"])

    def test_typed_operation_failure_exits_1_with_registry_recovery(self) -> None:
        stdout = io.StringIO()
        stderr = io.StringIO()

        def fail(_command: ParsedCommand) -> int:
            raise OperationError("unknown_outcome", "the click may have started")

        status = main(
            ["click", "@e1"],
            dispatch=fail,
            stdout=stdout,
            stderr=stderr,
        )
        self.assertEqual(1, status)
        self.assertEqual("", stdout.getvalue())
        self.assertEqual(
            "unknown_outcome: the click may have started\n"
            "Try:\n"
            "  live-web request status REQUEST_ID\n",
            stderr.getvalue(),
        )

    def test_new_typed_failures_exit_1_with_registry_recovery(self) -> None:
        cases = (
            (
                ["open", "http://localhost:1/"],
                "navigation_failed",
                "navigation failed: connection_refused",
                "  live-web get url\n",
            ),
            (
                ["select", "@e1", "US"],
                "invalid_target",
                "select requires a native <select> element",
                (
                    "  live-web snapshot -i\n"
                    "  live-web find role ROLE\n"
                    "  live-web find label LABEL\n"
                    "  live-web find text TEXT\n"
                ),
            ),
            (
                ["read"],
                "browser_unavailable",
                "the browser is restarting; retry in about 5 seconds",
                "  live-web get url\n  live-web snapshot\n",
            ),
        )
        for argv, code, detail, continuation in cases:
            with self.subTest(code=code):
                stdout = io.StringIO()
                stderr = io.StringIO()

                def fail(
                    _command: ParsedCommand, code: str = code, detail: str = detail
                ) -> int:
                    raise OperationError(code, detail)

                status = main(argv, dispatch=fail, stdout=stdout, stderr=stderr)
                self.assertEqual(1, status)
                self.assertEqual("", stdout.getvalue())
                self.assertEqual(
                    f"{code}: {detail}\nTry:\n{continuation}", stderr.getvalue()
                )

    def test_restart_warning_prints_to_stderr_with_the_recovery_hint(self) -> None:
        warning = {
            "code": "browser_restarted",
            "detail": "the browser restarted at 2026-10-25T12:00:00Z; this session's earlier refs are gone; its tabs reopen at their last URL when used: tab-1",
            "restarted_at": "2026-10-25T12:00:00Z",
            "tab_ids": ["tab-1"],
        }
        result = ClientResult("request-1", {"url": "about:blank"}, (warning,))
        stdout = io.StringIO()
        stderr = io.StringIO()

        status = main(
            ["get", "url"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=stderr,
        )

        self.assertEqual(0, status)
        self.assertEqual("about:blank\n", stdout.getvalue())
        self.assertEqual(
            f"browser_restarted: {warning['detail']}\n"
            "Try:\n"
            "  live-web get url\n"
            "  live-web snapshot\n",
            stderr.getvalue(),
        )

    def test_tab_list_marks_tabs_that_are_not_loaded(self) -> None:
        tabs = [
            {
                "tab_id": "tab-1",
                "url": "https://a.test/",
                "title": "A",
                "current": False,
                "loaded": False,
            },
            {"tab_id": "tab-2", "url": "about:blank", "title": "", "current": True},
        ]
        result = ClientResult("request-1", {"tabs": tabs, "count": 2, "limit": 8}, ())
        stdout = io.StringIO()

        status = main(
            ["tab", "list"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=io.StringIO(),
        )

        self.assertEqual(0, status)
        self.assertEqual(
            "tabs: 2/8\n"
            "  tab-1\thttps://a.test/\tA\t(not loaded)\n"
            "* tab-2\tabout:blank\n",
            stdout.getvalue(),
        )

    def test_tab_list_marks_private_tabs(self) -> None:
        tabs = [
            {
                "tab_id": "tab-1",
                "url": "https://a.test/",
                "title": "A",
                "current": True,
                "private": True,
            },
            {
                "tab_id": "tab-2",
                "url": "https://b.test/",
                "title": "B",
                "current": False,
                "loaded": False,
                "private": True,
            },
            {"tab_id": "tab-3", "url": "about:blank", "title": "", "current": False},
        ]
        result = ClientResult("request-1", {"tabs": tabs, "count": 3, "limit": 8}, ())
        stdout = io.StringIO()

        status = main(
            ["tab", "list"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=io.StringIO(),
        )

        self.assertEqual(0, status)
        self.assertEqual(
            "tabs: 3/8\n"
            "* tab-1\thttps://a.test/\tA\t(private)\n"
            "  tab-2\thttps://b.test/\tB\t(private)\t(not loaded)\n"
            "  tab-3\tabout:blank\n",
            stdout.getvalue(),
        )

    def test_restart_warning_is_part_of_the_json_document(self) -> None:
        warning = {
            "code": "browser_restarted",
            "detail": "the browser restarted",
            "restarted_at": "2026-10-25T12:00:00Z",
            "tab_ids": ["tab-1"],
        }
        result = ClientResult("request-1", {"url": "about:blank"}, (warning,))
        stdout = io.StringIO()
        stderr = io.StringIO()

        status = main(
            ["get", "url", "--json"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=stderr,
        )

        self.assertEqual(0, status)
        self.assertEqual("", stderr.getvalue())
        self.assertEqual([warning], json.loads(stdout.getvalue())["warnings"])

    def test_warnings_without_a_recovery_rule_print_only_their_message(self) -> None:
        warning = {"code": "popup_closed_tab_limit", "detail": "popup tab-9 closed"}
        result = ClientResult("request-1", {"url": "about:blank"}, (warning,))
        stderr = io.StringIO()

        main(
            ["get", "url"],
            dispatch=lambda _command: result,
            stdout=io.StringIO(),
            stderr=stderr,
        )

        self.assertEqual(
            "popup_closed_tab_limit: popup tab-9 closed\n", stderr.getvalue()
        )

    def test_find_url_rows_render_four_json_aware_columns_and_more_notice(self) -> None:
        result = ClientResult(
            "request-1",
            {
                "matches": [
                    {
                        "ref": "@e1",
                        "role": "link",
                        "name": "Save\tchanges",
                        "url": "https://example.test/a?q=one\ttwo",
                    },
                    {"ref": "@e2", "role": "link", "name": None, "url": None},
                ],
                "has_more": True,
            },
        )
        stdout = io.StringIO()
        stderr = io.StringIO()

        status = main(
            ["find", "role", "link", "--with-url"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=stderr,
        )

        self.assertEqual(0, status)
        self.assertEqual(
            '@e1\tlink\t"Save\\tchanges"\t"https://example.test/a?q=one\\ttwo"\n'
            "@e2\tlink\tnull\tnull\n",
            stdout.getvalue(),
        )
        self.assertEqual("more matches available\n", stderr.getvalue())

    def test_search_plain_output_names_the_engine_and_numbers_results(self) -> None:
        result = ClientResult(
            "request-1",
            {
                "engine": "google",
                "skipped": [{"engine": "duckduckgo", "reason": "site_cooling_down"}],
                "results": [
                    {"title": "One", "url": "https://a.example/", "snippet": "first"},
                    {"title": "Two", "url": "https://b.example/", "snippet": ""},
                ],
            },
        )
        stdout = io.StringIO()

        status = main(
            ["search", "q"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=io.StringIO(),
        )

        self.assertEqual(0, status)
        self.assertEqual(
            "engine: google (skipped: duckduckgo site_cooling_down)\n"
            "1. One\n   https://a.example/\n   first\n"
            "2. Two\n   https://b.example/\n",
            stdout.getvalue(),
        )

    def test_search_without_results_says_so(self) -> None:
        result = ClientResult(
            "request-1", {"engine": "bing", "skipped": [], "results": []}
        )
        stdout = io.StringIO()

        main(
            ["search", "q"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=io.StringIO(),
        )

        self.assertEqual("engine: bing\nno results\n", stdout.getvalue())

    def test_fetch_with_find_reports_matches_or_that_it_shows_the_page(
        self,
    ) -> None:
        def page(
            url: str, content: str, matches: int, total: int, **extra: object
        ) -> dict[str, object]:
            fields: dict[str, object] = {
                **extra,
                "url": url,
                "final_url": url,
                "title": "T",
                "extraction": "article",
                "content": content,
                "from": 0,
                "returned_bytes": len(content),
                "total_bytes": total,
                "matches": matches,
            }
            if total > len(content):
                fields["truncated"] = True
                fields["continue"] = f"live-web fetch {url} --from {len(content)}"
            return fields

        result = ClientResult(
            "request-1",
            {
                "pages": [
                    page(
                        "https://a.example/",
                        "Population 9",
                        1,
                        12,
                        loaded_seconds_ago=14,
                    ),
                    page("https://b.example/", "Page text", 0, 30),
                ]
            },
        )
        stdout = io.StringIO()

        main(
            [
                "fetch",
                "https://a.example/",
                "https://b.example/",
                "--find",
                "population",
            ],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=io.StringIO(),
        )

        self.assertEqual(
            '== https://a.example/ "T" (loaded 14 s ago; 1 match)\nPopulation 9\n'
            '== https://b.example/ "T" '
            "(no line matches, so this is the page itself; bytes 0-9 of 30)\n"
            "Page text\n"
            "truncated at byte 9 of 30; continue: "
            "live-web fetch https://b.example/ --from 9\n",
            stdout.getvalue(),
        )

    def test_fetch_plain_output_has_one_header_per_url_and_one_continuation(
        self,
    ) -> None:
        result = ClientResult(
            "request-1",
            {
                "pages": [
                    {
                        "url": "https://a.example/",
                        "final_url": "https://a.example/home",
                        "title": "A",
                        "extraction": "article",
                        "content": "body",
                        "from": 0,
                        "returned_bytes": 4,
                        "total_bytes": 9,
                        "truncated": True,
                        "continue": "live-web fetch https://a.example/ --from 4",
                    },
                    {
                        "url": "https://b.example/",
                        "error": {"code": "site_cooling_down", "detail": "wait"},
                    },
                ]
            },
        )
        stdout = io.StringIO()

        main(
            ["fetch", "https://a.example/", "https://b.example/"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=io.StringIO(),
        )

        self.assertEqual(
            '== https://a.example/ => https://a.example/home "A" (bytes 0-4 of 9)\n'
            "body\n"
            "truncated at byte 4 of 9; continue: "
            "live-web fetch https://a.example/ --from 4\n"
            "== https://b.example/ failed: site_cooling_down: wait\n",
            stdout.getvalue(),
        )

    def test_find_text_rows_render_name_and_text_columns(self) -> None:
        result = ClientResult(
            "request-1",
            {
                "matches": [
                    {
                        "ref": "@e1",
                        "role": "listitem",
                        "name": None,
                        "text": "first\titem",
                    },
                    {"ref": "@e2", "role": "button", "name": "Save", "text": "Save"},
                    {"ref": "@e3", "role": "generic", "name": None, "text": None},
                ],
            },
        )
        stdout = io.StringIO()

        status = main(
            ["find", "text", "item"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=io.StringIO(),
        )

        self.assertEqual(0, status)
        self.assertEqual(
            '@e1\tlistitem\tnull\t"first\\titem"\n'
            '@e2\tbutton\t"Save"\t"Save"\n'
            "@e3\tgeneric\tnull\tnull\n",
            stdout.getvalue(),
        )

    def test_find_text_rows_without_text_are_invalid(self) -> None:
        result = ClientResult(
            "request-1", {"matches": [{"ref": "@e1", "role": "listitem", "name": None}]}
        )
        stderr = io.StringIO()

        status = main(
            ["find", "text", "item"],
            dispatch=lambda _command: result,
            stdout=io.StringIO(),
            stderr=stderr,
        )

        self.assertEqual(1, status)
        self.assertIn("invalid match list result", stderr.getvalue())

    def test_find_plain_rows_keep_compact_shape_without_url_projection(self) -> None:
        result = ClientResult(
            "request-1",
            {
                "matches": [
                    {"ref": "@e1", "role": "button", "name": "Save"},
                    {"ref": "@e2", "role": "button", "name": None},
                ],
            },
        )
        stdout = io.StringIO()
        stderr = io.StringIO()

        status = main(
            ["find", "role", "button"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=stderr,
        )

        self.assertEqual(0, status)
        self.assertEqual('@e1\tbutton\t"Save"\n@e2\tbutton\n', stdout.getvalue())
        self.assertEqual("", stderr.getvalue())

    def test_list_truncation_keeps_content_on_stdout_and_notice_on_stderr(
        self,
    ) -> None:
        matches = [
            {"ref": f"@e{index}", "role": "button", "name": f"Item {index}"}
            for index in range(1, 101)
        ]
        result = ClientResult(
            "request-1",
            {
                "matches": matches,
                "truncated": True,
                "returned_items": 100,
                "total_items": 101,
                "returned_bytes": 6_181,
                "total_bytes": 6_245,
                "recovery": ["live-web find role button --full"],
            },
        )
        stdout = io.StringIO()
        stderr = io.StringIO()

        status = main(
            ["find", "role", "button"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=stderr,
        )

        self.assertEqual(0, status)
        self.assertEqual(
            "".join(f'@e{index}\tbutton\t"Item {index}"\n' for index in range(1, 101)),
            stdout.getvalue(),
        )
        self.assertEqual(
            "output_truncated: returned 6181 of 6245 UTF-8 bytes\n"
            "Try:\n"
            "  live-web find role button --full\n",
            stderr.getvalue(),
        )

    def test_redirected_read_keeps_the_same_arguments_and_stream_placement(
        self,
    ) -> None:
        result = ClientResult(
            "request-1",
            {
                "content": "first line\n",
                "truncated": True,
                "returned_bytes": 11,
                "total_bytes": 20_000,
                "recovery": ["live-web read --full"],
            },
        )
        sent: list[ParsedCommand] = []
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            stdout_path = root / "read.txt"
            stderr_path = root / "read.err"
            with (
                stdout_path.open("w", encoding="utf-8") as stdout,
                stderr_path.open("w", encoding="utf-8") as stderr,
            ):
                status = main(
                    ["read"],
                    dispatch=lambda command: sent.append(command) or result,
                    stdout=stdout,
                    stderr=stderr,
                )
            redirected_stdout = stdout_path.read_text(encoding="utf-8")
            redirected_stderr = stderr_path.read_text(encoding="utf-8")

        self.assertEqual(0, status)
        self.assertEqual("first line\n", redirected_stdout)
        self.assertEqual(
            "output_truncated: returned 11 of 20000 UTF-8 bytes\n"
            "Try:\n"
            "  live-web read --full\n",
            redirected_stderr,
        )
        self.assertEqual(1, len(sent))
        self.assertEqual("page.read", sent[0].operation)
        self.assertEqual(False, sent[0].arguments["full"])

    def test_plain_content_ends_its_last_line_once(self) -> None:
        cases = (
            (["read"], "Plain\ntwo", "Plain\ntwo\n"),
            (["read"], "Plain\ntwo\n", "Plain\ntwo\n"),
            (["read"], "", ""),
            (
                ["snapshot", "-i"],
                '- button "Save" [ref=e1]',
                '- button "Save" [ref=e1]\n',
            ),
            (["get", "text", "@e1"], "Save", "Save\n"),
        )
        for argv, content, expected in cases:
            with self.subTest(argv=argv, content=content):
                stdout = io.StringIO()
                status = main(
                    argv,
                    dispatch=lambda _command, content=content: ClientResult(
                        "request-1", {"content": content}
                    ),
                    stdout=stdout,
                    stderr=io.StringIO(),
                )
                self.assertEqual(0, status)
                self.assertEqual(expected, stdout.getvalue())

    def test_redirected_read_writes_opted_in_debug_trace_only_to_stderr(self) -> None:
        trace = DebugTrace(
            "22222222-2222-4222-8222-222222222222",
            (
                DebugEvent(DebugEventType.REQUEST, DebugPhase.ACCEPTED),
                DebugEvent(
                    DebugEventType.DIAGNOSTIC,
                    stage=DiagnosticStage.REQUEST_OUTPUT_BOUNDING,
                    cause=SanitizedCause.OUTPUT_LIMIT_EXCEEDED,
                ),
                DebugEvent(
                    DebugEventType.REQUEST,
                    DebugPhase.TERMINAL,
                    DebugOutcome.SUCCEEDED,
                ),
            ),
        )
        result = ClientResult(
            "request-1",
            {"content": "first line\n"},
            debug=trace,
        )
        stdout = io.StringIO()
        stderr = io.StringIO()

        status = main(
            ["read", "--debug"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=stderr,
        )

        self.assertEqual(0, status)
        self.assertEqual("first line\n", stdout.getvalue())
        self.assertEqual(
            "debug\t22222222-2222-4222-8222-222222222222\n"
            "debug\trequest\taccepted\n"
            "debug\tdiagnostic\trequest_output_bounding\toutput_limit_exceeded\n"
            "debug\trequest\tterminal\tsucceeded\n",
            stderr.getvalue(),
        )

    def test_json_debug_projection_is_explicit_on_success_and_failure(self) -> None:
        trace = DebugTrace(
            "22222222-2222-4222-8222-222222222222",
            (
                DebugEvent(DebugEventType.REQUEST, DebugPhase.ACCEPTED),
                DebugEvent(
                    DebugEventType.REQUEST,
                    DebugPhase.TERMINAL,
                    DebugOutcome.FAILED,
                    "wait_timeout",
                ),
            ),
        )

        def succeed(_command: ParsedCommand) -> ClientResult:
            return ClientResult("request-1", {"title": "Ready"}, debug=trace)

        plain_json = io.StringIO()
        explicit_json = io.StringIO()
        failed_json = io.StringIO()
        self.assertEqual(
            0,
            main(
                ["get", "title", "--json"],
                dispatch=succeed,
                stdout=plain_json,
                stderr=io.StringIO(),
            ),
        )
        self.assertEqual(
            0,
            main(
                ["get", "title", "--json", "--debug"],
                dispatch=succeed,
                stdout=explicit_json,
                stderr=io.StringIO(),
            ),
        )

        def fail(_command: ParsedCommand) -> ClientResult:
            raise OperationError(
                "wait_timeout", "operation timed out", "request-2", debug=trace
            )

        self.assertEqual(
            1,
            main(
                ["get", "title", "--json", "--debug"],
                dispatch=fail,
                stdout=failed_json,
                stderr=io.StringIO(),
            ),
        )

        self.assertNotIn("debug", json.loads(plain_json.getvalue()))
        self.assertEqual(
            trace.to_message(), json.loads(explicit_json.getvalue())["debug"]
        )
        self.assertEqual(
            trace.to_message(), json.loads(failed_json.getvalue())["debug"]
        )

    def test_plain_log_listing_is_newest_first_sanitized_projection(self) -> None:
        result = ClientResult(
            "request-1",
            {
                "records": [
                    {
                        "sequence": 12,
                        "timestamp": "2026-01-02T03:04:05.000000Z",
                        "event_type": "request.terminal",
                        "operation": "page.open",
                        "outcome": "failed",
                        "error_code": "wait_timeout",
                        "trace_id": "22222222-2222-4222-8222-222222222222",
                    }
                ],
                "next_before": 12,
                "recovery": ["live-web logs --before 12"],
            },
        )
        stdout = io.StringIO()
        stderr = io.StringIO()

        status = main(
            ["logs"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=stderr,
        )

        self.assertEqual(0, status)
        self.assertEqual(
            "12\t2026-01-02T03:04:05.000000Z\trequest.terminal"
            "\tpage.open\tfailed\twait_timeout\n",
            stdout.getvalue(),
        )
        self.assertEqual(
            "More records:\n  live-web logs --before 12\n", stderr.getvalue()
        )

    def test_log_export_emits_json_lines_and_continuation(self) -> None:
        result = ClientResult(
            "request-1",
            {
                "content": '{"sequence":12,"event_type":"request.terminal"}\n',
                "next_before": 12,
                "recovery": ["live-web logs export --before 12"],
            },
        )
        stdout = io.StringIO()
        stderr = io.StringIO()

        status = main(
            ["logs", "export"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=stderr,
        )

        self.assertEqual(0, status)
        self.assertEqual(
            '{"sequence":12,"event_type":"request.terminal"}\n',
            stdout.getvalue(),
        )
        self.assertEqual(
            "More records:\n  live-web logs export --before 12\n",
            stderr.getvalue(),
        )

    def test_transport_os_error_has_a_clean_diagnostic(self) -> None:
        stdout = io.StringIO()
        stderr = io.StringIO()

        def fail(_command: ParsedCommand) -> int:
            raise FileNotFoundError(2, "No such file or directory", "broker.sock")

        status = main(
            ["get", "url"],
            dispatch=fail,
            stdout=stdout,
            stderr=stderr,
        )
        self.assertEqual(1, status)
        self.assertEqual("", stdout.getvalue())
        self.assertEqual(
            "live-web: [Errno 2] No such file or directory: 'broker.sock'\n",
            stderr.getvalue(),
        )

    def test_plain_administrator_status_uses_two_ordered_scalar_lines(self) -> None:
        stdout = io.StringIO()
        stderr = io.StringIO()
        result = ClientResult(
            "request-1",
            {"broker_state": "running", "browser_state": "recovering"},
        )

        status = main(
            ["admin", "status"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=stderr,
        )

        self.assertEqual(0, status)
        self.assertEqual(
            "broker_state=running\nbrowser_state=recovering\n", stdout.getvalue()
        )
        self.assertEqual("", stderr.getvalue())

    def test_plain_administrator_status_appends_the_last_launch_failure(
        self,
    ) -> None:
        stdout = io.StringIO()
        stderr = io.StringIO()
        result = ClientResult(
            "request-1",
            {
                "broker_state": "running",
                "browser_state": "failed",
                "launch_failure_cause": "read_only_filesystem",
                "launch_failed_at": "2026-10-26T09:14:03Z",
                "launch_failures": 4,
            },
        )

        status = main(
            ["admin", "status"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=stderr,
        )

        self.assertEqual(0, status)
        self.assertEqual(
            "broker_state=running\n"
            "browser_state=failed\n"
            "launch_failure_cause=read_only_filesystem\n"
            "launch_failed_at=2026-10-26T09:14:03Z\n"
            "launch_failures=4\n",
            stdout.getvalue(),
        )
        self.assertEqual("", stderr.getvalue())

    def test_plain_administrator_status_rejects_an_invalid_launch_failure(
        self,
    ) -> None:
        stdout = io.StringIO()
        stderr = io.StringIO()
        result = ClientResult(
            "request-1",
            {
                "broker_state": "running",
                "browser_state": "failed",
                "launch_failure_cause": "read_only_filesystem",
                "launch_failed_at": "2026-10-26T09:14:03Z",
                "launch_failures": True,
            },
        )

        status = main(
            ["admin", "status"],
            dispatch=lambda _command: result,
            stdout=stdout,
            stderr=stderr,
        )

        self.assertEqual(1, status)
        self.assertEqual("", stdout.getvalue())
        self.assertIn("invalid status result", stderr.getvalue())

    def test_plain_capture_status_shows_state_and_operation(self) -> None:
        for result, expected in (
            ({"active": False, "operation": None}, "inactive\n"),
            ({"active": True, "operation": "page.read"}, "active page.read\n"),
        ):
            with self.subTest(result=result):
                stdout = io.StringIO()
                status = main(
                    ["admin", "diagnostics", "capture", "status"],
                    dispatch=lambda _command, value=result: ClientResult(
                        "request-1", value
                    ),
                    stdout=stdout,
                    stderr=io.StringIO(),
                )
                self.assertEqual(0, status)
                self.assertEqual(expected, stdout.getvalue())

    def test_broker_serve_dispatches_locally_without_a_terminal(self) -> None:
        stdout = io.StringIO()
        stderr = io.StringIO()
        with mock.patch(
            "live_web.installation.serve_installation_from_environment",
            return_value=0,
        ) as serve:
            status = main(
                ["admin", "broker", "serve"],
                stdout=stdout,
                stderr=stderr,
            )

        self.assertEqual(0, status)
        self.assertEqual("", stdout.getvalue())
        self.assertEqual("", stderr.getvalue())
        serve.assert_called_once_with()

    def test_help_never_dispatches(self) -> None:
        status, stdout, stderr, sent = self.run_cli(["--help"])
        self.assertEqual(0, status)
        self.assertIn("live-web open URL", stdout)
        self.assertEqual("", stderr)
        self.assertEqual([], sent)

    def test_unknown_help_topic_exits_2_without_dispatch(self) -> None:
        for argv in (["unknown", "--help"], ["admin", "unknown", "--help"]):
            with self.subTest(argv=argv):
                status, stdout, stderr, sent = self.run_cli(argv)
                self.assertEqual(2, status)
                self.assertEqual("", stdout)
                self.assertIn("unknown help topic", stderr)
                self.assertEqual([], sent)

    def test_help_command_prints_the_help_flag_output_for_its_topic(self) -> None:
        cases = (
            (["help"], ["--help"]),
            (["help", "read"], ["read", "--help"]),
            (["help", "find", "text"], ["find", "text", "--help"]),
            (["help", "find", "text", "Ready"], ["find", "text", "Ready", "-h"]),
            (["help", "admin", "tab"], ["admin", "tab", "--help"]),
            (["help", "--help"], ["--help"]),
            (["help", "unknown"], ["unknown", "--help"]),
        )
        for argv, flag_argv in cases:
            with self.subTest(argv=argv):
                self.assertEqual(self.run_cli(flag_argv), self.run_cli(argv))
                self.assertEqual([], self.run_cli(argv)[3])

    def test_help_lists_the_help_command(self) -> None:
        for argv in (["help"], ["help", "read"], ["help", "admin"]):
            with self.subTest(argv=argv):
                _, stdout, _, _ = self.run_cli(argv)
                self.assertIn("\n  live-web help [COMMAND...]\n", stdout)

    def test_help_token_after_separator_is_dispatched_as_text(self) -> None:
        for text in ("-h", "--help"):
            with self.subTest(text=text):
                status, stdout, stderr, sent = self.run_cli(["fill", "@e1", "--", text])
                self.assertEqual(0, status)
                self.assertEqual("", stdout)
                self.assertEqual("", stderr)
                self.assertEqual(1, len(sent))
                self.assertEqual(text, sent[0].arguments["text"])


if __name__ == "__main__":
    unittest.main()
