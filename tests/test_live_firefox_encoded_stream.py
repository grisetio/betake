from __future__ import annotations

import asyncio
import struct
import time
import unittest
from collections.abc import Callable
from typing import TYPE_CHECKING, Final, cast

from betake.driver import (
    Crop,
    EncodedCodec,
    EncodedMessage,
    UnsupportedCodecError,
)
from betake.firefox_driver import FirefoxDriver
from betake.protocol import ProtocolError
from betake.protocol.errors import INVALID_TARGET
from tests.firefox_live_support import FirefoxCase, FixtureServer
from tests.live_engines import (
    Engine,
    Platform,
    engine_specific,
    quarantined,
    serial_live,
)

ANIMATION_MS: Final = 1500
ANIMATED_PAGE: Final = f"""<!doctype html><title>encoded</title>
<style>html,body{{margin:0;background:#fff}}
#block{{position:fixed;left:0;top:40px;width:80px;height:80px;background:#36c}}</style>
<div id="block"></div><script>
const block = document.getElementById("block");
const started = performance.now();
const frame = now => {{
  if (now - started > {ANIMATION_MS}) return;
  block.style.transform = `translateX(${{Math.round(now - started) % 600}}px)`;
  requestAnimationFrame(frame);
}};
requestAnimationFrame(frame);
</script>"""
START_CODE: Final = b"\x00\x00\x00\x01"
SPS_NAL: Final = 7
PNG_SIGNATURE: Final = b"\x89PNG\r\n\x1a\n"
PNG_SIZE: Final = struct.Struct("!II")
WAIT_SECONDS: Final = 10.0
POLL_SECONDS: Final = 0.01
CROP: Final = Crop(20, 30, 400, 240)
SCALED: Final = (320, 192)
CROPPED_SOURCE: Final = {"x": 20, "y": 30, "width": 400, "height": 240}
REFUSAL_TESTS: Final = (
    "tests.test_encoded_stream.EncodedStreamTests."
    "test_a_build_without_the_compositor_cannot_encode"
)
STREAM_TESTS: Final = "tests.test_encoded_stream.EncodedStreamTests"


def units(messages: list[EncodedMessage]) -> list[EncodedMessage]:
    return [message for message in messages if message.header["type"] == "frame"]


def stills(messages: list[EncodedMessage]) -> list[EncodedMessage]:
    return [message for message in messages if message.header["type"] == "still"]


def png_size(payload: bytes) -> tuple[int, int]:
    return PNG_SIZE.unpack_from(payload, 16)


async def until(test: Callable[[], bool]) -> bool:
    deadline = time.monotonic() + WAIT_SECONDS
    while not test():
        if time.monotonic() > deadline:
            return False
        await asyncio.sleep(POLL_SECONDS)
    return True


if TYPE_CHECKING:
    _FixtureBase = FirefoxCase
else:
    _FixtureBase = object


class AnimatedPageFixture(_FixtureBase):
    async def asyncSetUp(self) -> None:
        self.server = FixtureServer(pages={"/animated": ANIMATED_PAGE})
        self.addCleanup(self.server.__exit__)

    async def opened(self) -> tuple[FirefoxDriver, str]:
        driver = await self.started()
        tab = await driver.create_tab(f"{self.server.url}animated")
        return driver, tab.tab_id


@serial_live("measures video encode cadence under load")
@engine_specific(Engine.FIREFOX_SIGNED, covered_by=REFUSAL_TESTS)
class MozillaBuildEncodedStreamTests(AnimatedPageFixture, FirefoxCase):
    async def test_mozillas_build_refuses_to_encode(self) -> None:
        driver, tab = await self.opened()

        with self.assertRaises(UnsupportedCodecError):
            async with driver.stream_encoded(
                tab, lambda message: None, codec=EncodedCodec.H264
            ):
                pass


@serial_live("measures video encode cadence under load")
@engine_specific(Engine.FIREFOX_PATCHED, covered_by=STREAM_TESTS)
class FirefoxEncodedStreamTests(AnimatedPageFixture, FirefoxCase):
    shared_driver = True

    @quarantined(575, Platform.LINUX)
    async def test_units_open_with_a_key_and_a_still_follows_the_last_composite(
        self,
    ) -> None:
        driver, tab = await self.opened()
        messages: list[EncodedMessage] = []

        async with driver.stream_encoded(tab, messages.append, codec=EncodedCodec.H264):
            settled = await until(
                lambda: (
                    bool(stills(messages))
                    and bool(units(messages))
                    and stills(messages)[-1].header["composite"]
                    == units(messages)[-1].header["composite"]
                )
            )

        self.assertTrue(settled, [message.header for message in messages][-5:])
        video = units(messages)
        first = video[0]
        self.assertTrue(first.header["key"])
        self.assertTrue(first.payload.startswith(START_CODE))
        self.assertEqual(SPS_NAL, first.payload[4] & 0x1F)
        stamps = [cast("int", unit.header["timestamp_us"]) for unit in video]
        self.assertEqual(sorted(set(stamps)), stamps)
        composites = [cast("int", unit.header["composite"]) for unit in video]
        self.assertEqual(sorted(composites), composites)
        self.assertGreater(len(set(composites)), 1)
        still = stills(messages)[-1]
        self.assertTrue(still.payload.startswith(PNG_SIGNATURE))
        self.assertEqual(
            (still.header["width"], still.header["height"]), png_size(still.payload)
        )

    @quarantined(575, Platform.LINUX)
    async def test_controls_reach_the_next_unit(self) -> None:
        driver, tab = await self.opened()
        messages: list[EncodedMessage] = []

        async with driver.stream_encoded(tab, messages.append, codec=EncodedCodec.H264):
            self.assertTrue(await until(lambda: bool(units(messages))))
            sent = len(messages)
            applied = await driver.stream_control(
                tab,
                bitrate=1_000_000,
                crop=CROP,
                width=SCALED[0],
                height=SCALED[1],
                keyframe=True,
            )
            reached = await until(
                lambda: any(
                    unit.header["source"] == CROPPED_SOURCE
                    and (unit.header["width"], unit.header["height"]) == SCALED
                    for unit in units(messages[sent:])
                )
            )
            keyed = any(unit.header["key"] for unit in units(messages[sent:]))
            cleared = await driver.stream_control(tab, crop=None)

        self.assertTrue(reached)
        self.assertTrue(keyed)
        self.assertEqual(
            {
                "bitrate": 1_000_000,
                "max_fps": None,
                "width": SCALED[0],
                "height": SCALED[1],
                "crop": CROPPED_SOURCE,
            },
            applied,
        )
        self.assertIsNone(cleared["crop"])

    @quarantined(575, Platform.LINUX)
    async def test_a_tab_runs_one_encoded_stream(self) -> None:
        driver, tab = await self.opened()

        async with driver.stream_encoded(
            tab, lambda message: None, codec=EncodedCodec.H264
        ):
            with self.assertRaises(ProtocolError) as raised:
                async with driver.stream_encoded(
                    tab, lambda message: None, codec=EncodedCodec.PNG
                ):
                    pass

        self.assertEqual(INVALID_TARGET, raised.exception.code)

    @quarantined(575, Platform.LINUX)
    async def test_the_lossless_preset_sends_stills_only(self) -> None:
        driver, tab = await self.opened()
        messages: list[EncodedMessage] = []

        async with driver.stream_encoded(tab, messages.append, codec=EncodedCodec.PNG):
            self.assertTrue(await until(lambda: bool(stills(messages))))

        self.assertEqual([], units(messages))


if __name__ == "__main__":
    unittest.main()
