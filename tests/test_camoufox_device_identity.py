from __future__ import annotations

import dataclasses
import json
import os
import tempfile
import threading
import unittest
from collections.abc import Mapping
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, cast
from unittest import mock

from live_web.browser_processes import PsProcessTable
from live_web.camoufox_driver import (
    IDENTITY_VERSION,
    AsyncCamoufoxTransport,
    CamoufoxLaunch,
    create_or_load_identity,
    executable_path,
    read_browser_build,
)
from tests.broker_test_support import RunningBroker
from tests.camoufox_live_support import (
    CamoufoxLiveHarness,
)
from tests.device_probe_script import PROBE_SCRIPT, RUN_PROBE_IN_PAGE
from tests.live_engines import Engine, LiveEngineCase, engine_specific

PAGE = b"<!doctype html><html><body>device probe</body></html>"
STABLE_OUTPUTS = (
    "fonts",
    "fontWidths",
    "voices",
    "canvas",
    "audio",
    "webgl",
    "webgl2",
)
ENUMERATE_DEVICES_DEADLINE_MS = 2000
FRAME_RATE_SCRIPT = """
async () => {
  const start = performance.now();
  let frames = 0;
  await new Promise((resolve) => {
    const tick = () => {
      frames += 1;
      if (performance.now() - start < 2000) requestAnimationFrame(tick);
      else resolve();
    };
    requestAnimationFrame(tick);
  });
  return { framesPerSecond: frames / ((performance.now() - start) / 1000) };
}
"""
MAX_FRAMES_PER_SECOND = 65
GRANTED_WITH_FAKE_CAPTURE_DEVICES: Mapping[str, object] = {
    "media.navigator.permission.disabled": True,
    "media.navigator.streams.fake": True,
    "media.audio_loopback_dev": "",
    "media.video_loopback_dev": "",
    "media.getusermedia.microphone.voice_stream_priming.enabled": False,
}
GRANTED_DEVICES_SCRIPT = """
async () => {
  const stream = await navigator.mediaDevices.getUserMedia({ audio: true, video: true });
  stream.getTracks().forEach((track) => track.stop());
  const devices = await navigator.mediaDevices.enumerateDevices();
  return {
    kinds: devices.map((device) => device.kind),
    labels: devices.map((device) => device.label),
  };
}
"""


class LoopbackServer:
    def __init__(self) -> None:
        self.document_accept_languages: list[str] = []
        recorder = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                if self.headers.get("Sec-Fetch-Dest") == "document":
                    recorder.document_accept_languages.append(
                        self.headers.get("Accept-Language", "")
                    )
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(PAGE)))
                self.end_headers()
                self.wfile.write(PAGE)

            def log_message(self, format: str, *args: object) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}/"

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


