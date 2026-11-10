from __future__ import annotations

import json
import re
import subprocess
import tempfile
import unittest
import urllib.error
import urllib.request
from collections.abc import Mapping, Sequence
from pathlib import Path

from benchmark.switch.cli import build_parser, public_findings
from benchmark.switch.detector_fixtures import (
    CREEP_PAGE,
    ORDER_PAGE,
    SCRIPTS,
    DetectorServer,
)
from benchmark.switch.detectors import (
    DETECTORS,
    DETECTORS_FILE,
    FIELD_TEXT,
    MISSING,
    PAGE_DETECTORS,
    PARSERS,
    PINS,
    SERVER_DETECTOR,
    DetectorResult,
    Status,
    Step,
    Verdict,
    compare,
    detector_findings,
    esbuild_command,
    parse_report,
    remote_hosts,
    run_record,
    run_scenario,
    think_times,
    unit_order,
)
from benchmark.switch.store import RunStore
from live_web.installation import BrokerEngine

A = BrokerEngine.CAMOUFOX
B = BrokerEngine.FIREFOX_PATCHED
RUN = "0123456789abcdef"

READ_CONTENT = (
    "Order seats\nSize S [@e1] Size M [@e2] Size L [@e3]\n"
    "Full name [@e4 textbox empty]\nEmail [@e5 textbox empty]\n"
    "Notes [@e6 textbox empty]\nGift wrap\n[@e7 checkbox]\n"
    'Shipping [@e8 combobox value "Standard"]\nHelp [@e9] Place order [@e10]\n'
)
LOOK_REFS = [
    {"ref": "@e11", "name": "Tile A", "box": [20, 100, 120, 80]},
    {"ref": "@e12", "name": "Tile B", "box": [152, 100, 120, 80]},
    {"ref": "@e13", "name": "Tile C", "box": [284, 100, 120, 80]},
    {"ref": "@e14", "name": "Seat map", "box": [20, 200, 480, 240]},
]


def double_agent(
    cls: str = "agent", human: float = 0.05, evidence: str = "sufficient"
) -> dict[str, object]:
    return {
        "class": cls,
        "probability": {"human": human, "bot": 0.05, "agent": 1 - human - 0.05},
        "evidence": evidence,
        "signals": [
            {"code": "text.fill_without_keys", "llr": 2.1},
            {"code": "bio.no_deceleration", "llr": 0},
            {"code": "env.real_gpu", "llr": -0.4},
        ],
    }


def record(
    engine: BrokerEngine,
    results: Mapping[str, DetectorResult],
    trial: int = 1,
) -> dict[str, object]:
    return {
        "engine": engine.value,
        "trial": trial,
        "detectors": {name: result.record() for name, result in results.items()},
    }


def reported(verdict: Verdict, *signals: str) -> DetectorResult:
    return DetectorResult(Status.REPORTED, verdict, None, tuple(signals))


class FakeCli:
    def __init__(self, failing: Sequence[str] = ()) -> None:
        self.calls: list[list[str]] = []
        self._failing = set(failing)

    def __call__(self, arguments: Sequence[str]) -> subprocess.CompletedProcess[str]:
        self.calls.append(list(arguments))
        verb = arguments[0]
        if verb in self._failing:
            body: dict[str, object] = {
                "status": "failed",
                "error": {"code": "invalid_target", "detail": "Ada Lovelace"},
            }
            return subprocess.CompletedProcess(list(arguments), 1, json.dumps(body), "")
        result: dict[str, object] = {}
        if verb == "read":
            result = {"content": READ_CONTENT}
        if verb == "look":
            result = {"path": "/tmp/x.png", "refs": LOOK_REFS}
        body = {"status": "succeeded", "result": result}
        return subprocess.CompletedProcess(list(arguments), 0, json.dumps(body), "")


