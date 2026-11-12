from __future__ import annotations

import unittest
from collections.abc import Mapping

from live_web.driver import (
    MIN_ENCODED_BITRATE,
    Crop,
    DriverFrame,
    EncodedCodec,
    EncodedMessage,
    EncodedProfile,
    UnsupportedCodecError,
)
from live_web.encoded_stream import encoded_message, is_jpeg_frame
from live_web.firefox_channel import BinaryFrame, driver_error
from live_web.firefox_handoff import COMPOSITOR_SOURCE, frame_of
from live_web.protocol import ProtocolError
from live_web.protocol.errors import INVALID_TARGET, UNSUPPORTED_OPERATION
from tests.test_firefox_handoff import HANDLE, TAB, Handoff

UNIT: Mapping[str, object] = {
    "type": "frame",
    "stream": 2,
    "codec": "h264",
    "composite": 7,
    "timestamp_us": 16_667,
    "key": True,
    "width": 1512,
    "height": 982,
    "profile": "42e01f",
    "source": {"x": 0, "y": 0, "width": 3024, "height": 1964},
    "device_pixel_ratio": 2,
}
STILL: Mapping[str, object] = {
    "type": "still",
    "stream": 2,
    "codec": "png",
    "composite": 7,
    "x": 10,
    "y": 20,
    "width": 300,
    "height": 40,
    "device_pixel_ratio": 2,
}
ANNEX_B = b"\x00\x00\x00\x01\x67\x42\xe0\x1f"
PNG = b"\x89PNG\r\n\x1a\n"


def binary(header: Mapping[str, object], payload: bytes) -> BinaryFrame:
    return BinaryFrame(header, payload)


class WireFormatTests(unittest.TestCase):
    def test_a_unit_names_its_stream_and_keeps_its_header_and_bytes(self) -> None:
        self.assertEqual(
            (2, EncodedMessage(dict(UNIT), ANNEX_B)),
            encoded_message(binary(UNIT, ANNEX_B)),
        )

    def test_a_still_names_its_stream_and_keeps_its_header_and_bytes(self) -> None:
        self.assertEqual(
            (2, EncodedMessage(dict(STILL), PNG)),
            encoded_message(binary(STILL, PNG)),
        )

    def test_a_jpeg_frame_is_a_frame_without_a_codec_or_with_the_jpeg_codec(
        self,
    ) -> None:
        jpeg = {"type": "frame", "stream": 1, "width": 10, "height": 20}

        self.assertTrue(is_jpeg_frame(jpeg))
        self.assertTrue(is_jpeg_frame({**jpeg, "codec": "jpeg"}))
        self.assertFalse(is_jpeg_frame(UNIT))
        self.assertIsNone(frame_of(binary(UNIT, ANNEX_B)))
        self.assertEqual(
            (1, DriverFrame(b"\xff\xd8", 10, 20)),
            frame_of(binary({**jpeg, "codec": "jpeg"}, b"\xff\xd8")),
        )
        self.assertIsNone(encoded_message(binary(jpeg, b"\xff\xd8")))

    def test_malformed_units_are_dropped(self) -> None:
        source = UNIT["source"]
        assert isinstance(source, Mapping)
        for change in (
            {"codec": "vp8"},
            {"stream": 0},
            {"composite": -1},
            {"timestamp_us": 1.5},
            {"key": 1},
            {"width": 1511},
            {"height": 0},
            {"profile": "42E01F"},
            {"profile": "42e0"},
            {"source": {**source, "width": 0}},
            {"source": {"x": 0, "y": 0, "width": 1}},
            {"device_pixel_ratio": 0},
            {"device_pixel_ratio": True},
            {"extra": 1},
        ):
            with self.subTest(change=change):
                self.assertIsNone(encoded_message(binary({**UNIT, **change}, ANNEX_B)))
        self.assertIsNone(encoded_message(binary(UNIT, b"")))
        missing = {name: value for name, value in UNIT.items() if name != "key"}
        self.assertIsNone(encoded_message(binary(missing, ANNEX_B)))

    def test_malformed_stills_are_dropped(self) -> None:
        for change in (
            {"codec": "jpeg"},
            {"x": -1},
            {"width": 0},
            {"height": 2.0},
            {"timestamp_us": 1},
        ):
            with self.subTest(change=change):
                self.assertIsNone(encoded_message(binary({**STILL, **change}, PNG)))
        self.assertIsNone(encoded_message(binary(STILL, b"")))

    def test_the_driver_reports_a_build_that_cannot_encode(self) -> None:
        error = driver_error({"class": "unsupported_codec"})

        self.assertIsInstance(error, UnsupportedCodecError)
        assert isinstance(error, ProtocolError)
        self.assertEqual(UNSUPPORTED_OPERATION, error.code)


