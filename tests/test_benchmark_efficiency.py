from __future__ import annotations

import os
import re
import subprocess
import sys
import tempfile
import unittest
import urllib.request
from pathlib import Path

from benchmark.binaries import binaries
from benchmark.efficiency.harness import (
    JSON_FLAG,
    SESSION_PREFIX,
    Commands,
    HarnessError,
    _measure_commands,
    ref_for,
)
from benchmark.efficiency.metrics import (
    HarnessSettings,
    nearest_rank,
    summarize,
)
from benchmark.efficiency.pages import (
    ADD_BUTTON,
    DOCS_HREF,
    DOCS_LINK,
    LOOPBACK_HOST,
    NAME_FIELD,
    PAGE_SET,
    SEARCH_FIELD,
    LoopbackSite,
    build_site,
)
from benchmark.efficiency.usage import (
    MacUsageReader,
    ProcessRecord,
    browser_pids,
    cpu_percent,
    parse_process_list,
)
from tests.fake_binaries import (
    LAUNCH_FILE,
    RECORD_ENV,
    issued,
    span_ms,
    write_fake_binaries,
)
from tests.hang_guard import HANG_GUARD_SECONDS

BROWSER_DIR = Path("/opt/browsers/firefox")
HARNESS_PID = 100


def record(pid: int, parent: int, command: str, defunct: bool = False) -> ProcessRecord:
    return ProcessRecord(pid, parent, "Thu Oct 30 00:00:00 2026", command, defunct)


class StatisticsTests(unittest.TestCase):
    def test_p95_is_the_nearest_rank(self) -> None:
        self.assertEqual(19, nearest_rank([float(n) for n in range(1, 21)], 0.95))
        self.assertEqual(29, nearest_rank([float(n) for n in range(30, 0, -1)], 0.95))
        self.assertEqual(7, nearest_rank([7.0], 0.95))
        with self.assertRaises(ValueError):
            nearest_rank([], 0.95)

    def test_summary_reports_median_and_p95(self) -> None:
        summary = summarize([30.0, 10.0, 20.0, 40.0])

        self.assertEqual(25.0, summary["median"])
        self.assertEqual(40.0, summary["p95"])
        self.assertEqual([30.0, 10.0, 20.0, 40.0], summary["samples"])

    def test_idle_cpu_counts_each_process_over_the_window(self) -> None:
        before = {1: 1.0, 2: 2.0}
        after = {1: 1.5, 3: 0.25}

        self.assertEqual(15.0, cpu_percent(before, after, 5.0))
        with self.assertRaises(ValueError):
            cpu_percent(before, after, 0)


class BrowserProcessTests(unittest.TestCase):
    def test_only_the_harness_browser_tree_counts(self) -> None:
        main = f"{BROWSER_DIR}/Firefox.app/Contents/MacOS/firefox -headless"
        content = (
            f"{BROWSER_DIR}/Firefox.app/Contents/MacOS/plugin-container.app/"
            "Contents/MacOS/plugin-container -isForBrowser"
        )
        records = [
            record(HARNESS_PID, 1, "python -m benchmark.efficiency"),
            record(200, HARNESS_PID, "node playwright/driver run-driver"),
            record(300, 200, main),
            record(301, 300, content),
            record(302, 300, content, defunct=True),
            record(303, 300, f"{BROWSER_DIR}-other/firefox -contentproc"),
            record(400, 1, main),
        ]

        self.assertEqual((300, 301), browser_pids(records, HARNESS_PID, BROWSER_DIR))

    def test_the_process_list_keeps_whole_commands(self) -> None:
        output = (
            "  300   200 /opt/browsers/firefox/Firefox.app/Contents/MacOS/firefox "
            "-headless\n"
            "  301   300 /opt/browsers/firefox/plugin-container -isForBrowser\n"
            "garbage\n"
        )

        records = parse_process_list(output)

        self.assertEqual(
            [(300, 200), (301, 300)], [(r.pid, r.parent_pid) for r in records]
        )
        self.assertEqual(
            "/opt/browsers/firefox/plugin-container -isForBrowser", records[1].command
        )

    @unittest.skipUnless(sys.platform == "darwin", "proc_pid_rusage is macOS only")
    def test_usage_reads_a_live_process(self) -> None:
        usage = MacUsageReader().read(os.getpid())

        assert usage is not None
        self.assertGreater(usage.phys_footprint_bytes, 0)
        self.assertGreater(usage.resident_bytes, 0)
        self.assertGreater(usage.cpu_seconds, 0)


class PageSetTests(unittest.TestCase):
    def test_the_page_set_is_fixed(self) -> None:
        first = build_site()
        second = build_site()

        self.assertEqual(first, second)
        for name in PAGE_SET:
            self.assertIn(f"/{name}.html", first)

    def test_every_resource_a_page_names_is_served(self) -> None:
        site = build_site()

        for path, response in site.items():
            if not response.content_type.startswith("text/html"):
                continue
            for target in re.findall(
                r'(?:src|href)="(/[^"$]+)"', response.body.decode()
            ):
                with self.subTest(page=path, target=target):
                    self.assertIn(target, site)

    def test_the_form_page_carries_every_control_the_commands_act_on(self) -> None:
        form = build_site()["/form.html"].body.decode()

        for label in (ADD_BUTTON, NAME_FIELD, SEARCH_FIELD, DOCS_LINK):
            self.assertIn(label, form)
        self.assertIn(f'href="{DOCS_HREF}"', form)

    def test_the_site_serves_on_loopback_only(self) -> None:
        with LoopbackSite() as site:
            self.assertTrue(site.base_url.startswith(f"http://{LOOPBACK_HOST}:"))
            with urllib.request.urlopen(
                site.tab_url(1), timeout=HANG_GUARD_SECONDS
            ) as response:
                body = response.read()

        self.assertEqual(build_site()["/catalog.html"].body, body)
        self.assertTrue(
            site.tab_url(len(PAGE_SET)).endswith(f"/{PAGE_SET[0]}.html?n=5")
        )
        with self.assertRaises(ValueError):
            site.page_url("https://example.com")


