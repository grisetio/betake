from __future__ import annotations

import json
import tempfile
import unittest
import urllib.request
from pathlib import Path

from benchmark.engine_gaps.analysis import (
    added_globals,
    inspector_by_phase,
    inspector_signature,
    pointer_summary,
    sec_fetch,
    stack_leaks,
    static_diff,
    summarise,
)
from benchmark.engine_gaps.cdp import (
    PIPE_SWITCHES,
    browser_command,
    encode,
    split_messages,
)
from benchmark.engine_gaps.eme import gmp_state
from benchmark.engine_gaps.firefox import identity
from benchmark.engine_gaps.input_race import classify, driver_window, modal_windows
from benchmark.engine_gaps.memory import config_of, footprints
from benchmark.engine_gaps.memory import summarise as summarise_memory
from benchmark.engine_gaps.plan import (
    FIELD,
    LINK,
    TARGET,
    TYPED,
    interaction,
    minimum_jerk,
    mouse_steps_for_firefox,
    navigation,
    segments,
)
from benchmark.engine_gaps.server import FixtureSite

ORIGIN = 1_000_000.0


def press(
    kind: str, buttons: int, pressure: float | None, trusted: bool = True
) -> dict[str, object]:
    return {
        "type": kind,
        "t": 10.0,
        "handlerNow": 11.5,
        "trusted": trusted,
        "buttons": buttons,
        "pressure": pressure,
        "screenX": 404,
        "clientX": 380,
        "screenY": 378,
        "clientY": 230,
    }


def result(
    engine: str, hits: list[dict[str, object]], **extra: object
) -> dict[str, object]:
    return {
        "engine": engine,
        "label": "x",
        "scenario": "driven",
        "timeOrigin": ORIGIN,
        "phases": {
            "settled": (ORIGIN + 1000) / 1000,
            "control": (ORIGIN + 3000) / 1000,
        },
        "dynamic": {"inspectorHits": hits, **extra},
    }


class PlanTests(unittest.TestCase):
    def test_minimum_jerk_ends_on_target_and_stays_monotonic(self) -> None:
        points = minimum_jerk((0.0, 0.0), (100.0, 50.0), 20)
        self.assertEqual(points[-1], (100.0, 50.0))
        xs = [x for x, _ in points]
        self.assertEqual(xs, sorted(xs))

    def test_interaction_clicks_target_and_field_then_types(self) -> None:
        steps = interaction()
        downs = [(s.x, s.y) for s in steps if s.kind == "down"]
        self.assertEqual(downs, [TARGET, FIELD])
        self.assertEqual("".join(s.key for s in steps if s.kind == "key"), TYPED)
        self.assertEqual(sum(s.delta_y for s in steps if s.kind == "wheel"), 0)

    def test_segments_group_consecutive_families(self) -> None:
        families = [family for family, _ in segments(interaction())]
        self.assertEqual(families, ["mouse", "key", "wheel", "pause", "wheel", "pause"])

    def test_firefox_mouse_steps_keep_only_pointer_steps(self) -> None:
        converted = mouse_steps_for_firefox(navigation())
        self.assertEqual(
            converted[-1], {"type": "up", "x": LINK[0], "y": LINK[1], "delayMs": 300.0}
        )
        self.assertEqual({step["type"] for step in converted}, {"move", "down", "up"})


class ProtocolTests(unittest.TestCase):
    def test_split_messages_keeps_partial_tail(self) -> None:
        buffer = bytearray(encode({"id": 1}) + encode({"method": "x"}) + b'{"id":')
        self.assertEqual(split_messages(buffer), [{"id": 1}, {"method": "x"}])
        self.assertEqual(bytes(buffer), b'{"id":')

    def test_browser_command_drops_pipe_for_undriven_launch(self) -> None:
        driven = browser_command(Path("/b"), Path("/p"), ["--headless"], pipe=True)
        undriven = browser_command(Path("/b"), Path("/p"), ["--headless"], pipe=False)
        self.assertIn("--remote-debugging-pipe", driven)
        self.assertNotIn("--remote-debugging-pipe", undriven)
        self.assertEqual(set(driven) - set(undriven), {PIPE_SWITCHES[0]})
        self.assertIn("--use-fake-ui-for-media-stream", undriven)

    def test_firefox_identity_scales_headless_screen(self) -> None:
        env, prefs = identity(1.0)
        self.assertEqual(
            (env["MOZ_HEADLESS_WIDTH"], env["MOZ_HEADLESS_HEIGHT"]), ("1512", "982")
        )
        self.assertEqual(prefs["layout.css.devPixelsPerPx"], "1")