class PinTests(unittest.TestCase):
    def test_every_pin_names_a_full_commit_an_mit_licence_and_an_entry(self) -> None:
        names = [pin.name for pin in PINS]

        self.assertEqual(len(names), len(set(names)))
        self.assertEqual(
            {"botscent", "double-agent", "botd", "fpscanner", "creepjs"}, set(names)
        )
        for pin in PINS:
            self.assertRegex(pin.commit, r"^[0-9a-f]{40}$")
            self.assertTrue(pin.repository.startswith("https://github.com/"))
            self.assertEqual("MIT", pin.licence)
            self.assertFalse(Path(pin.entry).is_absolute())
            self.assertNotIn("..", Path(pin.entry).parts)

    def test_every_detector_has_a_parser_and_a_script_on_the_page(self) -> None:
        self.assertEqual(set(DETECTORS), set(PARSERS))
        self.assertIn(SERVER_DETECTOR, DETECTORS)
        pages = ORDER_PAGE + CREEP_PAGE
        for name in PAGE_DETECTORS:
            self.assertIn(f'src="/bundles/{name}.js"', pages)

    def test_bundled_pins_become_iifes_and_the_prebuilt_one_is_only_transformed(
        self,
    ) -> None:
        by_name = {pin.name: pin for pin in PINS}

        bundled = esbuild_command(by_name["fpscanner"], Path("/out/fpscanner.js"))
        prebuilt = esbuild_command(by_name["creepjs"], Path("/out/creepjs.js"))

        self.assertIn("--bundle", bundled)
        self.assertIn("--format=iife", bundled)
        self.assertIn("--global-name=FpScannerLib", bundled)
        self.assertTrue(any(item.startswith("--define:__FP_") for item in bundled))
        self.assertNotIn("--bundle", prebuilt)
        self.assertIn("--outfile=/out/creepjs.js", prebuilt)

    def test_remote_hosts_lists_urls_and_stun_servers_but_not_loopback(self) -> None:
        text = (
            "fetch('https://m1.openfpcdn.io/x');'stun:stun4.l.google.com:19302';"
            "'http://127.0.0.1:9/x'"
        )

        self.assertEqual(["m1.openfpcdn.io", "stun4.l.google.com"], remote_hosts(text))


class ParseTests(unittest.TestCase):
    def test_botscent_halves_keep_reasons_and_the_agent_name(self) -> None:
        page = parse_report("botscent", {"type": "human", "reasons": []})
        server = parse_report(
            SERVER_DETECTOR,
            {
                "type": "agent",
                "agent_name": "chatgpt-user",
                "reasons": ["ua.declared-agent-token"],
            },
        )

        self.assertEqual((Verdict.HUMAN, ()), (page.verdict, page.signals))
        self.assertIs(Verdict.AGENT, server.verdict)
        self.assertEqual(
            ("agent_name:chatgpt-user", "ua.declared-agent-token"), server.signals
        )

    def test_double_agent_carries_positive_signals_and_marks_shadows(self) -> None:
        result = parse_report("double-agent", double_agent())

        self.assertIs(Verdict.AGENT, result.verdict)
        self.assertEqual(0.95, result.score)
        self.assertEqual(
            ("shadow:bio.no_deceleration", "text.fill_without_keys"), result.signals
        )

    def test_double_agent_insufficient_evidence_is_human_with_a_marker(self) -> None:
        result = parse_report(
            "double-agent", double_agent("human", 0.51, "insufficient")
        )

        self.assertIs(Verdict.HUMAN, result.verdict)
        self.assertIn("evidence.insufficient_automation", result.signals)

    def test_botd_names_the_detections_that_fired_and_the_bot_kind(self) -> None:
        result = parse_report(
            "botd",
            {
                "bot": True,
                "botKind": "webdriver",
                "detections": {"webDriver": True, "userAgent": False},
            },
        )

        self.assertIs(Verdict.AGENT, result.verdict)
        self.assertEqual(("kind:webdriver", "webDriver"), result.signals)

    def test_fpscanner_is_an_agent_when_any_fast_rule_fires(self) -> None:
        clean = parse_report("fpscanner", {"detected": {"hasWebdriver": False}})
        flagged = parse_report(
            "fpscanner", {"detected": {"hasWebdriver": True, "hasCDP": False}}
        )

        self.assertIs(Verdict.HUMAN, clean.verdict)
        self.assertEqual(
            (Verdict.AGENT, ("hasWebdriver",)), (flagged.verdict, flagged.signals)
        )

    def test_creepjs_judges_headless_and_stealth_ratings_and_names_lies(self) -> None:
        body = {
            "likeHeadlessRating": 25,
            "headlessRating": 0,
            "stealthRating": 0,
            "likeHeadless": ["noTaskbar"],
            "headless": [],
            "stealth": [],
            "lies": ["Navigator.userAgent"],
        }

        quiet = parse_report("creepjs", body)
        stealthy = parse_report("creepjs", {**body, "stealthRating": 20})

        self.assertEqual((Verdict.HUMAN, 0.25), (quiet.verdict, quiet.score))
        self.assertEqual(
            ("lies.Navigator.userAgent", "likeHeadless.noTaskbar"),
            quiet.signals,
        )
        self.assertIs(Verdict.AGENT, stealthy.verdict)

    def test_errors_and_malformed_reports_fail_without_their_text(self) -> None:
        errored = parse_report("botd", {"error": "TypeError"})
        prose = parse_report("botd", {"error": "the page said Ada Lovelace"})
        malformed = parse_report("double-agent", {"class": "maybe"})

        self.assertEqual((Status.FAILED, "TypeError"), (errored.status, errored.error))
        self.assertEqual("unnamed", prose.error)
        self.assertIs(Status.FAILED, malformed.status)