class HarnessTests(unittest.TestCase):
    def test_refs_are_read_from_the_observed_page(self) -> None:
        content = "Full name [@e4 textbox empty]\nRead the docs [@e2] Add item [@e7]"

        self.assertEqual("@e4", ref_for(content, NAME_FIELD))
        self.assertEqual("@e2", ref_for(content, DOCS_LINK))
        self.assertEqual("@e7", ref_for(content, ADD_BUTTON))
        with self.assertRaises(HarnessError):
            ref_for(content, SEARCH_FIELD)


OBSERVED = (
    f"{NAME_FIELD} [@e4 textbox empty]\n{DOCS_LINK} [@e2] {ADD_BUTTON} [@e7]\n"
    f"{SEARCH_FIELD} [@e9 searchbox]"
)
REPLIES = {
    "read": {"status": "succeeded", "result": {"content": OBSERVED}},
    "get": {"status": "succeeded", "result": {"value": DOCS_HREF}},
}
ROUND = ("open", "read", "click", "fill", "type", "get")
PARSE_ERROR_EXIT = 2


class BoundaryCommandTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.data_dir = self.root / "data"

    def commands(self, replies: dict[str, dict[str, object]]) -> Commands:
        chosen = write_fake_binaries(self.root, replies)
        environment = {
            RECORD_ENV: str(self.root),
            "BETAKE_DATA_DIR": str(self.data_dir),
            "BETAKE_SOCKET_PATH": str(self.root / "broker.sock"),
        }
        broker = subprocess.Popen([str(chosen.broker)], env=environment)
        self.addCleanup(broker.wait)
        self.addCleanup(broker.terminate)
        while not (self.root / LAUNCH_FILE).is_file():
            self.assertIsNone(broker.poll())
        return Commands(chosen.cli, environment, self.data_dir)

    def test_each_command_is_the_named_cli_timed_by_the_broker_s_journal(
        self,
    ) -> None:
        with LoopbackSite() as site:
            timings = _measure_commands(
                self.commands(REPLIES),
                site,
                HarnessSettings(command_iterations=2, command_warmup_rounds=1),
            )
        sent = issued(self.root)

        self.assertEqual(list(ROUND) * 3, [entry["argv"][0] for entry in sent])
        self.assertEqual({f"{SESSION_PREFIX}0"}, {entry["session"] for entry in sent})
        self.assertEqual({JSON_FLAG}, {entry["argv"][-1] for entry in sent})
        self.assertEqual(["click", "@e7", JSON_FLAG], sent[2]["argv"])
        self.assertEqual(
            ["get", "attribute", "@e2", "href", JSON_FLAG], sent[5]["argv"]
        )
        self.assertEqual([span_ms(7), span_ms(13)], timings["open"]["samples"])
        self.assertEqual([span_ms(8), span_ms(14)], timings["observe"]["samples"])
        self.assertEqual(
            [span_ms(12), span_ms(18)], timings["get_attribute"]["samples"]
        )

    def test_the_project_s_cli_accepts_each_command_line_the_harness_issues(
        self,
    ) -> None:
        with LoopbackSite() as site:
            _measure_commands(
                self.commands(REPLIES),
                site,
                HarnessSettings(command_iterations=1, command_warmup_rounds=0),
            )
        environment = {
            name: value
            for name, value in os.environ.items()
            if not name.startswith("BETAKE_")
        } | {"BETAKE_SOCKET_PATH": str(self.root / "no-broker.sock")}
        for entry in issued(self.root):
            with self.subTest(argv=entry["argv"]):
                parsed = subprocess.run(
                    [str(binaries().cli), *entry["argv"]],
                    env=environment,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=60,
                    check=False,
                )
                self.assertNotEqual(0, parsed.returncode)
                self.assertNotEqual(PARSE_ERROR_EXIT, parsed.returncode, parsed.stderr)

    def test_a_failed_command_stops_the_run_with_its_code(self) -> None:
        commands = self.commands(
            {
                "open": {
                    "status": "failed",
                    "error": {"code": "navigation_failed", "detail": "no route"},
                }
            }
        )
        with self.assertRaisesRegex(
            HarnessError, "betake open failed: navigation_failed: no route"
        ):
            commands.run(0, "open", "http://127.0.0.1:1/")

    def test_a_request_the_command_did_not_make_is_not_timed_as_its_own(self) -> None:
        commands = self.commands({})
        commands.run(0, "open", "http://127.0.0.1:1/")
        write_fake_binaries(self.root, {})
        subprocess.run(
            [str(self.root / "betake"), "tab", "list"],
            env={
                RECORD_ENV: str(self.root),
                "BETAKE_DATA_DIR": str(self.data_dir),
            },
            check=True,
            capture_output=True,
        )
        with self.assertRaisesRegex(HarnessError, "holds 2 requests for betake read"):
            commands.run(0, "read")
