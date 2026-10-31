from __future__ import annotations

import argparse
import io
import json
import os
import plistlib
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path

from benchmark.timer_settings import table
from benchmark.timer_settings.batch import (
    Config,
    parse_config,
    scenarios_for,
    state_matches,
    stray_browsers,
    wait_for_quiet,
)
from benchmark.timer_settings.bidi import (
    BiDi,
    accept_key,
    decode_frame,
    encode_client_frame,
    native_mouse_script,
    native_steps,
)
from benchmark.timer_settings.display import (
    DisplayEvidence,
    assertion_level,
    last_transition,
    unchanged,
)
from benchmark.timer_settings.launch import (
    APP_NAP_ARGUMENTS,
    SETTINGS,
    TASKPOLICY_APP,
    TASKPOLICY_TIER0,
    Launched,
    command,
    firefox_arguments,
    job_finished,
    job_label,
    job_plist,
    job_running,
    parse_pid,
    remove_tree,
)
from benchmark.timer_settings.timing import callback_timing, idle_rows, quantile

PMSET_LOG = (
    "2026-10-31 12:46:26 +0100 Notification        \tDisplay is turned off   \t          \n"
    "2026-10-31 17:08:57 +0100 Notification        \tDisplay is turned on    \t          \n"
    "2026-10-31 17:10:00 +0100 Assertions          \tPID 12(x) Created UserIsActive\n"
    "2026-10-31 17:42:39 +0100 Notification        \tDisplay is turned off   \t          \n"
)
ASSERTIONS = """Assertion status system-wide:
   BackgroundTask                 0
   UserIsActive                   1
   PreventUserIdleDisplaySleep    0
"""
LAUNCHCTL_RUNNING = """gui/501/io.github.grisetio.live-web.e17.x = {
\tactive count = 1
\tstate = running
\tpid = 4242
\tlast exit code = (never exited)
\tspawn type = interactive (4)
}"""
LAUNCHCTL_EXITED = """gui/501/io.github.grisetio.live-web.e17.x = {
\tactive count = 0
\tstate = not running
\truns = 1
\tlast exit code = 0
}"""


@dataclass(frozen=True)
class Step:
    kind: str
    x: float
    y: float
    delay_ms: float


def evidence(asleep: bool, transition: str, at: str = "t0") -> DisplayEvidence:
    return DisplayEvidence(asleep, at, transition, 0)


class DisplayTests(unittest.TestCase):
    def test_last_transition_is_the_latest_display_notification(self) -> None:
        self.assertEqual(
            last_transition(PMSET_LOG), ("2026-10-31 17:42:39 +0100", "off")
        )
        self.assertIsNone(last_transition("nothing here\n"))

    def test_assertion_level_reads_the_system_wide_count(self) -> None:
        self.assertEqual(assertion_level(ASSERTIONS, "UserIsActive"), 1)
        self.assertIsNone(assertion_level(ASSERTIONS, "Missing"))

    def test_asleep_and_awake_need_both_sources_to_agree(self) -> None:
        self.assertTrue(evidence(True, "off").asleep)
        self.assertFalse(evidence(True, "on").asleep)
        self.assertFalse(evidence(False, "off").asleep)
        self.assertTrue(evidence(False, "on").awake)
        self.assertFalse(evidence(True, "on").awake)

    def test_a_new_transition_between_start_and_end_discards_the_run(self) -> None:
        start = evidence(True, "off", "a").as_record()
        self.assertTrue(unchanged(start, evidence(True, "off", "a").as_record()))
        self.assertFalse(unchanged(start, evidence(True, "off", "b").as_record()))
        self.assertFalse(unchanged(start, evidence(False, "on", "b").as_record()))

    def test_state_matches_the_expected_batch_state(self) -> None:
        self.assertTrue(state_matches(evidence(True, "off"), "asleep"))
        self.assertFalse(state_matches(evidence(True, "off"), "awake"))
        self.assertTrue(state_matches(evidence(False, "on"), "awake"))