class EncodedStreamTests(unittest.IsolatedAsyncioTestCase):
    async def test_messages_reach_the_viewer_only_while_its_stream_runs(
        self,
    ) -> None:
        handoff = Handoff(source=COMPOSITOR_SOURCE)
        received: list[EncodedMessage] = []

        async with handoff.stream_encoded(
            TAB, received.append, codec=EncodedCodec.H264, bitrate=2_000_000
        ):
            handoff._on_binary(binary({**UNIT, "stream": 1}, ANNEX_B))
            handoff._on_binary(binary({**STILL, "stream": 1}, PNG))
            handoff._on_binary(binary(UNIT, ANNEX_B))
        handoff._on_binary(binary({**UNIT, "stream": 1}, ANNEX_B))

        self.assertEqual(
            [
                EncodedMessage({**UNIT, "stream": 1}, ANNEX_B),
                EncodedMessage({**STILL, "stream": 1}, PNG),
            ],
            received,
        )
        self.assertEqual(
            ["stream_start", "stream_stop", "input_release"], handoff.methods()
        )
        self.assertEqual(
            {
                "stream": 1,
                "tab": HANDLE,
                "source": COMPOSITOR_SOURCE,
                "encoded": {
                    "codec": "h264",
                    "stills": True,
                    "profile": "constrained-baseline",
                    "bitrate": 2_000_000,
                },
            },
            handoff.calls[0][1],
        )
        self.assertEqual({}, handoff._streams.encoded)
        self.assertEqual({}, handoff._streams.encoded_handlers)

    async def test_the_lossless_preset_asks_for_stills_only(self) -> None:
        handoff = Handoff(source=COMPOSITOR_SOURCE)

        async with handoff.stream_encoded(
            TAB,
            lambda message: None,
            codec=EncodedCodec.PNG,
            profile=EncodedProfile.CONSTRAINED_HIGH,
            width=756,
            height=491,
        ):
            pass

        self.assertEqual(
            {
                "codec": "png",
                "stills": True,
                "profile": "constrained-high",
                "width": 756,
                "height": 491,
            },
            handoff.calls[0][1]["encoded"],
        )

    async def test_a_build_without_the_compositor_cannot_encode(self) -> None:
        handoff = Handoff()

        with self.assertRaises(UnsupportedCodecError):
            async with handoff.stream_encoded(
                TAB, lambda message: None, codec=EncodedCodec.H264
            ):
                pass

        self.assertEqual([], handoff.methods())

    async def test_a_tab_runs_one_encoded_stream(self) -> None:
        handoff = Handoff(source=COMPOSITOR_SOURCE)

        async with handoff.stream_encoded(
            TAB, lambda message: None, codec=EncodedCodec.H264
        ):
            with self.assertRaises(ProtocolError) as raised:
                async with handoff.stream_encoded(
                    TAB, lambda message: None, codec=EncodedCodec.H264
                ):
                    pass
            running = dict(handoff._streams.encoded)

        self.assertEqual(INVALID_TARGET, raised.exception.code)
        self.assertEqual({TAB: 1}, running)

    async def test_a_stream_that_fails_to_start_keeps_no_handler(self) -> None:
        handoff = Handoff(source=COMPOSITOR_SOURCE, fails={"stream_start"})

        with self.assertRaises(RuntimeError):
            async with handoff.stream_encoded(
                TAB, lambda message: None, codec=EncodedCodec.H264
            ):
                pass

        self.assertEqual({}, handoff._streams.encoded)
        self.assertEqual({}, handoff._streams.encoded_handlers)

    async def test_controls_go_to_the_running_stream_with_only_what_changed(
        self,
    ) -> None:
        handoff = Handoff(source=COMPOSITOR_SOURCE)

        async with handoff.stream_encoded(
            TAB, lambda message: None, codec=EncodedCodec.H264
        ):
            await handoff.stream_control(TAB, bitrate=500_000, keyframe=True)
            await handoff.stream_control(TAB, crop=Crop(4, 8, 640, 360))
            await handoff.stream_control(TAB, crop=None, max_fps=30)
            await handoff.stream_control(TAB, width=756, height=491)

        self.assertEqual(
            [
                {"stream": 1, "bitrate": 500_000, "keyframe": True},
                {
                    "stream": 1,
                    "crop": {"x": 4, "y": 8, "width": 640, "height": 360},
                },
                {"stream": 1, "max_fps": 30, "crop": None},
                {"stream": 1, "width": 756, "height": 491},
            ],
            [params for method, params in handoff.calls if method == "stream_control"],
        )

    async def test_controls_need_a_running_encoded_stream(self) -> None:
        handoff = Handoff(source=COMPOSITOR_SOURCE)

        async with handoff.stream_tab(TAB, lambda frame: None):
            with self.assertRaises(ProtocolError) as raised:
                await handoff.stream_control(TAB, keyframe=True)

        self.assertEqual(INVALID_TARGET, raised.exception.code)
        self.assertNotIn("stream_control", handoff.methods())

    async def test_bitrates_below_the_floor_are_refused_before_the_browser(
        self,
    ) -> None:
        handoff = Handoff(source=COMPOSITOR_SOURCE)
        below = MIN_ENCODED_BITRATE - 1

        with self.assertRaises(ProtocolError) as started:
            async with handoff.stream_encoded(
                TAB, lambda message: None, codec=EncodedCodec.H264, bitrate=below
            ):
                pass
        async with handoff.stream_encoded(
            TAB, lambda message: None, codec=EncodedCodec.H264
        ):
            with self.assertRaises(ProtocolError) as controlled:
                await handoff.stream_control(TAB, bitrate=below)
            await handoff.stream_control(TAB, bitrate=MIN_ENCODED_BITRATE)

        self.assertEqual(UNSUPPORTED_OPERATION, started.exception.code)
        self.assertEqual(UNSUPPORTED_OPERATION, controlled.exception.code)
        self.assertEqual(
            [{"stream": 1, "bitrate": MIN_ENCODED_BITRATE}],
            [params for method, params in handoff.calls if method == "stream_control"],
        )
        self.assertEqual(1, handoff.methods().count("stream_start"))


if __name__ == "__main__":
    unittest.main()
