from __future__ import annotations

import unittest
from typing import cast

from live_web import device_identity
from live_web.camoufox_driver import _generate_identity, _identity_launch_kwargs
from tests.test_camoufox_driver import install_identity_stub

APPLE_SILICON_CORES = frozenset({8, 10, 11, 12, 14, 16, 20, 24, 28, 32})


class DeviceIdentityTests(unittest.TestCase):
    def generate(self) -> dict[str, object]:
        with install_identity_stub():
            return _generate_identity()

    def config(self, identity: dict[str, object]) -> dict[str, object]:
        config = identity["config"]
        assert isinstance(config, dict)
        return config

    def test_identity_describes_an_apple_silicon_mac_with_an_external_monitor(
        self,
    ) -> None:
        identity = self.generate()
        config = self.config(identity)

        self.assertEqual(device_identity.IDENTITY_VERSION, identity["version"])
        self.assertEqual("macos", identity["os"])
        self.assertIn(config["navigator.hardwareConcurrency"], APPLE_SILICON_CORES)
        self.assertEqual(
            (1920, 1080), (config["screen.width"], config["screen.height"])
        )
        self.assertEqual(1920, config["screen.availWidth"])
        self.assertGreater(cast("int", config["screen.availTop"]), 0)
        self.assertLess(
            cast("int", config["screen.availHeight"]),
            cast("int", config["screen.height"]),
        )
        self.assertEqual(
            (1440, 900), (config["window.outerWidth"], config["window.outerHeight"])
        )
        self.assertEqual(1440, config["window.innerWidth"])
        self.assertGreaterEqual(
            cast("int", config["window.outerHeight"])
            - cast("int", config["window.innerHeight"]),
            device_identity.BROWSER_CHROME_HEIGHT,
        )
        self.assertEqual(1.0, config["window.devicePixelRatio"])

    def test_available_screen_is_the_one_stock_baseline_protection_reports(
        self,
    ) -> None:
        config = self.config(self.generate())

        self.assertEqual(
            (0, 25, 1920, 1080 - 76),
            (
                config["screen.availLeft"],
                config["screen.availTop"],
                config["screen.availWidth"],
                config["screen.availHeight"],
            ),
        )

    def test_window_lies_inside_the_available_screen(self) -> None:
        config = self.config(self.generate())
        top = cast("int", config["screen.availTop"])
        left = cast("int", config["screen.availLeft"])

        self.assertGreaterEqual(cast("int", config["window.screenX"]), left)
        self.assertGreaterEqual(cast("int", config["window.screenY"]), top)
        self.assertLessEqual(
            cast("int", config["window.screenX"])
            + cast("int", config["window.outerWidth"]),
            left + cast("int", config["screen.availWidth"]),
        )
        self.assertLessEqual(
            cast("int", config["window.screenY"])
            + cast("int", config["window.outerHeight"]),
            top + cast("int", config["screen.availHeight"]),
        )

    def test_identity_leaves_colour_depth_and_resolution_to_gecko_headless(
        self,
    ) -> None:
        config = self.config(self.generate())

        self.assertNotIn("screen.colorDepth", config)
        self.assertNotIn("screen.pixelDepth", config)
        self.assertNotIn(
            "layout.css.devPixelsPerPx", device_identity.DEVICE_PREFERENCES
        )

    def test_identity_pins_languages_and_time_zone(self) -> None:
        config = self.config(self.generate())

        self.assertEqual("en-US, en, fr-FR", config["locale:all"])
        self.assertEqual("Europe/Paris", config["timezone"])

    def test_identity_pins_one_microphone_one_camera_and_one_speaker(self) -> None:
        config = self.config(self.generate())

        self.assertIs(True, config["mediaDevices:enabled"])
        self.assertEqual(
            (1, 1, 1),
            (
                config["mediaDevices:micros"],
                config["mediaDevices:webcams"],
                config["mediaDevices:speakers"],
            ),
        )
        for kind in ("microphone", "webcam", "speaker"):
            self.assertEqual(
                1, len(cast("list[object]", config[f"mediaDevices:{kind}Labels"]))
            )
            self.assertEqual(
                1, len(cast("list[object]", config[f"mediaDevices:{kind}Groups"]))
            )

    def test_identity_stores_the_values_that_launches_must_not_redraw(self) -> None:
        config = self.config(self.generate())

        self.assertGreater(cast("int", config["audio:seed"]), 0)
        self.assertTrue(config["fonts"])
        self.assertTrue(config["voices"])
        self.assertTrue(config["webGl:renderer"])
        self.assertNotIn("webGl2Enabled", config)

    def test_identity_launch_kwargs_carry_the_stored_device(self) -> None:
        identity = self.generate()

        kwargs = _identity_launch_kwargs(identity)

        self.assertEqual("macos", kwargs["os"])
        self.assertEqual(self.config(identity), kwargs["config"])
        self.assertEqual(identity["fingerprint"], kwargs["fingerprint"])

    def test_webgpu_is_disabled_for_every_launch(self) -> None:
        self.assertIs(False, device_identity.DEVICE_PREFERENCES["dom.webgpu.enabled"])

    def test_frames_follow_the_external_display_refresh_rate(self) -> None:
        self.assertEqual(60, device_identity.DEVICE_PREFERENCES["layout.frame_rate"])

    def test_different_identities_draw_different_seeds(self) -> None:
        first = self.generate()
        second = self.generate()

        self.assertNotEqual(
            self.config(first)["audio:seed"], self.config(second)["audio:seed"]
        )
        self.assertNotEqual(self.config(first)["fonts"], self.config(second)["fonts"])
        self.assertNotEqual(self.config(first)["voices"], self.config(second)["voices"])
        self.assertNotEqual(
            self.config(first)["webGl:renderer"], self.config(second)["webGl:renderer"]
        )