class WebSocketFrameTests(unittest.TestCase):
    def test_accept_key_matches_rfc_6455(self) -> None:
        self.assertEqual(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        )

    def test_masked_frames_round_trip_at_every_length_encoding(self) -> None:
        for size in (0, 125, 126, 65535, 65536):
            payload = bytes(range(256)) * (size // 256) + bytes(range(size % 256))
            frame = encode_client_frame(payload, mask=b"\x01\x02\x03\x04")
            reader = io.BytesIO(frame)
            self.assertEqual(decode_frame(reader.read), (True, 1, payload))
            self.assertEqual(reader.tell(), len(frame))


class FakeBiDiServer:
    def __init__(self, replies: list[list[dict[str, object]]]) -> None:
        self.replies = replies
        self.received: list[dict[str, object]] = []
        self._listener = socket.create_server(("127.0.0.1", 0))
        self.port = self._listener.getsockname()[1]
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    def _serve(self) -> None:
        conn, _ = self._listener.accept()
        with conn:
            head = b""
            while b"\r\n\r\n" not in head:
                head += conn.recv(1)
            key = next(
                line.split(":", 1)[1].strip()
                for line in head.decode().split("\r\n")
                if line.lower().startswith("sec-websocket-key")
            )
            conn.sendall(
                (
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
                    f"Connection: Upgrade\r\nSec-WebSocket-Accept: {accept_key(key)}\r\n\r\n"
                ).encode()
            )
            reader = conn.makefile("rb")
            for reply in self.replies:
                _, _, payload = decode_frame(reader.read)
                self.received.append(json.loads(payload))
                for message in reply:
                    body = json.dumps(message).encode()
                    conn.sendall(bytes([0x81, len(body)]) + body)

    def close(self) -> None:
        self._listener.close()


class BiDiTests(unittest.TestCase):
    def test_command_skips_events_and_returns_its_own_result(self) -> None:
        server = FakeBiDiServer(
            [
                [
                    {"type": "event", "method": "log.entryAdded"},
                    {"type": "success", "id": 1, "result": {"ok": 1}},
                ]
            ]
        )
        try:
            client = BiDi(server.port, connect_timeout=5)
            self.assertEqual(
                client.command("session.new", {"capabilities": {}}), {"ok": 1}
            )
            client.close()
        finally:
            server.close()
        self.assertEqual(server.received[0]["method"], "session.new")

    def test_command_raises_on_an_error_reply(self) -> None:
        server = FakeBiDiServer(
            [[{"type": "error", "id": 1, "error": "no such frame", "message": "x"}]]
        )
        try:
            client = BiDi(server.port, connect_timeout=5)
            with self.assertRaisesRegex(RuntimeError, "no such frame"):
                client.command("browsingContext.navigate")
            client.close()
        finally:
            server.close()


class NativeSenderTests(unittest.TestCase):
    def test_steps_keep_coordinates_delays_and_native_messages(self) -> None:
        steps = [
            Step("move", 150.5, 150.0, 200),
            Step("down", 380, 230, 70),
            Step("up", 380, 230, 300),
        ]
        self.assertEqual(
            native_steps(steps),
            [
                {"message": 3, "x": 150.5, "y": 150.0, "delayMs": 200},
                {"message": 1, "x": 380, "y": 230, "delayMs": 70},
                {"message": 2, "x": 380, "y": 230, "delayMs": 300},
            ],
        )

    def test_script_embeds_the_steps_and_waits_on_gecko_timers(self) -> None:
        script = native_mouse_script([Step("move", 1, 2, 8)])
        self.assertIn(json.dumps(native_steps([Step("move", 1, 2, 8)])), script)
        self.assertIn("resource://gre/modules/Timer.sys.mjs", script)
        self.assertIn("sendNativeMouseEvent", script)

    def test_an_unknown_step_kind_is_rejected(self) -> None:
        with self.assertRaises(KeyError):
            native_steps([Step("wheel", 0, 0, 0)])


class LaunchTests(unittest.TestCase):
    def test_shell_stop_returns_once_the_group_exits(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            launched = Launched(
                "shell",
                ["/bin/sh", "-c", "/bin/sleep 300 & wait"],
                {},
                root / "log",
                root,
                "t",
            )
            time.sleep(0.2)
            started = time.monotonic()
            launched.stop(timeout=10)
            self.assertLess(time.monotonic() - started, 5)
            self.assertFalse(launched.running())

    def test_shell_stop_kills_children_that_ignore_terminate(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            pidfile = root / "child"
            script = f"(trap '' TERM; exec /bin/sleep 300) & echo $! > {pidfile}; wait"
            launched = Launched(
                "shell", ["/bin/sh", "-c", script], {}, root / "log", root, "t"
            )
            deadline = time.monotonic() + 5
            while not pidfile.exists() or not pidfile.read_text().strip():
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.05)
            child = int(pidfile.read_text())
            launched.stop(timeout=0.5)
            deadline = time.monotonic() + 5
            while True:
                try:
                    os.kill(child, 0)
                except ProcessLookupError:
                    break
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.05)

    def test_wrappers_come_before_the_activity_holder(self) -> None:
        probe = Path("/x/timerprobe")
        self.assertEqual(command(SETTINGS["base"], ["ff"], probe), ["ff"])
        self.assertEqual(
            command(SETTINGS["tier0"], ["ff"], probe), [*TASKPOLICY_TIER0, "ff"]
        )
        self.assertEqual(
            command(SETTINGS["activity"], ["ff"], probe),
            [str(probe), "hold", "--", "ff"],
        )
        self.assertEqual(
            command(SETTINGS["all-fr120"], ["ff"], probe),
            [*TASKPOLICY_APP, str(probe), "hold", "--", "ff"],
        )

    def test_taskpolicy_combination_keeps_one_program_name(self) -> None:
        self.assertEqual(
            SETTINGS["app-policy-tier0"].wrapper,
            (*TASKPOLICY_APP, "-l", "0", "-t", "0"),
        )

    def test_only_the_patch_setting_sets_the_refresh_environment(self) -> None:
        for label, setting in SETTINGS.items():
            expected = (
                {"MOZ_HEADLESS_REFRESH_RATE": "120"} if label == "strict-vsync" else {}
            )
            self.assertEqual(setting.env, expected, label)
        wanted = ["probe", "cadence"]
        self.assertEqual(
            scenarios_for(Config("interactive", SETTINGS["strict-vsync"]), wanted),
            ["cadence"],
        )

    def test_frame_rate_settings_only_add_the_pref(self) -> None:
        for label, setting in SETTINGS.items():
            self.assertEqual(bool(setting.prefs), label.endswith("fr120"), label)
            if setting.prefs:
                self.assertEqual(setting.prefs, {"layout.frame_rate": 120})

    def test_app_nap_reaches_firefox_through_the_argument_domain_only(self) -> None:
        executable = Path("/a/firefox")
        self.assertEqual(
            firefox_arguments(SETTINGS["nap-off"], executable, ["-headless"]),
            [str(executable), *APP_NAP_ARGUMENTS, "-headless"],
        )
        self.assertEqual(
            firefox_arguments(SETTINGS["base"], executable, ["-headless"]),
            [str(executable), "-headless"],
        )

    def test_job_plist_is_interactive_and_runs_once(self) -> None:
        plist = job_plist("l", ["a"], {"K": "V"}, Path("/log"), Path("/w"))
        self.assertEqual(plist["ProcessType"], "Interactive")
        self.assertIs(plist["KeepAlive"], False)
        self.assertIs(plist["RunAtLoad"], True)
        self.assertNotIn("LegacyTimers", plist)
        plistlib.dumps(plist)

    def test_job_plist_opts_into_legacy_timers_on_request(self) -> None:
        plist = job_plist("l", ["a"], {}, Path("/log"), Path("/w"), legacy_timers=True)
        self.assertIs(plist["LegacyTimers"], True)
        self.assertEqual(plist["ProcessType"], "Interactive")

    def test_job_labels_are_scoped_and_sanitised(self) -> None:
        self.assertEqual(
            job_label("interactive:base r1"),
            "io.github.grisetio.live-web.e17.interactive-base-r1",
        )

    def test_launchctl_print_parsing(self) -> None:
        self.assertEqual(parse_pid(LAUNCHCTL_RUNNING), 4242)
        self.assertIsNone(parse_pid(LAUNCHCTL_EXITED))
        self.assertTrue(job_running(LAUNCHCTL_RUNNING))
        self.assertFalse(job_finished(LAUNCHCTL_RUNNING))
        self.assertTrue(job_finished(LAUNCHCTL_EXITED))
        self.assertFalse(job_finished(""))

    @unittest.skipUnless(sys.platform == "darwin", "macOS ACLs")
    def test_remove_tree_clears_deny_delete_acls(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw) / "run"
            locked = root / "home" / "Downloads"
            locked.mkdir(parents=True)
            subprocess.run(
                ["/bin/chmod", "+a", "everyone deny delete", str(locked)], check=True
            )
            remove_tree(root)
            self.assertFalse(root.exists())


class BatchTests(unittest.TestCase):
    def test_parse_config_accepts_known_contexts_and_settings(self) -> None:
        config = parse_config("interactive:fr120")
        self.assertEqual(
            (config.context, config.setting.label), ("interactive", "fr120")
        )
        self.assertEqual(config.label, "interactive:fr120")
        self.assertTrue(parse_config("interactive:legacy").setting.legacy_timers)
        for bad in ("interactive:nope", "elsewhere:base", "base", "shell:legacy"):
            with self.assertRaises(argparse.ArgumentTypeError):
                parse_config(bad)

    def test_timer_probe_runs_only_where_the_setting_reaches_it(self) -> None:
        wanted = ["probe", "cadence", "cpu"]
        self.assertEqual(
            scenarios_for(Config("shell", SETTINGS["tier0"]), wanted), wanted
        )
        self.assertEqual(
            scenarios_for(Config("shell", SETTINGS["fr120"]), wanted),
            ["cadence", "cpu"],
        )
        self.assertEqual(
            scenarios_for(Config("shell", SETTINGS["nap-off"]), wanted),
            ["cadence", "cpu"],
        )


def report(frames: Sequence[Sequence[float]]) -> dict[str, object]:
    return {"marks": [["idle-start", 100.0], ["idle-end", 200.0]], "frames": frames}


PROBE_SOURCE = Path(__file__).parents[1] / "benchmark/timer_settings/timerprobe.m"


@unittest.skipUnless(
    sys.platform == "darwin" and shutil.which("clang"), "needs macOS clang"
)
class TimerProbeTests(unittest.TestCase):
    scratch: tempfile.TemporaryDirectory[str]
    probe: Path

    @classmethod
    def setUpClass(cls) -> None:
        cls.scratch = tempfile.TemporaryDirectory()
        cls.probe = Path(cls.scratch.name) / "timerprobe"
        subprocess.run(
            [
                "clang",
                "-O2",
                "-fobjc-arc",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-framework",
                "Foundation",
                "-o",
                str(cls.probe),
                str(PROBE_SOURCE),
            ],
            check=True,
        )

    @classmethod
    def tearDownClass(cls) -> None:
        cls.scratch.cleanup()

    def test_probe_reports_each_wait_and_the_policy(self) -> None:
        out = subprocess.run(
            [str(self.probe), "probe", "--method", "kqueue-critical", "--count", "3"],
            capture_output=True,
            check=True,
            text=True,
        ).stdout
        result = json.loads(out)
        self.assertEqual(result["waits"]["kqueue-critical"]["count"], 3)
        self.assertGreaterEqual(result["waits"]["kqueue-critical"]["min"], 8.3)
        self.assertIn("main_qos", result["policy"])

    def test_hold_forwards_terminate_to_its_child(self) -> None:
        holder = subprocess.Popen([str(self.probe), "hold", "--", "/bin/sleep", "300"])
        deadline = time.monotonic() + 5
        children: list[int] = []
        while not children:
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.05)
            children = [
                int(pid)
                for pid in subprocess.run(
                    ["/usr/bin/pgrep", "-P", str(holder.pid)],
                    capture_output=True,
                    text=True,
                    check=False,
                ).stdout.split()
            ]
        holder.send_signal(signal.SIGTERM)
        self.assertEqual(holder.wait(5), 128 + signal.SIGTERM)
        with self.assertRaises(ProcessLookupError):
            os.kill(children[0], 0)