@engine_specific(Engine.CAMOUFOX, covered_by="#260")
class CamoufoxDeviceIdentityTests(LiveEngineCase, unittest.IsolatedAsyncioTestCase):
    private = False

    def setUp(self) -> None:
        self.browser_dir = self.engine.browser_dir
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)
        self.server = LoopbackServer()

    def tearDown(self) -> None:
        self.server.close()
        self._temporary.cleanup()

    def launch_for(
        self, identity: Mapping[str, object], profile: Path
    ) -> CamoufoxLaunch:
        build = read_browser_build(self.browser_dir)
        return CamoufoxLaunch(
            executable_path=executable_path(self.browser_dir),
            user_data_dir=profile,
            identity=identity,
            firefox_version=int(build.partition(".")[0]),
            disable_addons=True,
        )

    async def read_device(
        self,
        identity: Mapping[str, object],
        profile: Path,
        *,
        inspect_processes: bool = False,
        script: str = PROBE_SCRIPT,
        extra_preferences: Mapping[str, object] | None = None,
    ) -> dict[str, object]:
        from camoufox.utils import launch_options

        def launch_with_extra_preferences(**options: Any) -> dict[str, Any]:
            preferences = {
                **options["firefox_user_prefs"],
                **(extra_preferences or {}),
            }
            return launch_options(**{**options, "firefox_user_prefs": preferences})

        transport = AsyncCamoufoxTransport()
        launch = self.launch_for(identity, profile)
        if self.private:
            with mock.patch(
                "camoufox.utils.launch_options", launch_with_extra_preferences
            ):
                browser = await transport.launch_browser(
                    dataclasses.replace(launch, user_data_dir=None)
                )
            try:
                await browser.new_context(ignore_https_errors=False)
                context = await browser.new_context(ignore_https_errors=False)
                return await self.probe(context, script, inspect_processes)
            finally:
                await transport.shutdown_browser()
        with mock.patch("camoufox.utils.launch_options", launch_with_extra_preferences):
            context = await transport.launch(launch)
        try:
            return await self.probe(context, script, inspect_processes)
        finally:
            await transport.shutdown(context)

    async def probe(
        self, context: Any, script: str, inspect_processes: bool
    ) -> dict[str, object]:
        page = await context.new_page()
        await page.goto(self.server.url)
        report = await page.evaluate(RUN_PROBE_IN_PAGE, script)
        if inspect_processes:
            report["browserCommands"] = browser_commands()
        return report

    async def test_two_launches_of_one_identity_expose_identical_device_outputs(
        self,
    ) -> None:
        profile = self.root / "profile"
        identity = create_or_load_identity(profile / "identity.json")

        first = await self.read_device(identity, profile)
        second = await self.read_device(identity, profile)

        for output in STABLE_OUTPUTS:
            with self.subTest(output=output):
                self.assertTrue(first[output])
                self.assertEqual(first[output], second[output])

    async def test_different_identities_render_the_same_stock_audio(self) -> None:
        first_profile = self.root / "first"
        second_profile = self.root / "second"
        first_identity = create_or_load_identity(first_profile / "identity.json")
        second_identity = create_or_load_identity(second_profile / "identity.json")

        first = await self.read_device(first_identity, first_profile)
        second = await self.read_device(second_identity, second_profile)

        self.assertEqual(first["audio"], second["audio"])

    async def test_the_page_reads_the_listed_device_values(self) -> None:
        profile = self.root / "profile"
        identity = create_or_load_identity(profile / "identity.json")

        device = await self.read_device(identity, profile)

        self.assertEqual(
            {
                "width": 1920,
                "height": 1080,
                "availWidth": 1920,
                "availHeight": 1004,
                "availLeft": 0,
                "availTop": 25,
                "colorDepth": 24,
                "pixelDepth": 24,
            },
            device["screen"],
        )
        window = device["window"]
        assert isinstance(window, dict)
        self.assertEqual(1, window["devicePixelRatio"])
        self.assertEqual((1440, 900), (window["outerWidth"], window["outerHeight"]))
        self.assertEqual((1440, 814), (window["innerWidth"], window["innerHeight"]))
        viewport = device["viewport"]
        assert isinstance(viewport, dict)
        self.assertEqual(
            (1440, 814), (viewport["clientWidth"], viewport["clientHeight"])
        )
        self.assertTrue(viewport["widthQuery"])
        self.assertTrue(viewport["heightQuery"])
        self.assertTrue(viewport["deviceWidthQuery"])
        queries = device["mediaQueries"]
        assert isinstance(queries, dict)
        self.assertEqual(
            {
                "(resolution: 1dppx)": True,
                "(resolution: 2dppx)": False,
                "(min-resolution: 1dppx)": True,
                "(max-resolution: 1dppx)": True,
                "(resolution: 96dpi)": True,
                "(-webkit-device-pixel-ratio: 1)": True,
                "(dynamic-range: standard)": True,
                "(dynamic-range: high)": False,
                "(video-dynamic-range: standard)": True,
                "(video-dynamic-range: high)": False,
                "(color: 8)": True,
                "(min-color: 8)": True,
                "(color-gamut: srgb)": True,
                "(color-gamut: p3)": False,
            },
            queries,
        )
        self.assertEqual(["en-US", "en", "fr-FR"], device["languages"])
        self.assertEqual("en-US", device["language"])
        self.assertEqual("Europe/Paris", device["timeZone"])
        self.assertIs(False, device["hasGpu"])
        self.assertTrue(self.server.document_accept_languages[0].startswith("en-US"))
        devices = device["devices"]
        assert isinstance(devices, dict)
        self.assertLess(devices["elapsed"], ENUMERATE_DEVICES_DEADLINE_MS)
        self.assertEqual(["audioinput", "videoinput"], sorted(devices["kinds"]))

    async def test_granted_media_access_lists_one_microphone_camera_and_speaker(
        self,
    ) -> None:
        profile = self.root / "profile"
        identity = create_or_load_identity(profile / "identity.json")

        device = await self.read_device(
            identity,
            profile,
            script=GRANTED_DEVICES_SCRIPT,
            extra_preferences=GRANTED_WITH_FAKE_CAPTURE_DEVICES,
        )

        labels = cast("list[str]", device["labels"])
        self.assertEqual(
            ["audioinput", "audiooutput", "videoinput"],
            sorted(cast("list[str]", device["kinds"])),
        )
        self.assertEqual(3, len(labels))
        self.assertTrue(all(labels))

    async def test_frames_never_exceed_the_external_display_refresh_rate(
        self,
    ) -> None:
        profile = self.root / "profile"
        identity = create_or_load_identity(profile / "identity.json")

        device = await self.read_device(identity, profile, script=FRAME_RATE_SCRIPT)

        self.assertLessEqual(
            cast("float", device["framesPerSecond"]), MAX_FRAMES_PER_SECOND
        )

    async def test_the_browser_runs_headless(self) -> None:
        profile = self.root / "profile"
        identity = create_or_load_identity(profile / "identity.json")

        device = await self.read_device(identity, profile, inspect_processes=True)

        commands = device["browserCommands"]
        assert isinstance(commands, list)
        self.assertTrue(commands)
        for command in commands:
            self.assertIn("-headless", command.split())


