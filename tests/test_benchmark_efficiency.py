from __future__ import annotations

import os
import re
import sys
import unittest
import urllib.request
from pathlib import Path

from benchmark.efficiency.harness import HarnessError, ref_for
from benchmark.efficiency.metrics import (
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
    browser_pids,
    cpu_percent,
    parse_process_list,
)
from betake.browser_processes import ProcessRecord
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