class StrayTests(unittest.TestCase):
    def test_strays_are_found_by_executable_path(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            marker = Path(scratch) / "e17-stray-marker"
            self.assertEqual(stray_browsers(marker), [])
            child = subprocess.Popen(
                ["/bin/sh", "-c", "/bin/sleep 30; :", str(marker)],
                start_new_session=True,
            )
            try:
                deadline = time.monotonic() + 5
                while child.pid not in stray_browsers(marker):
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.05)
            finally:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()


class QuietTests(unittest.TestCase):
    def test_no_limit_returns_at_once(self) -> None:
        wait_for_quiet(None)

    def test_limit_above_load_returns_at_once(self) -> None:
        wait_for_quiet(float("inf"))


class TimingTests(unittest.TestCase):
    def test_quantile_interpolates(self) -> None:
        self.assertEqual(quantile([1, 2, 3, 4], 0.5), 2.5)
        self.assertTrue(quantile([], 0.5) != quantile([], 0.5))

    def test_idle_rows_use_callback_time_inside_the_idle_window(self) -> None:
        rows = [[90, 99], [100, 101], [150, 199], [199, 200]]
        self.assertEqual(idle_rows(report(rows)), [[100, 101], [150, 199]])
        self.assertEqual(idle_rows({"frames": rows}), [])

    def test_callback_timing_separates_lateness_from_interval(self) -> None:
        rows = [
            [100 + 8.333 * i, 100 + 8.333 * i + (3 if i % 2 else 0)] for i in range(5)
        ]
        timing = callback_timing(report(rows))
        self.assertAlmostEqual(timing["lateness"]["max"], 3)
        self.assertEqual(timing["interval"]["count"], 4)
        self.assertEqual(timing["interval"]["near_120hz"], 0)
        steady = callback_timing(
            report([[100 + 8.333 * i, 101 + 8.333 * i] for i in range(5)])
        )
        self.assertEqual(steady["interval"]["near_120hz"], 1)
        self.assertAlmostEqual(steady["lateness"]["median"], 1)