class CamoufoxPrivateDeviceIdentityTests(CamoufoxDeviceIdentityTests):
    private = True

    async def test_a_private_jar_presents_the_signed_in_device(self) -> None:
        profile = self.root / "profile"
        identity = create_or_load_identity(profile / "identity.json")

        private = await self.read_device(identity, profile)
        self.private = False
        signed_in = await self.read_device(identity, profile)

        for output in (*STABLE_OUTPUTS, "screen", "window", "languages", "timeZone"):
            with self.subTest(output=output):
                self.assertTrue(private[output])
                self.assertEqual(signed_in[output], private[output])


def browser_commands() -> list[str]:
    own = os.getpid()
    records = PsProcessTable().snapshot()
    children: dict[int, list[int]] = {}
    for record in records:
        children.setdefault(record.parent_pid, []).append(record.pid)
    descendants: set[int] = set()
    pending = [own]
    while pending:
        for child in children.get(pending.pop(), ()):
            if child not in descendants:
                descendants.add(child)
                pending.append(child)
    return [
        record.command
        for record in records
        if record.pid in descendants
        and "Camoufox.app/Contents/MacOS/camoufox" in record.command
        and "-contentproc" not in record.command
    ]


@engine_specific(Engine.CAMOUFOX, covered_by="#260")
class CamoufoxIdentityUpgradeTests(CamoufoxLiveHarness, unittest.TestCase):
    disable_addons = True

    def test_a_restart_reuses_the_persisted_identity(self) -> None:
        identity_path = self.profile_dir / "identity.json"
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            self.assertTrue(identity_path.exists(), "setup must persist the identity")
            identity_before = identity_path.read_bytes()
            self.stop_browser()

            self.start_browser()
            self.assertEqual(
                identity_before,
                identity_path.read_bytes(),
                "restart must reuse the persisted identity",
            )
            self.stop_browser()

    def test_broker_starts_the_browser_with_an_upgraded_identity(self) -> None:
        identity_path = self.profile_dir / "identity.json"
        previous = json.dumps(
            {
                "version": 1,
                "created_at": "2025-01-01T00:00:00+00:00",
                "os": "macos",
                "fingerprint": {"navigator": {"userAgent": "previous"}},
                "config": {"canvas:seed": 1, "audio:seed": 2},
            }
        ).encode()
        identity_path.write_bytes(previous)
        identity_path.chmod(0o600)

        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()

            self.assertEqual("running", self.current_broker._browser_state.value)
            self.stop_browser()

        upgraded = json.loads(identity_path.read_text(encoding="utf-8"))
        self.assertEqual(IDENTITY_VERSION, upgraded["version"])
        self.assertEqual(
            previous, identity_path.with_name("identity.json.v1.bak").read_bytes()
        )