class AnalysisTests(unittest.TestCase):
    def test_chromium_baseline_name_read_is_not_a_signal(self) -> None:
        hits = [{"kind": "inherited-name-getter", "at": 1500.0, "count": 1}]
        self.assertEqual(inspector_signature(result("chromium", hits)), [])
        self.assertEqual(
            inspector_signature(result("firefox", hits)),
            ["settled:inherited-name-getterx1"],
        )

    def test_runtime_enable_signature_is_attributed_to_control_phase(self) -> None:
        hits = [
            {"kind": "inherited-name-getter", "at": 1500.0, "count": 1},
            {"kind": "inherited-name-getter", "at": 3500.0, "count": 2},
            {"kind": "prepareStackTrace", "at": 3500.0, "count": 1},
        ]
        data = result("chromium", hits)
        self.assertEqual(
            inspector_by_phase(data)["control"]["inherited-name-getter"], [2]
        )
        self.assertEqual(
            inspector_signature(data),
            ["control:inherited-name-getterx2", "control:prepareStackTracex1"],
        )

    def test_stack_leaks_report_first_foreign_frame(self) -> None:
        data = result(
            "chromium",
            [],
            stackHits=[{"foreign": ["at e14-main.js:1:34", "at x"]}] * 2,
            stackHitCount=2,
        )
        self.assertEqual(
            stack_leaks(data), {"count": 2, "frames": ["at e14-main.js:1:34"]}
        )

    def test_added_globals_include_init_script_globals(self) -> None:
        baseline = {"static": {"initialGlobals": ["a"]}}
        data = {
            "static": {"initialGlobals": ["a", "e14Init"]},
            "dynamic": {"addedGlobals": ["e14Binding"]},
        }
        self.assertEqual(added_globals(data, baseline), ["e14Binding", "e14Init"])

    def test_pointer_summary_exposes_unheld_button_press(self) -> None:
        events = [
            press("pointerdown", 0, 0.0),
            press("mousedown", 0, None),
            press("click", 0, 0.0, trusted=False),
        ]
        summary = pointer_summary({"dynamic": {"events": events}})
        self.assertEqual(summary["pressButtons"], [0])
        self.assertEqual(summary["pressPressure"], [0.0])
        self.assertEqual(summary["untrusted"], ["click"])
        self.assertEqual(summary["screenMinusClient"], [(24, 148)])
        self.assertEqual(
            summary["latency"]["pointerdown"], {"n": 1, "median": 1.5, "max": 1.5}
        )

    def test_sec_fetch_lowercases_header_names(self) -> None:
        requests = [
            {
                "path": "/tells.html?run=x",
                "headers": [["Sec-Fetch-Site", "none"], ["Sec-Fetch-User", "?1"]],
            }
        ]
        self.assertEqual(
            sec_fetch({"requests": requests}),
            [
                {
                    "path": "/tells.html",
                    "sec-fetch-site": "none",
                    "sec-fetch-mode": "-",
                    "sec-fetch-user": "?1",
                    "sec-fetch-dest": "-",
                }
            ],
        )

    def test_static_diff_flattens_nested_values(self) -> None:
        left = {"static": {"window": {"screenX": 0, "screenY": 0}, "webdriver": False}}
        right = {
            "static": {"window": {"screenX": 0, "screenY": 25}, "webdriver": False}
        }
        self.assertEqual(static_diff(left, right), {"window.screenY": (0, 25)})

    def test_summarise_tolerates_failed_run(self) -> None:
        summary = summarise({"label": "x", "scenario": "driven", "error": "boom"})
        self.assertEqual(summary["error"], "boom")
        self.assertEqual(summary["stack"], {"count": 0, "frames": []})