class CompareTests(unittest.TestCase):
    def test_identical_engines_produce_no_finding(self) -> None:
        same = {"double-agent": reported(Verdict.AGENT, "text.fill_without_keys")}

        self.assertEqual([], compare([record(A, same), record(B, same)]))

    def test_more_candidate_runs_judged_agent_is_a_finding(self) -> None:
        human = {"botd": reported(Verdict.HUMAN)}
        agent = {"botd": reported(Verdict.AGENT)}
        records = [
            record(A, human, 1),
            record(B, agent, 1),
            record(A, human, 2),
            record(B, human, 2),
        ]

        findings = compare(records)

        self.assertEqual(["detector:botd"], [finding.key for finding in findings])
        self.assertIn("1 of 2 firefox-patched runs", findings[0].summary)

    def test_a_signal_only_on_the_candidate_is_a_finding_but_a_shadow_is_not(
        self,
    ) -> None:
        base = {"double-agent": reported(Verdict.AGENT, "a")}
        cand = {"double-agent": reported(Verdict.AGENT, "a", "b", "shadow:c")}

        findings = compare([record(A, base), record(B, cand)])

        self.assertEqual(["detector:double-agent"], [item.key for item in findings])
        self.assertIn("signals only on firefox-patched: b", findings[0].summary)
        self.assertNotIn("shadow", findings[0].summary)

    def test_a_worse_baseline_or_a_missing_engine_is_not_a_finding(self) -> None:
        records = [
            record(A, {"botd": reported(Verdict.AGENT, "x"), "fpscanner": MISSING}),
            record(B, {"botd": reported(Verdict.HUMAN), "fpscanner": MISSING}),
            record(B, {"creepjs": reported(Verdict.AGENT, "y")}),
        ]

        self.assertEqual([], compare(records))