class TableTests(unittest.TestCase):
    def test_invalid_runs_are_counted_but_not_summarised(self) -> None:
        records = [
            {
                "label": "a",
                "scenario": "cpu",
                "round": 1,
                "valid": True,
                "idle_cpu": 1.0,
            },
            {
                "label": "a",
                "scenario": "cpu",
                "round": 2,
                "valid": True,
                "idle_cpu": 3.0,
            },
            {
                "label": "a",
                "scenario": "cpu",
                "round": 3,
                "valid": False,
                "idle_cpu": 99.0,
            },
            {
                "label": "a",
                "scenario": "cpu",
                "round": 4,
                "valid": True,
                "error": "x",
                "idle_cpu": 99.0,
            },
        ]
        row = table.table(records, "cpu").splitlines()[2]
        self.assertIn("| a | 2 (+2 discarded) | 2 (1–3) |", row)

    def test_loaded_runs_are_discarded_only_with_a_limit(self) -> None:
        records = [
            {
                "label": "a",
                "scenario": "cpu",
                "round": 1,
                "valid": True,
                "load_start": 2.0,
                "load_end": 3.0,
                "idle_cpu": 1.0,
            },
            {
                "label": "a",
                "scenario": "cpu",
                "round": 2,
                "valid": True,
                "load_start": 2.0,
                "load_end": 30.0,
                "idle_cpu": 9.0,
            },
        ]
        self.assertIn("| a | 2 | 5 (1–9) |", table.table(records, "cpu"))
        self.assertIn(
            "| a | 1 (+1 discarded) | 1 |", table.table(records, "cpu", max_load=8.0)
        )

    def test_shares_render_as_percentages(self) -> None:
        self.assertEqual(table.fmt([0.5, 0.25, 1.0], share=True), "50% (25%–100%)")
        self.assertEqual(table.fmt([1500.4]), "1500")
        self.assertEqual(table.fmt([]), "—")


if __name__ == "__main__":
    unittest.main()
