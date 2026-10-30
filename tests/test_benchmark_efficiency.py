from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
import urllib.request
from pathlib import Path

from benchmark.efficiency.__main__ import (
    TrackableOutputError,
    refuse_trackable_output,
)
from benchmark.efficiency.harness import HarnessError, ref_for, report_rows
from benchmark.efficiency.metrics import (
    METRICS,
    TAB_COUNTS,
    TIMED_COMMANDS,
    definitions,
    nearest_rank,
    summarize,
    tabs_per_gib,
    tabs_per_gib_total,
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
from live_web.browser_processes import ProcessRecord

BROWSER_DIR = Path("/opt/browsers/camoufox")
HARNESS_PID = 100


def record(pid: int, parent: int, command: str, defunct: bool = False) -> ProcessRecord:
    return ProcessRecord(pid, parent, "Thu Oct 30 00:00:00 2026", command, defunct)


def sample_report() -> dict[str, object]:
    return {
        "environment": {"browser_build": "158.0.1-beta.41"},
        "cold_start_fresh_profile_ms": 4100.0,
        "cold_start_ms": summarize([2100.0, 2000.0, 2200.0]),
        "tabs": [
            {
                "tabs": count,
                "phys_footprint_mib": 400.0 + 50 * count,
                "rss_mib": 1200.0 + 80 * count,
                "processes": 6,
                "idle_cpu_percent": 0.5,
            }
            for count in TAB_COUNTS
        ],
        "tabs_per_gib": 20.5,
        "tabs_per_gib_total": 14.6,
        "command_ms": {name: summarize([10.0, 12.0]) for name in TIMED_COMMANDS},
    }


class MetricDefinitionTests(unittest.TestCase):
    def test_every_reported_metric_has_one_definition(self) -> None:
        names = [metric.name for metric in METRICS]
        reported = {
            "cold_start_fresh_profile_ms",
            "cold_start_ms",
            "phys_footprint_mib",
            "rss_mib",
            "idle_cpu_percent",
            "tabs_per_gib",
            "tabs_per_gib_total",
            "command_ms",
        }

        self.assertEqual(len(names), len(set(names)))
        self.assertEqual(reported, set(definitions()))
        for definition in definitions().values():
            with self.subTest(definition=definition["name"]):
                self.assertTrue(all(definition.values()))

    def test_command_definition_names_every_timed_command(self) -> None:
        subject = definitions()["command_ms"]["subject"]

        for name in TIMED_COMMANDS:
            self.assertIn(name, subject)

    def test_the_definitions_serialize_into_the_report(self) -> None:
        self.assertEqual(definitions(), json.loads(json.dumps(definitions())))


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

    def test_tabs_per_gib_follows_the_footprint_slope(self) -> None:
        footprints = {count: 400.0 + 50 * count for count in TAB_COUNTS}

        self.assertEqual(20.5, tabs_per_gib(footprints))
        self.assertEqual(14.6, tabs_per_gib_total(footprints))

    def test_tabs_per_gib_needs_two_counts_and_growth(self) -> None:
        self.assertIsNone(tabs_per_gib({1: 400.0}))
        self.assertIsNone(tabs_per_gib({1: 400.0, 5: 390.0}))
        self.assertIsNone(tabs_per_gib_total({}))

    def test_idle_cpu_counts_each_process_over_the_window(self) -> None:
        before = {1: 1.0, 2: 2.0}
        after = {1: 1.5, 3: 0.25}

        self.assertEqual(15.0, cpu_percent(before, after, 5.0))
        with self.assertRaises(ValueError):
            cpu_percent(before, after, 0)


class BrowserProcessTests(unittest.TestCase):
    def test_only_the_harness_browser_tree_counts(self) -> None:
        main = f"{BROWSER_DIR}/Camoufox.app/Contents/MacOS/camoufox -headless"
        content = (
            f"{BROWSER_DIR}/Camoufox.app/Contents/MacOS/plugin-container.app/"
            "Contents/MacOS/plugin-container -isForBrowser"
        )
        records = [
            record(HARNESS_PID, 1, "python -m benchmark.efficiency"),
            record(200, HARNESS_PID, "node playwright/driver run-driver"),
            record(300, 200, main),
            record(301, 300, content),
            record(302, 300, content, defunct=True),
            record(303, 300, f"{BROWSER_DIR}-other/camoufox -contentproc"),
            record(400, 1, main),
        ]

        self.assertEqual((300, 301), browser_pids(records, HARNESS_PID, BROWSER_DIR))

    def test_the_process_list_keeps_whole_commands(self) -> None:
        output = (
            "  300   200 /opt/browsers/camoufox/Camoufox.app/Contents/MacOS/camoufox "
            "-headless\n"
            "  301   300 /opt/browsers/camoufox/plugin-container -isForBrowser\n"
            "garbage\n"
        )

        records = parse_process_list(output)

        self.assertEqual(
            [(300, 200), (301, 300)], [(r.pid, r.parent_pid) for r in records]
        )
        self.assertEqual(
            "/opt/browsers/camoufox/plugin-container -isForBrowser", records[1].command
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
            with urllib.request.urlopen(site.tab_url(1), timeout=5) as response:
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

    def test_the_summary_lists_every_measurement(self) -> None:
        rows = dict(report_rows(sample_report()))

        self.assertEqual("158.0.1-beta.41", rows["build"])
        self.assertEqual("2100.0", rows["cold start, median (ms)"])
        self.assertEqual("20.5", rows["tabs per GiB, marginal"])
        self.assertEqual(
            "1400.0 / 2800.0, 0.5",
            rows["20 tabs: footprint / RSS (MiB), idle CPU (%)"],
        )
        for name in TIMED_COMMANDS:
            self.assertEqual("11.0 / 12.0", rows[f"{name} median / p95 (ms)"])


class ReportOutputTests(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name).resolve()
        subprocess.run(["git", "init", "-q", str(self.root)], check=True)
        (self.root / ".gitignore").write_text(".work/\n", encoding="utf-8")

    def tearDown(self) -> None:
        self._temporary.cleanup()

    def test_a_report_that_git_would_track_is_refused(self) -> None:
        with self.assertRaises(TrackableOutputError):
            refuse_trackable_output(self.root / "report.json")

    def test_ignored_and_outside_paths_are_accepted(self) -> None:
        refuse_trackable_output(self.root / ".work" / "efficiency" / "report.json")
        with tempfile.TemporaryDirectory() as outside:
            refuse_trackable_output(Path(outside) / "report.json")