class DetectorFindingTests(unittest.TestCase):
    def every(self, verdict: Verdict) -> dict[str, DetectorResult]:
        return {name: reported(verdict) for name in DETECTORS}

    def test_complete_equal_runs_produce_no_finding(self) -> None:
        records = [
            record(A, self.every(Verdict.HUMAN)),
            record(B, self.every(Verdict.HUMAN)),
        ]

        self.assertEqual([], detector_findings(records))

    def test_a_detector_silent_on_an_engine_is_a_finding(self) -> None:
        partial = self.every(Verdict.HUMAN) | {"botd": MISSING}
        records = [record(A, self.every(Verdict.HUMAN)), record(B, partial)]

        findings = detector_findings(records)

        self.assertEqual(["detector:botd:unreported"], [item.key for item in findings])
        self.assertIn("firefox-patched", findings[0].summary)
        self.assertEqual(len(DETECTORS), len(detector_findings([])))

    def test_the_hard_site_gate_receives_detector_findings(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = RunStore(Path(directory))
            store.append(DETECTORS_FILE, record(A, self.every(Verdict.HUMAN)))

            hard, _real = public_findings(store)

        self.assertEqual(
            {f"detector:{name}:unreported" for name in DETECTORS},
            {finding.key for finding in hard},
        )

    def test_worse_verdicts_are_kept(self) -> None:
        records = [
            record(A, self.every(Verdict.HUMAN)),
            record(B, self.every(Verdict.HUMAN) | {"botd": reported(Verdict.AGENT)}),
        ]

        self.assertEqual(
            ["detector:botd"], [item.key for item in detector_findings(records)]
        )


class ScenarioTests(unittest.TestCase):
    def test_the_scenario_uses_every_command_through_refs_and_points(self) -> None:
        cli = FakeCli()
        slept: list[float] = []
        pauses = think_times(7, 64)

        steps = run_scenario(
            "http://127.0.0.1:1/order?run=x", cli, iter(pauses), slept.append
        )

        verbs = [call[0] for call in cli.calls]
        self.assertEqual(
            [
                "open",
                "read",
                "click",
                "check",
                "fill",
                "type",
                "select",
                "type",
                "hover",
                "scroll",
                "look",
                "click",
                "drag",
                "drag",
                "scroll",
                "press",
                "click",
            ],
            verbs,
        )
        self.assertTrue(all(call[-1] == "--json" for call in cli.calls))
        self.assertIn(["click", "@e2", "--json"], cli.calls)
        self.assertIn(["check", "@e7", "--json"], cli.calls)
        self.assertIn(["fill", "@e4", FIELD_TEXT["Full name"], "--json"], cli.calls)
        self.assertIn(["select", "@e8", "Express", "--json"], cli.calls)
        self.assertIn(["click", "--at", "180,320", "--json"], cli.calls)
        self.assertIn(["drag", "@e13", "@e11", "--json"], cli.calls)
        self.assertIn(["drag", "@e12", "--by", "160,0", "--json"], cli.calls)
        self.assertIn(["press", "@e4", "Tab", "--json"], cli.calls)
        self.assertEqual(["click", "@e10", "--json"], cli.calls[-1])
        self.assertEqual(list(pauses[: len(verbs) - 1]), slept)
        self.assertTrue(all(step.ok for step in steps))

    def test_failed_and_unreachable_steps_are_recorded_by_code_only(self) -> None:
        cli = FakeCli(failing=("read",))

        steps = run_scenario(
            "http://127.0.0.1:1/", cli, iter(think_times(1, 64)), lambda _s: None
        )

        self.assertEqual(Step("read", False, "invalid_target"), steps[1])
        self.assertIn(Step("fill", False, "no-ref"), steps)
        self.assertNotIn("Ada", json.dumps([step.record() for step in steps]))

    def test_think_time_is_seeded_and_between_two_and_six_seconds(self) -> None:
        first = think_times(381, 50)

        self.assertEqual(first, think_times(381, 50))
        self.assertNotEqual(first, think_times(382, 50))
        self.assertTrue(all(2.0 <= pause <= 6.0 for pause in first))

    def test_runs_interleave_engines_abba(self) -> None:
        self.assertEqual(
            [(1, B), (1, A), (2, A), (2, B), (3, B), (3, A)],
            unit_order(3),
        )


class ResultTests(unittest.TestCase):
    def test_results_keep_verdicts_scores_and_signal_names_but_no_page_text(
        self,
    ) -> None:
        reports: dict[str, object] = {
            "double-agent": {
                **double_agent(),
                "reasons": [{"code": "x", "detail": "Ada Lovelace typed Notes"}],
            },
            "botscent": {
                "type": "agent",
                "reasons": ["page.cdp", "Leave the parcel at the door"],
            },
            "botd": {"bot": False, "detections": {"Order seats": True}},
            "frames": {"raf_hz": 59.94},
            "done": {},
        }

        made = run_record(
            B,
            2,
            383,
            [Step("open", True)],
            reports,
            parse_report(SERVER_DETECTOR, {"type": "human", "reasons": []}),
            12.34,
        )
        text = json.dumps(made)

        for phrase in ("Ada Lovelace", "Leave the parcel", "Order seats", "Notes"):
            self.assertNotIn(phrase, text)
        detectors = made["detectors"]
        assert isinstance(detectors, dict)
        self.assertEqual(["page.cdp"], detectors["botscent"]["signals"])
        self.assertEqual({"status": "missing"}, detectors["creepjs"])
        self.assertEqual(
            (59.9, False, True), (made["raf_hz"], made["throttled"], made["completed"])
        )


class FixtureServerTests(unittest.TestCase):
    def test_pages_and_scripts_name_no_outside_origin(self) -> None:
        for text in (ORDER_PAGE, CREEP_PAGE, *SCRIPTS.values()):
            self.assertIsNone(re.search(r"(?:https?|wss?)://|//[a-z]", text))

    def test_the_server_serves_the_form_records_headers_and_reports_per_run(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            bundle = Path(directory) / "botd.js"
            bundle.write_text("var BotdLib = {};")
            with DetectorServer({"botd": bundle}) as server:
                server.expect(RUN)
                self.assertTrue(server.base_url.startswith("http://127.0.0.1:"))
                with urllib.request.urlopen(
                    f"{server.base_url}/order?run={RUN}", timeout=5
                ) as response:
                    page = response.read().decode()
                    policy = response.headers["Content-Security-Policy"]
                with urllib.request.urlopen(
                    f"{server.base_url}/bundles/botd.js", timeout=5
                ) as response:
                    self.assertEqual(b"var BotdLib = {};", response.read())
                posted = urllib.request.Request(
                    f"{server.base_url}/report?run={RUN}&detector=botd",
                    data=json.dumps({"bot": False}).encode(),
                    method="POST",
                )
                with urllib.request.urlopen(posted, timeout=5) as response:
                    self.assertEqual(204, response.status)
                stray = urllib.request.Request(
                    f"{server.base_url}/report?run=ffffffffffffffff&detector=botd",
                    data=b"{}",
                    method="POST",
                )
                with self.assertRaises(urllib.error.HTTPError) as refused:
                    urllib.request.urlopen(stray, timeout=5)
                self.assertEqual(404, refused.exception.code)
                headers = server.headers(RUN)
                waited = server.wait(RUN, ("botd",), 0.1)

        for marker in (
            "Size M",
            "Full name",
            "<textarea",
            'type="checkbox"',
            "<select",
            "Tile C",
            "<canvas",
            "min-height:4200px",
            f"/creep?run={RUN}",
        ):
            self.assertIn(marker, page)
        self.assertIn("default-src 'self'", policy)
        assert headers is not None
        self.assertIn("User-Agent", headers)
        self.assertEqual({"botd": {"bot": False}}, waited)


class CliTests(unittest.TestCase):
    def test_the_detectors_subcommand_takes_build_run_and_compare(self) -> None:
        parser = build_parser()

        built = parser.parse_args(["detectors", "build", "--out", "/tmp/b"])
        ran = parser.parse_args(
            [
                "detectors",
                "run",
                "--bundles",
                "/tmp/b",
                "--run-dir",
                "/tmp/r",
                "--camoufox",
                "/c",
                "--patched",
                "/p",
            ]
        )

        self.assertEqual(("detectors", "build"), (built.command, built.action))
        self.assertEqual((3, 381), (ran.runs, ran.seed))


if __name__ == "__main__":
    unittest.main()