class FixtureSiteTests(unittest.TestCase):
    def test_records_documents_and_reports(self) -> None:
        with FixtureSite() as site:
            with urllib.request.urlopen(site.url("eme.html", "r1")) as response:
                self.assertIn(b"requestMediaKeySystemAccess", response.read())
            request = urllib.request.Request(
                f"{site.origin}/report/r1-eme",
                data=json.dumps({"ok": 1}).encode(),
                method="POST",
            )
            urllib.request.urlopen(request).close()
            self.assertEqual(site.wait_for("r1-eme", 1), {"ok": 1})
            self.assertEqual(
                [r["path"] for r in site.documents("r1")], ["/eme.html?run=r1"]
            )


def snapshot(*windows: dict[str, object]) -> dict[str, object]:
    return {"kind": "snapshot", "windows": list(windows)}


ONBOARDING = {
    "url": "chrome://browser/content/spotlight.html",
    "id": "NEW_USER_TOU_ONBOARDING",
}


class InputRaceTests(unittest.TestCase):
    def test_driver_window_is_newest_browser_window(self) -> None:
        journal = [
            snapshot(
                {"id": 1, "type": "navigator:browser"},
                {"id": 3, "type": "navigator:browser"},
                {"id": 4, "type": None},
            )
        ]
        self.assertEqual(driver_window(journal), 3)

    def test_modal_windows_collect_dialog_ids(self) -> None:
        journal = [
            snapshot({"id": 2, "type": "navigator:browser", "dialog": ONBOARDING}),
            {"kind": "event"},
        ]
        self.assertEqual(modal_windows(journal), {2: {"NEW_USER_TOU_ONBOARDING"}})

    def test_classify_attributes_lost_input_to_modal_on_driver_window(self) -> None:
        covered = [
            snapshot(
                {"id": 1, "type": "navigator:browser"},
                {"id": 2, "type": "navigator:browser", "dialog": ONBOARDING},
            )
        ]
        elsewhere = [
            snapshot(
                {"id": 1, "type": "navigator:browser", "dialog": ONBOARDING},
                {"id": 2, "type": "navigator:browser"},
            )
        ]
        self.assertEqual(
            classify({"arrived": False, "journal": covered}), "blocked-by-modal"
        )
        self.assertEqual(classify({"arrived": True, "journal": elsewhere}), "arrived")
        self.assertEqual(classify({"arrived": False, "journal": elsewhere}), "lost")
        self.assertEqual(classify({"error": "x"}), "error")


class MemoryTests(unittest.TestCase):
    def test_config_strips_round_and_index(self) -> None:
        self.assertEqual(
            config_of(Path("patched-off-dpr1-2-1.json")), "patched-off-dpr1"
        )
        self.assertIsNone(config_of(Path("steps.log")))

    def test_summary_keeps_median_and_range_per_tab_count(self) -> None:
        runs = [
            ("a", {"tabs": [{"tabs": 20, "phys_footprint_mib": value}]})
            for value in (1400.0, 1500.0, 1450.0)
        ]
        self.assertEqual(
            summarise_memory(footprints(runs)),
            {"a": {20: {"n": 3, "median": 1450.0, "min": 1400.0, "max": 1500.0}}},
        )


class GmpStateTests(unittest.TestCase):
    def test_reads_gmp_prefs_and_plugin_directories(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            profile = Path(directory)
            (profile / "prefs.js").write_text(
                'user_pref("media.gmp-widevinecdm.version", "4.10.2891.0");\nuser_pref("browser.x", 1);\n'
            )
            (profile / "gmp-widevinecdm" / "4.10.2891.0").mkdir(parents=True)
            self.assertEqual(
                gmp_state(profile),
                {
                    "prefs": {"media.gmp-widevinecdm.version": '"4.10.2891.0"'},
                    "plugins": ["gmp-widevinecdm/4.10.2891.0"],
                },
            )


if __name__ == "__main__":
    unittest.main()
