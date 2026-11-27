from __future__ import annotations

import asyncio
import hashlib
import io
import json
import math
import os
import struct
import unittest
import warnings
import zlib
from collections.abc import Callable, Iterator, Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path
from typing import Final, cast

import numpy as np
from PIL import Image, ImageDraw

from betake.broker import _change_fields, _match_fields
from betake.driver import (
    PAGE_ORIGIN,
    DriverBox,
    DriverClickable,
    DriverPoint,
    DriverView,
    SemanticDriver,
)
from betake.image_measure import (
    ROUND_CLEAR_LEAD,
    change_across,
    change_between,
    change_of_pixels,
    distinct_picks,
    gray_crop,
    ink_weight,
    loose_matches,
    matches_in,
    round_part,
)
from betake.look import look_at
from betake.look_image import (
    Change,
    LooseMatch,
    Match,
    PixelBox,
    RoundPart,
    look_zoom,
    scale_view,
)
from betake.observation import (
    InMemoryObservationAdapter,
    ObservationDocument,
    ObservationEngine,
    ObservationNode,
    ObservationPage,
)
from tests.test_image_commands import (
    samples_and_picture,
    shapes_png,
    textured,
    turned_middle,
)
from tests.test_image_measure import plane, png_of, scene, tab_shape
from tests.test_look import blank_png
from tests.test_loose_match import (
    PICTURE as LOOSE_PICTURE,
)
from tests.test_loose_match import (
    centre as loose_centre,
)
from tests.test_loose_match import (
    letter,
    photo,
    puzzle,
    solved,
)
from tests.test_round_part import (
    SIDE as ROUND_SIDE,
)
from tests.test_round_part import (
    miss as round_miss,
)
from tests.test_round_part import (
    turned_part,
)

ROOT: Final = Path(__file__).resolve().parents[1]
FIXTURES: Final = ROOT / "fixtures" / "image"
INPUTS: Final = FIXTURES / "inputs"
WRITE_VARIABLE: Final = "BETAKE_WRITE_IMAGE_VECTORS"
REWRITE: Final = (
    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
    "unittest tests.test_image_vectors"
)

type Entry = dict[str, object]


def optimize_png(image: Image.Image) -> bytes:
    output = io.BytesIO()
    image.save(output, format="PNG", optimize=True)
    return output.getvalue()


def rgb_sha256(image_bytes: bytes) -> str:
    rgb = Image.open(io.BytesIO(image_bytes)).convert("RGB")
    return hashlib.sha256(rgb.tobytes()).hexdigest()


def encode_webp_lossless(image: Image.Image) -> bytes:
    output = io.BytesIO()
    image.save(output, format="WEBP", lossless=True, quality=0, method=0)
    return output.getvalue()


def encode_jpeg(
    image: Image.Image, quality: int = 92, *, subsampling: int = 0
) -> bytes:
    output = io.BytesIO()
    image.convert("RGB").save(
        output, format="JPEG", quality=quality, subsampling=subsampling
    )
    return output.getvalue()


def box_json(box: PixelBox) -> list[int]:
    return [box.x, box.y, box.width, box.height]


def view_box_json(box: DriverBox | None) -> list[float] | None:
    if box is None:
        return None
    return [box.x, box.y, box.width, box.height]


def match_json(found: Match) -> Entry:
    return {
        "box": box_json(found.box),
        "score": found.score,
        "shown": _match_fields(found),
    }


def loose_match_json(found: LooseMatch) -> Entry:
    return {
        "box": box_json(found.box),
        "score": found.score,
        "standout": found.standout,
        "degrees": found.degrees,
        "scale": found.scale,
        "shown": _match_fields(found),
    }


def change_json(found: Change) -> Entry:
    return {
        "dx": found.dx,
        "dy": found.dy,
        "shift_score": found.shift_score,
        "degrees": found.degrees,
        "turn_score": found.turn_score,
        "shown": _change_fields(found, 1.0),
    }


def round_part_json(found: RoundPart) -> Entry:
    return {
        "x": found.x,
        "y": found.y,
        "radius": found.radius,
        "turns": [
            {"degrees": turn.degrees, "score": turn.score} for turn in found.turns
        ],
        "lead": found.lead,
        "shown": {
            "centre": [round(found.x), round(found.y)],
            "radius": round(found.radius),
            "turns": [
                {"turned": round(turn.degrees), "score": round(turn.score, 2)}
                for turn in found.turns
            ],
            **(
                {}
                if not found.turns
                else {
                    "lead": round(found.lead, 2),
                    "stands_out": found.lead >= ROUND_CLEAR_LEAD,
                }
            ),
        },
    }


class AssetStore:
    def __init__(self) -> None:
        self.files: dict[str, bytes] = {}

    def put(self, name: str, data: bytes) -> str:
        existing = self.files.get(name)
        if existing is not None:
            assert existing == data, f"asset {name} written with differing bytes"
        else:
            self.files[name] = data
        return name


def textured_rgb(seed: int, width: int, height: int) -> Image.Image:
    rng = np.random.default_rng(seed)
    arr = rng.integers(0, 256, size=(height, width, 3), dtype=np.uint8)
    return Image.fromarray(arr, "RGB")


def build_scale_view_vectors(assets: AssetStore) -> Entry:
    zoom_cases: list[Entry] = []
    for width, height, max_edge, max_zoom, zoom_edge in (
        (200.0, 100.0, 1280, 1.0, None),
        (2000.0, 1000.0, 1000, 1.0, None),
        (100.0, 40.0, 1280, 4.0, None),
        (640.0, 40.0, 1280, 4.0, None),
        (100.0, 40.0, 1280, 4.0, 640),
        (800.0, 300.0, 1280, 4.0, 640),
        (1440.0, 739.0, 1280, 1.0, None),
    ):
        zoom_cases.append(
            {
                "width": width,
                "height": height,
                "max_edge": max_edge,
                "max_zoom": max_zoom,
                "zoom_edge": zoom_edge,
                "expected": look_zoom(
                    width,
                    height,
                    max_edge=max_edge,
                    max_zoom=max_zoom,
                    zoom_edge=zoom_edge,
                ),
            }
        )

    cases: list[Entry] = []

    def add_case(
        name: str,
        asset_name: str,
        raw: bytes,
        view_width: int,
        view_height: int,
        marks: tuple[DriverBox | None, ...],
        *,
        max_edge: int,
        max_zoom: float = 1.0,
        zoom_edge: int | None = None,
        origin: DriverPoint = PAGE_ORIGIN,
        scroll: DriverPoint = PAGE_ORIGIN,
    ) -> None:
        assets.put(asset_name, raw)
        view = DriverView(
            raw, view_width, view_height, marks, origin=origin, scroll=scroll
        )
        result = scale_view(
            view, max_edge=max_edge, max_zoom=max_zoom, zoom_edge=zoom_edge
        )
        entry: Entry = {
            "name": name,
            "input": asset_name,
            "view_width": view_width,
            "view_height": view_height,
            "origin": [origin.x, origin.y],
            "scroll": [scroll.x, scroll.y],
            "marks": [view_box_json(box) for box in marks],
            "max_edge": max_edge,
            "max_zoom": max_zoom,
            "zoom_edge": zoom_edge,
            "expected": {
                "width": result.width,
                "height": result.height,
                "origin": [result.origin.x, result.origin.y],
                "scroll": [result.scroll.x, result.scroll.y],
                "page_pixels_per_pixel": result.page_pixels_per_pixel,
                "boxes": [view_box_json(box) for box in result.boxes],
                "rgb_sha256": rgb_sha256(result.png),
            },
        }
        cases.append(entry)

    add_case(
        "clean-200x100",
        "blank-200x100.png",
        blank_png(200, 100),
        200,
        100,
        (DriverBox(40, 40, 60, 30), None, DriverBox(150, 60, 30, 30)),
        max_edge=1280,
    )
    add_case(
        "shrink-2000x1000",
        "blank-2000x1000.png",
        blank_png(2000, 1000),
        2000,
        1000,
        (DriverBox(1000, 500, 400, 200),),
        max_edge=1000,
    )
    add_case(
        "small-zoomed-4x",
        "blank-100x40.png",
        blank_png(100, 40),
        100,
        40,
        (DriverBox(10, 10, 20, 20),),
        max_edge=1280,
        max_zoom=4.0,
    )
    add_case(
        "wide-capped-max-edge",
        "blank-640x40.png",
        blank_png(640, 40),
        640,
        40,
        (),
        max_edge=1280,
        max_zoom=4.0,
    )
    add_case(
        "small-unzoomed",
        "blank-100x40.png",
        blank_png(100, 40),
        100,
        40,
        (DriverBox(10, 10, 20, 20),),
        max_edge=1280,
    )
    add_case(
        "small-zoom-edge-640",
        "blank-100x40.png",
        blank_png(100, 40),
        100,
        40,
        (DriverBox(10, 10, 20, 20),),
        max_edge=1280,
        max_zoom=4.0,
        zoom_edge=640,
    )
    add_case(
        "kept-800x300-zoom-edge-640",
        "blank-800x300.png",
        blank_png(800, 300),
        800,
        300,
        (),
        max_edge=1280,
        max_zoom=4.0,
        zoom_edge=640,
    )
    add_case(
        "dense-200x80-unzoomed",
        "blank-200x80.png",
        blank_png(200, 80),
        100,
        40,
        (DriverBox(10, 10, 20, 20),),
        max_edge=1280,
    )
    add_case(
        "dense-200x80-zoomed",
        "blank-200x80.png",
        blank_png(200, 80),
        100,
        40,
        (DriverBox(10, 10, 20, 20),),
        max_edge=1280,
        max_zoom=4.0,
        zoom_edge=640,
    )
    add_case(
        "dense-page-2880x1478",
        "blank-2880x1478.png",
        blank_png(2880, 1478),
        1440,
        739,
        (DriverBox(10, 10, 20, 20),),
        max_edge=1280,
    )

    tex_120 = textured_rgb(21, 120, 80)
    add_case(
        "textured-unchanged-png",
        "tex-120x80.png",
        optimize_png(tex_120),
        120,
        80,
        (DriverBox(12.5, 8.25, 30.0, 20.0),),
        max_edge=1280,
        origin=DriverPoint(10.0, 20.0),
        scroll=DriverPoint(0.0, 350.0),
    )
    tex_180 = textured_rgb(22, 180, 120)
    add_case(
        "textured-shrunk-lanczos",
        "tex-180x120.png",
        optimize_png(tex_180),
        180,
        120,
        (DriverBox(30.0, 20.0, 60.0, 40.0),),
        max_edge=90,
    )
    tex_60 = textured_rgb(23, 60, 40)
    add_case(
        "textured-enlarged-lanczos",
        "tex-60x40.png",
        optimize_png(tex_60),
        60,
        40,
        (DriverBox(5.0, 5.0, 15.0, 10.0),),
        max_edge=1280,
        max_zoom=3.0,
    )
    rng_rgba = np.random.default_rng(24)
    rgba_arr = rng_rgba.integers(0, 256, size=(60, 80, 4), dtype=np.uint8)
    rgba_arr[0, :, 3] = 0
    rgba_arr[1, :, 3] = 128
    add_case(
        "textured-rgba-png",
        "tex-rgba-80x60.png",
        optimize_png(Image.fromarray(rgba_arr, "RGBA")),
        80,
        60,
        (),
        max_edge=50,
    )
    gray_arr = rng_rgba.integers(0, 256, size=(60, 80), dtype=np.uint8)
    add_case(
        "textured-gray-l-png",
        "tex-gray-80x60.png",
        optimize_png(Image.fromarray(gray_arr, "L")),
        80,
        60,
        (),
        max_edge=60,
    )
    la_arr = rng_rgba.integers(0, 256, size=(60, 80, 2), dtype=np.uint8)
    la_arr[0, :, 1] = 0
    add_case(
        "textured-la-png",
        "tex-la-80x60.png",
        optimize_png(Image.fromarray(la_arr, "LA")),
        80,
        60,
        (),
        max_edge=60,
    )
    pal_img = tex_60.convert("P", palette=Image.Palette.ADAPTIVE, colors=64)
    add_case(
        "textured-palette-png",
        "tex-palette-60x40.png",
        optimize_png(pal_img),
        60,
        40,
        (),
        max_edge=1280,
        max_zoom=2.0,
    )
    add_case(
        "textured-webp-lossless",
        "tex-60x40.webp",
        encode_webp_lossless(tex_60),
        60,
        40,
        (),
        max_edge=1280,
        max_zoom=2.0,
    )

    return {"look_zoom": zoom_cases, "scale_view": cases}


@dataclass(frozen=True, eq=False)
class _Target:
    token: str


class _LookStubDriver:
    def __init__(self, view: DriverView) -> None:
        self.view = view
        self.calls: list[Entry] = []

    async def capture_view(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        marks: Sequence[object] = (),
        media: Sequence[object] = (),
        region: DriverBox | None = None,
    ) -> DriverView:
        self.calls.append(
            {
                "tab_id": tab_id,
                "target": target.token if isinstance(target, _Target) else None,
                "marks": [item.token for item in marks if isinstance(item, _Target)],
                "media": [item.token for item in media if isinstance(item, _Target)],
                "region": view_box_json(region),
            }
        )
        return self.view


def build_look_vectors(assets: AssetStore) -> Entry:
    small_png = assets.put("look-160x80.png", optimize_png(textured_rgb(31, 160, 80)))
    small_bytes = assets.files[small_png]
    wide_png = assets.put("look-320x200.png", blank_png(320, 200))
    wide_bytes = assets.files[wide_png]

    scenarios: list[Entry] = []

    async def run_scenario(
        name: str,
        *,
        nodes: Sequence[
            tuple[
                str,
                str | None,
                str | None,
                bool,
                Sequence[tuple[str, str | None, str | None, bool]],
            ]
        ],
        marks: Sequence[DriverBox | None],
        media: Sequence[DriverBox | None],
        clickables: Sequence[tuple[str, DriverBox, str | None]],
        image_name: str,
        image_bytes: bytes,
        view_size: tuple[int, int],
        target_token: str | None = None,
        target_ref: str | None = None,
        region: DriverBox | None = None,
        pre_snapshot: bool = False,
        fail_survey: bool = False,
    ) -> Entry:
        tokens: dict[str, _Target] = {}

        def tok(token_name: str | None) -> _Target | None:
            if token_name is None:
                return None
            return tokens.setdefault(token_name, _Target(token_name))

        obs_nodes = tuple(
            ObservationNode(
                role,
                label,
                (),
                tok(token_name),
                interactive,
                tuple(
                    ObservationNode(c_role, c_label, (), tok(c_tok), c_inter, ())
                    for c_role, c_label, c_tok, c_inter in children
                ),
            )
            for role, label, token_name, interactive, children in nodes
        )
        adapter = InMemoryObservationAdapter(
            pages={
                "tab-1": ObservationPage(
                    "https://example.test/", ObservationDocument(obs_nodes)
                )
            }
        )
        engine = ObservationEngine(adapter)
        if pre_snapshot:
            prepared = await engine.prepare_snapshot("ws-1", "tab-1")
            engine.publish(prepared)
        if fail_survey:
            from betake.observation import ObservationAdapterFailure

            adapter.capture_failure = ObservationAdapterFailure.ACCESSIBILITY_CAPTURE

        view = DriverView(
            image_bytes,
            view_size[0],
            view_size[1],
            tuple(marks),
            clickables=tuple(
                DriverClickable(cast("object", tok(c_tok)), c_box, c_name)
                for c_tok, c_box, c_name in clickables
            ),
            media=tuple(media),
        )
        driver = _LookStubDriver(view)
        image = await look_at(
            cast("SemanticDriver", driver),
            engine,
            "ws-1",
            "tab-1",
            target=tok(target_token),
            target_ref=target_ref,
            region=region,
        )
        flat_nodes: list[Entry] = []
        for role, label, token_name, interactive, children in nodes:
            flat_nodes.append(
                {
                    "depth": 0,
                    "role": role,
                    "name": label,
                    "target": token_name,
                    "interactive": interactive,
                }
            )
            for c_role, c_label, c_tok, c_inter in children:
                flat_nodes.append(
                    {
                        "depth": 1,
                        "role": c_role,
                        "name": c_label,
                        "target": c_tok,
                        "interactive": c_inter,
                    }
                )
        return {
            "name": name,
            "nodes": flat_nodes,
            "pre_snapshot": pre_snapshot,
            "fail_survey": fail_survey,
            "target": target_token,
            "target_ref": target_ref,
            "region": view_box_json(region),
            "view": {
                "image": image_name,
                "width": view_size[0],
                "height": view_size[1],
                "marks": [view_box_json(b) for b in marks],
                "media": [view_box_json(b) for b in media],
                "clickables": [
                    {
                        "target": c_tok,
                        "box": view_box_json(c_box),
                        "name": c_name,
                    }
                    for c_tok, c_box, c_name in clickables
                ],
            },
            "expected_capture": driver.calls[0],
            "expected": {
                "width": image.width,
                "height": image.height,
                "page_pixels_per_pixel": image.page_pixels_per_pixel,
                "boxes": [view_box_json(b) for b in image.boxes],
                "refs": [
                    {
                        "ref": ref.ref,
                        "role": ref.role,
                        "name": ref.name,
                        "box": view_box_json(ref.box),
                    }
                    for ref in image.refs
                ],
                "rgb_sha256": rgb_sha256(image.png),
            },
        }

    async def collect() -> list[Entry]:
        out: list[Entry] = []
        out.append(
            await run_scenario(
                "plain-page-controls-and-clickables",
                nodes=(
                    ("link", "Next page", "t-link", True, ()),
                    ("button", "Menu", "t-hidden", True, ()),
                    ("img", "Harbor at dawn", "t-img", False, ()),
                    ("img", None, "t-unnamed-img", False, ()),
                    ("figure", "Harbor green", "t-fig", False, ()),
                ),
                marks=(DriverBox(40, 60, 80, 20), None),
                media=(DriverBox(0, 100, 160, 100), None),
                clickables=(("t-swatch", DriverBox(200, 120, 40, 40), None),),
                image_name=wide_png,
                image_bytes=wide_bytes,
                view_size=(320, 200),
            )
        )
        out.append(
            await run_scenario(
                "media-capped-at-read-ref-limit",
                nodes=(
                    *(("button", f"B{i}", f"b-{i}", True, ()) for i in range(99)),
                    ("img", "First photo", "m-1", False, ()),
                    ("img", "Second photo", "m-2", False, ()),
                    ("figure", "Third figure", "m-3", False, ()),
                ),
                marks=tuple(DriverBox(float(i), 0.0, 10.0, 10.0) for i in range(99)),
                media=(
                    DriverBox(0, 20, 20, 20),
                    DriverBox(30, 20, 20, 20),
                    DriverBox(60, 20, 20, 20),
                ),
                clickables=(),
                image_name=wide_png,
                image_bytes=wide_bytes,
                view_size=(320, 200),
            )
        )
        out.append(
            await run_scenario(
                "scoped-ref-prepends-itself-and-zooms",
                nodes=(
                    (
                        "link",
                        "Next page",
                        "t-link",
                        True,
                        (("button", "Inside", "t-inside", True),),
                    ),
                ),
                marks=(DriverBox(0, 0, 160, 80), DriverBox(10, 10, 40, 20)),
                media=(),
                clickables=(),
                image_name=small_png,
                image_bytes=small_bytes,
                view_size=(160, 80),
                target_token="t-link",
                target_ref="@e1",
                pre_snapshot=True,
            )
        )
        out.append(
            await run_scenario(
                "region-zooms-and-reuses-held-refs",
                nodes=(("link", "Next page", "t-link", True, ()),),
                marks=(DriverBox(10, 10, 40, 20),),
                media=(),
                clickables=(("t-swatch", DriverBox(60, 20, 20, 20), "Tile"),),
                image_name=small_png,
                image_bytes=small_bytes,
                view_size=(160, 80),
                region=DriverBox(20, 10, 160, 80),
                pre_snapshot=True,
            )
        )
        out.append(
            await run_scenario(
                "survey-failure-still-scales-image",
                nodes=(("link", "Next page", "t-link", True, ()),),
                marks=(),
                media=(),
                clickables=(("t-swatch", DriverBox(20, 20, 30, 30), "Swatch"),),
                image_name=small_png,
                image_bytes=small_bytes,
                view_size=(160, 80),
                fail_survey=True,
            )
        )
        return out

    scenarios = asyncio.run(collect())
    return {"scenarios": scenarios}


def build_match_vectors(assets: AssetStore) -> Entry:
    cases: list[Entry] = []

    image_twins = scene()
    draw = ImageDraw.Draw(image_twins, "RGBA")
    tab_shape(draw, (30, 150), (255, 255, 255, 120))
    tab_shape(draw, (400, 152), (0, 0, 0, 110))
    tab_shape(draw, (250, 150), (0, 0, 0, 110), tab_on_top=True)
    twins_bytes = optimize_png(image_twins)
    twins_name = assets.put("match-twins.png", twins_bytes)
    twins_found = matches_in(
        twins_bytes, PixelBox(26, 146, 80, 60), PixelBox(0, 0, 640, 400), 3
    )
    cases.append(
        {
            "name": "light-shape-ranks-dark-twin-above-different-shape",
            "input": twins_name,
            "template": [26, 146, 80, 60],
            "area": [0, 0, 640, 400],
            "limit": 3,
            "expected": [match_json(m) for m in twins_found],
        }
    )

    image_area = scene()
    draw_area = ImageDraw.Draw(image_area, "RGBA")
    tab_shape(draw_area, (30, 150), (255, 255, 255, 120))
    tab_shape(draw_area, (400, 152), (0, 0, 0, 110))
    area_bytes = optimize_png(image_area)
    area_name = assets.put("match-area.png", area_bytes)
    area_found = matches_in(
        area_bytes, PixelBox(26, 146, 80, 60), PixelBox(150, 100, 200, 150), 2
    )
    cases.append(
        {
            "name": "search-stays-inside-given-area",
            "input": area_name,
            "template": [26, 146, 80, 60],
            "area": [150, 100, 200, 150],
            "limit": 2,
            "expected": [match_json(m) for m in area_found],
        }
    )

    blank_bytes = optimize_png(Image.new("RGB", (100, 100), (200, 200, 200)))
    blank_name = assets.put("match-blank.png", blank_bytes)
    blank_found = matches_in(
        blank_bytes, PixelBox(0, 0, 20, 20), PixelBox(0, 0, 100, 100), 3
    )
    cases.append(
        {
            "name": "flat-template-has-no-matches",
            "input": blank_name,
            "template": [0, 0, 20, 20],
            "area": [0, 0, 100, 100],
            "limit": 3,
            "expected": [match_json(m) for m in blank_found],
        }
    )

    cmd_shapes = shapes_png()
    cmd_shapes_name = assets.put("match-cmd-shapes.png", cmd_shapes)
    cmd_full = matches_in(
        cmd_shapes, PixelBox(16, 66, 60, 60), PixelBox(0, 0, 320, 200), 3
    )
    cmd_sub = matches_in(
        cmd_shapes, PixelBox(16, 66, 60, 60), PixelBox(100, 0, 220, 200), 3
    )
    cases.append(
        {
            "name": "command-shapes-full",
            "input": cmd_shapes_name,
            "template": [16, 66, 60, 60],
            "area": [0, 0, 320, 200],
            "limit": 3,
            "expected": [match_json(m) for m in cmd_full],
        }
    )
    cases.append(
        {
            "name": "command-shapes-within",
            "input": cmd_shapes_name,
            "template": [16, 66, 60, 60],
            "area": [100, 0, 220, 200],
            "limit": 3,
            "expected": [match_json(m) for m in cmd_sub],
        }
    )

    picks_cases: list[Entry] = []
    pick_inputs: tuple[tuple[str, tuple[tuple[Match, ...], ...]], ...] = (
        ("empty-outer", ()),
        ("empty-inner", ((Match(PixelBox(0, 0, 20, 20), 0.9),), ())),
        (
            "avoids-overlap",
            (
                (
                    Match(PixelBox(10, 10, 20, 20), 0.95),
                    Match(PixelBox(100, 10, 20, 20), 0.70),
                ),
                (
                    Match(PixelBox(12, 12, 20, 20), 0.90),
                    Match(PixelBox(50, 10, 20, 20), 0.80),
                ),
            ),
        ),
        (
            "equal-sums-keep-first-choice",
            (
                (Match(PixelBox(0, 0, 20, 20), 0.05),),
                (Match(PixelBox(100, 0, 20, 20), 0.1),),
                (
                    Match(PixelBox(200, 0, 20, 20), 0.05),
                    Match(PixelBox(300, 0, 20, 20), 0.05000000000000001),
                ),
            ),
        ),
        (
            "all-overlapping-returns-none",
            (
                (Match(PixelBox(10, 10, 20, 20), 0.9),),
                (Match(PixelBox(15, 15, 20, 20), 0.8),),
            ),
        ),
    )
    for name, candidates in pick_inputs:
        picks = distinct_picks(candidates)
        picks_cases.append(
            {
                "name": name,
                "candidates": [
                    [match_json(item) for item in group] for group in candidates
                ],
                "expected": None if picks is None else list(picks),
            }
        )

    return {
        "tolerances": {"score": 1e-11},
        "matches": cases,
        "distinct_picks": picks_cases,
    }


def build_change_vectors(assets: AssetStore) -> Entry:
    base_scene = scene()

    between_cases: list[Entry] = []

    slide_before = base_scene.crop((200, 100, 360, 260))
    slide_after = base_scene.crop((188, 103, 348, 263))
    sb_name = assets.put("change-slide-before.png", optimize_png(slide_before))
    sa_name = assets.put("change-slide-after.png", optimize_png(slide_after))
    between_cases.append(
        {
            "name": "sliding-12-minus3",
            "before": sb_name,
            "after": sa_name,
            "expected": change_json(
                change_between(plane(slide_before), plane(slide_after))
            ),
        }
    )

    disc = base_scene.crop((200, 100, 400, 300))
    disc_name = assets.put("change-disc-200.png", optimize_png(disc))
    for clockwise, label in ((30.0, "30"), (-75.0, "minus75"), (7.5, "7p5")):
        turned = disc.rotate(-clockwise, resample=Image.Resampling.BICUBIC)
        turned_name = assets.put(
            f"change-disc-turned-{label}.png", optimize_png(turned)
        )
        between_cases.append(
            {
                "name": f"turning-{label}",
                "before": disc_name,
                "after": turned_name,
                "expected": change_json(change_between(plane(disc), plane(turned))),
            }
        )

    unchanged = base_scene.crop((200, 100, 300, 200))
    unchanged_name = assets.put("change-unchanged-100.png", optimize_png(unchanged))
    between_cases.append(
        {
            "name": "unchanged",
            "before": unchanged_name,
            "after": unchanged_name,
            "expected": change_json(change_between(plane(unchanged), plane(unchanged))),
        }
    )

    half = base_scene.resize((320, 200), Image.Resampling.LANCZOS)
    moved = Image.new("RGB", base_scene.size)
    moved.paste(base_scene, (10, 0))
    half_bytes = optimize_png(half)
    moved_bytes = optimize_png(moved)
    half_name = assets.put("change-half.png", half_bytes)
    moved_name = assets.put("change-moved.png", moved_bytes)

    cmd_tex = textured(320, 200)
    cmd_shifted = Image.new("RGB", cmd_tex.size)
    cmd_shifted.paste(cmd_tex, (6, 0))
    cmd_spun = turned_middle(cmd_shifted, 20)
    cmd_tex_bytes = optimize_png(cmd_tex)
    cmd_shifted_bytes = optimize_png(cmd_shifted)
    cmd_spun_bytes = optimize_png(cmd_spun)
    cmd_tex_name = assets.put("change-cmd-tex.png", cmd_tex_bytes)
    cmd_shifted_name = assets.put("change-cmd-shifted.png", cmd_shifted_bytes)
    cmd_spun_name = assets.put("change-cmd-spun.png", cmd_spun_bytes)

    across_cases: list[Entry] = [
        {
            "name": "differently-scaled-crops",
            "before": half_name,
            "before_area": [100.0, 50.0, 80.0, 80.0],
            "after": moved_name,
            "after_area": [200.0, 100.0, 160.0, 160.0],
            "size": [160, 160],
            "expected": change_json(
                change_across(
                    (half_bytes, (100.0, 50.0, 80.0, 80.0)),
                    (moved_bytes, (200.0, 100.0, 160.0, 160.0)),
                    (160, 160),
                )
            ),
        },
        {
            "name": "command-measure-shift",
            "before": cmd_tex_name,
            "before_area": [110.0, 50.0, 100.0, 100.0],
            "after": cmd_shifted_name,
            "after_area": [110.0, 50.0, 100.0, 100.0],
            "size": [100, 100],
            "expected": change_json(
                change_across(
                    (cmd_tex_bytes, (110.0, 50.0, 100.0, 100.0)),
                    (cmd_shifted_bytes, (110.0, 50.0, 100.0, 100.0)),
                    (100, 100),
                )
            ),
        },
        {
            "name": "command-measure-turn",
            "before": cmd_shifted_name,
            "before_area": [110.0, 50.0, 100.0, 100.0],
            "after": cmd_spun_name,
            "after_area": [110.0, 50.0, 100.0, 100.0],
            "size": [100, 100],
            "expected": change_json(
                change_across(
                    (cmd_shifted_bytes, (110.0, 50.0, 100.0, 100.0)),
                    (cmd_spun_bytes, (110.0, 50.0, 100.0, 100.0)),
                    (100, 100),
                )
            ),
        },
    ]

    px_20 = png_of(Image.new("RGB", (20, 20)))
    px_21 = png_of(Image.new("RGB", (21, 20)))
    px_7 = png_of(Image.new("RGB", (7, 7)))
    drag_before = optimize_png(cmd_tex.crop((110, 50, 210, 150)))
    drag_after = optimize_png(turned_middle(cmd_tex, -15).crop((110, 50, 210, 150)))
    px_20_name = assets.put("change-px-20x20.png", px_20)
    px_21_name = assets.put("change-px-21x20.png", px_21)
    px_7_name = assets.put("change-px-7x7.png", px_7)
    drag_before_name = assets.put("change-drag-before.png", drag_before)
    drag_after_name = assets.put("change-drag-after.png", drag_after)

    pixels_cases: list[Entry] = []
    for name, b_name, b_bytes, a_name, a_bytes in (
        ("different-sizes", px_20_name, px_20, px_21_name, px_21),
        ("too-small", px_7_name, px_7, px_7_name, px_7),
        (
            "drag-turn-minus15",
            drag_before_name,
            drag_before,
            drag_after_name,
            drag_after,
        ),
        (
            "drag-unchanged",
            drag_before_name,
            drag_before,
            drag_before_name,
            drag_before,
        ),
    ):
        found = change_of_pixels(b_bytes, a_bytes)
        pixels_cases.append(
            {
                "name": name,
                "before": b_name,
                "after": a_name,
                "expected": None if found is None else change_json(found),
            }
        )

    wide_scale = 1547 / 1280
    wide_strip = optimize_png(textured_rgb(44, 1280, 8).convert("L"))
    edge = np.zeros((1, 10), dtype=np.uint8)
    edge[0, :5] = 255
    edge_png = optimize_png(Image.fromarray(edge, "L"))
    crop_inputs: tuple[
        tuple[str, str, bytes, tuple[float, ...], tuple[int, int]], ...
    ] = (
        (
            "float32-box-meets-right-edge-crops",
            "crop-wide-strip.png",
            wide_strip,
            (425 * wide_scale / wide_scale, 0.0, 855 * wide_scale / wide_scale, 8.0),
            (855, 8),
        ),
        (
            "float32-box-meets-right-edge-resamples",
            "crop-wide-strip.png",
            wide_strip,
            (425 * wide_scale / wide_scale, 0.0, 855 * wide_scale / wide_scale, 8.0),
            (400, 8),
        ),
        (
            "float32-box-start-rounds-to-half",
            "crop-edge-10x1.png",
            edge_png,
            (4.50000015, 0.0, 1.0, 1.0),
            (1, 1),
        ),
    )
    crop_cases: list[Entry] = []
    for name, asset, data, crop_area, size in crop_inputs:
        cropped = gray_crop(
            data,
            (crop_area[0], crop_area[1], crop_area[2], crop_area[3]),
            size,
        ).astype(np.uint8)
        crop_cases.append(
            {
                "name": name,
                "input": assets.put(asset, data),
                "area": list(crop_area),
                "size": list(size),
                "expected": (
                    cropped.ravel().tolist()
                    if cropped.size <= 8
                    else hashlib.sha256(cropped.tobytes()).hexdigest()
                ),
            }
        )

    return {
        "tolerances": {
            "dx": 1e-10,
            "dy": 1e-10,
            "shift_score": 1e-10,
            "degrees": 1e-10,
            "turn_score": 1e-10,
        },
        "change_between": between_cases,
        "change_across": across_cases,
        "change_of_pixels": pixels_cases,
        "gray_crop": crop_cases,
    }


def build_loose_match_vectors(assets: AssetStore) -> Entry:
    plain = np.full((36, 36, 3), 250.0)
    plain[10:26, 16:20] = (200, 30, 30)
    plain[5:7, :] = (30, 200, 30)
    busy = np.random.default_rng(3).integers(0, 256, (36, 36, 3), dtype=np.uint8)
    plain_png = optimize_png(Image.fromarray(plain.astype("uint8"), "RGB"))
    busy_png = optimize_png(Image.fromarray(busy, "RGB"))
    plain_name = assets.put("ink-plain-36x36.png", plain_png)
    busy_name = assets.put("ink-busy-36x36.png", busy_png)
    plain_weight = ink_weight(plain)
    assert plain_weight is not None
    busy_weight = ink_weight(busy.astype(np.float64))
    assert busy_weight is None

    tied_palette = np.array(
        [
            [level * (channel == 0), level * (channel == 1), level * (channel == 2)]
            for level in (180, 255)
            for channel in range(3)
        ],
        dtype=np.float64,
    )
    tied = np.zeros((14, 14, 3))
    tied[3:11, 3:11] = tied_palette[
        np.random.default_rng(0).integers(0, len(tied_palette), (8, 8))
    ]
    tied_png = optimize_png(Image.fromarray(tied.astype("uint8"), "RGB"))
    tied_name = assets.put("ink-tied-colours-14x14.png", tied_png)
    tied_weight = ink_weight(tied)
    assert tied_weight is not None

    ink_cases: list[Entry] = [
        {
            "name": "equal-distance-colours-break-ties-as-numpy-quicksort",
            "input": tied_name,
            "expected_none": False,
            "samples": [
                {"row": row, "col": col, "value": float(tied_weight[row, col])}
                for row, col in ((3, 3), (5, 9), (7, 7), (10, 4), (12, 12))
            ],
            "sum": float(tied_weight.sum()),
        },
        {
            "name": "plain-ground-cut-to-ink",
            "input": plain_name,
            "expected_none": False,
            "samples": [
                {"row": 18, "col": 18, "value": float(plain_weight[18, 18])},
                {"row": 6, "col": 2, "value": float(plain_weight[6, 2])},
                {"row": 0, "col": 0, "value": float(plain_weight[0, 0])},
            ],
            "sum": float(plain_weight.sum()),
        },
        {
            "name": "busy-ground-returns-none",
            "input": busy_name,
            "expected_none": True,
        },
    ]

    single_cases: list[Entry] = []

    page_r = Image.new("RGB", (400, 200), (230, 230, 230))
    sample_r = letter("R", 40, (200, 30, 30))
    page_r.paste(sample_r, (10, 70), sample_r)
    copy_r = sample_r.resize((90, 90)).rotate(
        -40, Image.Resampling.BICUBIC, expand=True
    )
    copy_r = Image.composite(
        Image.new("RGBA", copy_r.size, (20, 60, 200, 255)), copy_r, copy_r
    )
    page_r.paste(copy_r, (220, 30), copy_r)
    page_r_bytes = optimize_png(page_r)
    page_r_name = assets.put("loose-turned-r.png", page_r_bytes)
    found_r = loose_matches(
        page_r_bytes, (PixelBox(15, 75, 50, 50),), PixelBox(100, 0, 300, 200), 3
    )
    single_cases.append(
        {
            "name": "turned-larger-recoloured-r",
            "input": page_r_name,
            "templates": [[15, 75, 50, 50]],
            "area": [100, 0, 300, 200],
            "limit": 3,
            "expected": [[loose_match_json(m) for m in group] for group in found_r],
            "expected_picks": None,
            "expected_centre": [220 + copy_r.width / 2, 30 + copy_r.height / 2],
        }
    )

    cmd_png, cmd_places = samples_and_picture()
    cmd_name = assets.put("loose-cmd-samples.png", cmd_png)
    cmd_templates = (PixelBox(10, 155, 36, 36), PixelBox(60, 155, 36, 36))
    cmd_area = PixelBox(130, 0, 190, 150)
    cmd_found = loose_matches(cmd_png, cmd_templates, cmd_area, 3)
    cmd_picks = distinct_picks(cmd_found)
    single_cases.append(
        {
            "name": "command-samples-and-picture",
            "input": cmd_name,
            "templates": [box_json(t) for t in cmd_templates],
            "area": box_json(cmd_area),
            "limit": 3,
            "expected": [[loose_match_json(m) for m in group] for group in cmd_found],
            "expected_picks": None if cmd_picks is None else list(cmd_picks),
            "places": [list(place) for place in cmd_places],
        }
    )

    case_dup = puzzle(7, letters=True, asked=2)
    dup_bytes = encode_webp_lossless(Image.open(io.BytesIO(case_dup.png)))
    dup_name = assets.put("loose-dup-seed-7.webp", dup_bytes)
    dup_templates = (case_dup.samples[0], case_dup.samples[0])
    dup_found = loose_matches(dup_bytes, dup_templates, LOOSE_PICTURE, 3)
    dup_picks = distinct_picks(dup_found)
    assert dup_picks is not None
    single_cases.append(
        {
            "name": "distinct-picks-never-choose-one-place-twice",
            "input": dup_name,
            "templates": [box_json(t) for t in dup_templates],
            "area": box_json(LOOSE_PICTURE),
            "limit": 3,
            "expected": [[loose_match_json(m) for m in group] for group in dup_found],
            "expected_picks": list(dup_picks),
            "pair_distance": math.dist(
                loose_centre(dup_found[0][dup_picks[0]]),
                loose_centre(dup_found[1][dup_picks[1]]),
            ),
        }
    )

    tallies: list[Entry] = []

    def run_loose_seed(
        args: tuple[str, int, bool, int],
    ) -> tuple[str, bytes, Entry, int, bool]:
        tally_name, seed, letters_flag, lines = args
        case = puzzle(seed, letters=letters_flag, lines=lines)
        asset_bytes = encode_webp_lossless(Image.open(io.BytesIO(case.png)))
        asset_name = f"loose-{tally_name}-seed-{seed}.webp"
        found = loose_matches(asset_bytes, case.samples, LOOSE_PICTURE, 3)
        picks = distinct_picks(found)
        hits, together = solved(found, case.places)
        entry: Entry = {
            "seed": seed,
            "input": asset_name,
            "templates": [box_json(t) for t in case.samples],
            "area": box_json(LOOSE_PICTURE),
            "limit": 3,
            "places": [list(place) for place in case.places],
            "expected": [[loose_match_json(m) for m in group] for group in found],
            "expected_picks": None if picks is None else list(picks),
            "hits": hits,
            "together": together,
        }
        return asset_name, asset_bytes, entry, hits, together

    tally_specs = (
        ("letters-clean", range(6), True, 0, 21, 5),
        ("letters-scribbled", range(6), True, 4, 13, 0),
        ("icons-scribbled", range(100, 106), False, 4, 18, 3),
    )
    with ThreadPoolExecutor(max_workers=min(8, os.cpu_count() or 4)) as pool:
        for (
            tally_name,
            seeds,
            letters_flag,
            lines,
            min_hits,
            min_together,
        ) in tally_specs:
            results = list(
                pool.map(
                    run_loose_seed,
                    [(tally_name, seed, letters_flag, lines) for seed in seeds],
                )
            )
            cases_list: list[Entry] = []
            total_hits = 0
            total_together = 0
            for asset_name, asset_bytes, entry, hits, together in results:
                assets.put(asset_name, asset_bytes)
                cases_list.append(entry)
                total_hits += hits
                total_together += int(together)
            tallies.append(
                {
                    "name": tally_name,
                    "min_hits": min_hits,
                    "min_together": min_together,
                    "expected_hits": total_hits,
                    "expected_together": total_together,
                    "cases": cases_list,
                }
            )

    return {
        "tolerances": {
            "ink_weight": 1e-12,
            "score": 1e-10,
            "standout": 1e-9,
            "degrees": 1e-10,
            "scale": 1e-12,
        },
        "ink_weight": ink_cases,
        "single_cases": single_cases,
        "tallies": tallies,
    }


def build_round_part_vectors(assets: AssetStore) -> Entry:
    tallies: list[Entry] = []
    reused_seed3_ring4: tuple[str, PixelBox] | None = None

    def run_round_seed(
        args: tuple[str, int, int, tuple[int, int, int], str],
    ) -> tuple[str, bytes, PixelBox, Entry, bool, bool, bool]:
        group_name, seed, ring, ring_colour, source = args
        png, box, wanted = turned_part(
            seed, ring=ring, ring_colour=ring_colour, source=source
        )
        asset_bytes = encode_webp_lossless(Image.open(io.BytesIO(png)))
        asset_name = f"round-{group_name}-seed-{seed}.webp"
        part = round_part(asset_bytes, box, 3)
        misses = [round_miss(turn.degrees, wanted) for turn in part.turns] or [180.0]
        first_hit = misses[0] <= 5.0
        listed_hit = min(misses) <= 5.0
        clear = bool(part.turns) and part.lead >= ROUND_CLEAR_LEAD
        entry: Entry = {
            "seed": seed,
            "input": asset_name,
            "box": box_json(box),
            "limit": 3,
            "wanted": wanted,
            "expected": round_part_json(part),
            "first_hit": first_hit,
            "listed_hit": listed_hit,
            "clear": clear,
        }
        return asset_name, asset_bytes, box, entry, first_hit, listed_hit, clear

    round_specs = (
        ("photo-ring-0", range(8), 0, (255, 255, 255), "photo", 7, 7),
        ("photo-ring-4", range(8), 4, (255, 255, 255), "photo", 5, 6),
        ("shapes-ring-10", range(8), 10, (20, 20, 20), "shapes", 0, 5),
    )
    with ThreadPoolExecutor(max_workers=min(8, os.cpu_count() or 4)) as pool:
        for (
            group_name,
            seeds,
            ring,
            ring_colour,
            source,
            min_first,
            min_listed,
        ) in round_specs:
            results = list(
                pool.map(
                    run_round_seed,
                    [(group_name, seed, ring, ring_colour, source) for seed in seeds],
                )
            )
            cases_list: list[Entry] = []
            first_count = 0
            listed_count = 0
            clear_count = 0
            for (
                asset_name,
                asset_bytes,
                box,
                entry,
                first_hit,
                listed_hit,
                clear,
            ) in results:
                assets.put(asset_name, asset_bytes)
                if group_name == "photo-ring-4" and entry["seed"] == 3:
                    reused_seed3_ring4 = (asset_name, box)
                cases_list.append(entry)
                first_count += int(first_hit)
                listed_count += int(listed_hit)
                clear_count += int(clear)
            tallies.append(
                {
                    "name": group_name,
                    "min_first": min_first,
                    "min_listed": min_listed,
                    "expected_first": first_count,
                    "expected_listed": listed_count,
                    "expected_clear": clear_count,
                    "cases": cases_list,
                }
            )

    assert reused_seed3_ring4 is not None
    seed3_name, seed3_box = reused_seed3_ring4
    rough_box = PixelBox(
        seed3_box.x + 3, seed3_box.y - 2, seed3_box.width + 4, seed3_box.height + 4
    )
    rough_part = round_part(assets.files[seed3_name], rough_box, 3)

    empty_surround = Image.new("RGB", (ROUND_SIDE, ROUND_SIDE), (255, 255, 255))
    disc = photo(np.random.default_rng(4), 160, 160)
    mask = Image.new("L", disc.size)
    ImageDraw.Draw(mask).ellipse((0, 0, 159, 159), fill=255)
    empty_surround.paste(disc, (70, 70), mask)
    empty_bytes = encode_webp_lossless(empty_surround)
    empty_name = assets.put("round-empty-surround.webp", empty_bytes)
    empty_part = round_part(empty_bytes, PixelBox(70, 70, 160, 160), 3)

    cmd_orient_img = turned_middle(textured(320, 200), 40)
    cmd_orient_bytes = optimize_png(cmd_orient_img)
    cmd_orient_name = assets.put("round-cmd-orient.png", cmd_orient_bytes)
    cmd_orient_part = round_part(cmd_orient_bytes, PixelBox(112, 49, 100, 100), 3)

    single_cases: list[Entry] = [
        {
            "name": "outline-from-rough-box",
            "input": seed3_name,
            "box": box_json(rough_box),
            "limit": 3,
            "expected": round_part_json(rough_part),
        },
        {
            "name": "nothing-around-it-has-no-turns",
            "input": empty_name,
            "box": [70, 70, 160, 160],
            "limit": 3,
            "expected": round_part_json(empty_part),
        },
        {
            "name": "command-orient-turned-40",
            "input": cmd_orient_name,
            "box": [112, 49, 100, 100],
            "limit": 3,
            "expected": round_part_json(cmd_orient_part),
        },
    ]

    return {
        "tolerances": {
            "x": 1e-10,
            "y": 1e-10,
            "radius": 1e-10,
            "degrees": 1e-9,
            "score": 1e-10,
            "lead": 1e-9,
        },
        "clear_lead": ROUND_CLEAR_LEAD,
        "tallies": tallies,
        "single_cases": single_cases,
    }


def png_chunk(kind: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(kind + data)
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", crc)


def raw_png(
    size: tuple[int, int],
    depth: int,
    colour: int,
    rows: Sequence[bytes],
    extra: bytes = b"",
) -> bytes:
    header = struct.pack(">IIBBBBB", size[0], size[1], depth, colour, 0, 0, 0)
    pixels = zlib.compress(b"".join(b"\0" + row for row in rows))
    return (
        b"\x89PNG\r\n\x1a\n"
        + png_chunk(b"IHDR", header)
        + extra
        + png_chunk(b"IDAT", pixels)
        + png_chunk(b"IEND", b"")
    )


def webp_chunk(kind: bytes, data: bytes) -> bytes:
    return kind + struct.pack("<I", len(data)) + data + b"\0" * (len(data) % 2)


def webp_lossless_chunk(image: Image.Image) -> bytes:
    still = encode_webp_lossless(image)
    offset = 12
    while still[offset : offset + 4] != b"VP8L":
        offset += 8 + (struct.unpack_from("<I", still, offset + 4)[0] + 1) // 2 * 2
    size = struct.unpack_from("<I", still, offset + 4)[0]
    return webp_chunk(b"VP8L", still[offset + 8 : offset + 8 + size])


def blended_animation(frames: Sequence[Image.Image]) -> bytes:
    width, height = frames[0].size
    canvas = struct.pack("<I", width - 1)[:3] + struct.pack("<I", height - 1)[:3]
    blend_and_keep = 0
    anmf = b"".join(
        webp_chunk(
            b"ANMF",
            bytes(6)
            + canvas
            + struct.pack("<I", 100)[:3]
            + bytes([blend_and_keep])
            + webp_lossless_chunk(frame),
        )
        for frame in frames
    )
    body = (
        b"WEBP"
        + webp_chunk(b"VP8X", bytes([0x12, 0, 0, 0]) + canvas)
        + webp_chunk(b"ANIM", bytes([30, 200, 10, 255]) + struct.pack("<H", 0))
        + anmf
    )
    return b"RIFF" + struct.pack("<I", len(body)) + body


def wide_row(*samples: int) -> bytes:
    return b"".join(struct.pack(">H", sample) for sample in samples)


def decoded_json(data: bytes) -> Entry:
    try:
        with warnings.catch_warnings():
            warnings.simplefilter("ignore", Image.DecompressionBombWarning)
            opened = Image.open(io.BytesIO(data))
            image_format = opened.format
            gray = opened.convert("L")
            rgb = Image.open(io.BytesIO(data)).convert("RGB")
    except Exception as error:  # noqa: BLE001
        return {"error": type(error).__name__}
    entry: Entry = {"format": image_format, "width": rgb.width, "height": rgb.height}
    if rgb.width * rgb.height <= 8:
        entry |= {"gray": list(gray.tobytes()), "rgb": list(rgb.tobytes())}
    else:
        entry |= {
            "gray_sha256": hashlib.sha256(gray.tobytes()).hexdigest(),
            "rgb_sha256": hashlib.sha256(rgb.tobytes()).hexdigest(),
        }
    return entry


def build_decode_vectors(assets: AssetStore) -> Entry:
    pixel_limit = Image.MAX_IMAGE_PIXELS
    assert pixel_limit is not None
    wide = (1, 128, 255, 256, 32768, 65535)
    rng = np.random.default_rng(41)
    frames = [textured_rgb(seed, 60, 40) for seed in (42, 43)]
    clear_frames = [
        Image.fromarray(rng.integers(0, 256, size=(40, 60, 4), dtype=np.uint8), "RGBA")
        for _ in range(2)
    ]

    def encoded(image: Image.Image, image_format: str, **options: object) -> bytes:
        output = io.BytesIO()
        image.save(output, format=image_format, **options)
        return output.getvalue()

    clear = np.asarray(clear_frames[0]).copy()
    clear[:5, :, 3] = 0
    inputs: tuple[tuple[str, str, bytes], ...] = (
        (
            "gray-16-bit-clamps",
            "decode-gray16.png",
            raw_png((6, 1), 16, 0, [wide_row(*wide)]),
        ),
        (
            "gray-16-bit-transparent-clamps",
            "decode-gray16-trns.png",
            raw_png(
                (6, 1),
                16,
                0,
                [wide_row(*wide)],
                png_chunk(b"tRNS", struct.pack(">H", 128)),
            ),
        ),
        (
            "gray-alpha-16-bit-keeps-high-byte",
            "decode-la16.png",
            raw_png(
                (6, 1),
                16,
                4,
                [wide_row(*(part for v in wide for part in (v, 65535 - v)))],
            ),
        ),
        (
            "rgb-16-bit-keeps-high-byte",
            "decode-rgb16.png",
            raw_png(
                (6, 1),
                16,
                2,
                [wide_row(*(p for v in wide for p in (v, v ^ 0xFF, 65535 - v)))],
            ),
        ),
        (
            "rgb-16-bit-transparent-keeps-high-byte",
            "decode-rgb16-trns.png",
            raw_png(
                (6, 1),
                16,
                2,
                [wide_row(*(p for v in wide for p in (v, v ^ 0xFF, 65535 - v)))],
                png_chunk(b"tRNS", struct.pack(">HHH", 1, 254, 65534)),
            ),
        ),
        (
            "rgba-16-bit-keeps-high-byte",
            "decode-rgba16.png",
            raw_png(
                (6, 1),
                16,
                6,
                [wide_row(*(p for v in wide for p in (v, v ^ 0xFF, 65535 - v, v)))],
            ),
        ),
        *(
            (
                f"gray-{depth}-bit-scales",
                f"decode-gray{depth}.png",
                raw_png((8, 1), depth, 0, [bytes([0xB4, 0x69, 0x5A, 0xC3][:depth])]),
            )
            for depth in (1, 2, 4)
        ),
        ("webp-lossy", "decode-lossy.webp", encoded(frames[0], "WEBP", quality=80)),
        (
            "webp-lossy-alpha",
            "decode-lossy-alpha.webp",
            encoded(Image.fromarray(clear, "RGBA"), "WEBP", quality=80),
        ),
        (
            "webp-animated-first-frame",
            "decode-animated.webp",
            encoded(
                frames[0],
                "WEBP",
                save_all=True,
                append_images=frames[1:],
                lossless=True,
            ),
        ),
        (
            "webp-animated-alpha-first-frame",
            "decode-animated-alpha.webp",
            encoded(
                clear_frames[0],
                "WEBP",
                save_all=True,
                append_images=clear_frames[1:],
                lossless=True,
                background=(10, 200, 30, 255),
            ),
        ),
        (
            "webp-animated-blended-first-frame",
            "decode-animated-blended.webp",
            blended_animation(
                [
                    Image.new("RGBA", (4, 4), (200, 100, 50, 127)),
                    Image.new("RGBA", (4, 4), (20, 40, 60, 255)),
                ]
            ),
        ),
        (
            "png-animated-first-frame",
            "decode-animated.png",
            encoded(frames[0], "PNG", save_all=True, append_images=frames[1:]),
        ),
        (
            "png-animated-default-image",
            "decode-animated-default.png",
            encoded(
                frames[0],
                "PNG",
                save_all=True,
                append_images=frames[1:],
                default_image=True,
            ),
        ),
        ("not-an-image", "decode-not-an-image.bin", b"not-an-image"),
        (
            "truncated-pixels",
            "decode-truncated.png",
            optimize_png(frames[0])[:-40],
        ),
        ("zero-width-header", "decode-zero-width.png", raw_png((0, 4), 8, 0, [])),
        ("zero-height-header", "decode-zero-height.png", raw_png((4, 0), 8, 0, [])),
        (
            "at-pixel-limit",
            "decode-at-limit.png",
            raw_png((2 * pixel_limit, 1), 1, 0, []),
        ),
        (
            "past-pixel-limit",
            "decode-past-limit.png",
            raw_png((2 * pixel_limit + 1, 1), 1, 0, []),
        ),
        (
            "square-past-pixel-limit",
            "decode-square-past-limit.png",
            raw_png((13380, 13380), 8, 0, []),
        ),
        (
            "jpeg-ycc-420",
            "decode-ycc-420.jpg",
            encode_jpeg(frames[0].resize((120, 80)), quality=92, subsampling=2),
        ),
        (
            "jpeg-cmyk",
            "decode-cmyk.jpg",
            encoded(
                Image.fromarray(
                    rng.integers(0, 256, size=(16, 16, 4), dtype=np.uint8), "CMYK"
                ),
                "JPEG",
                quality=95,
            ),
        ),
    )
    return {
        "max_image_pixels": pixel_limit,
        "cases": [
            {"name": name, "input": assets.put(asset, data), **decoded_json(data)}
            for name, asset, data in inputs
        ],
    }


def rendered(data: Entry) -> str:
    return json.dumps(data, indent=1) + "\n"


def build_all() -> tuple[dict[str, str], dict[str, bytes]]:
    assets = AssetStore()
    builders: tuple[tuple[str, Callable[[AssetStore], Entry]], ...] = (
        ("decode.json", build_decode_vectors),
        ("scale-view.json", build_scale_view_vectors),
        ("look.json", build_look_vectors),
        ("match.json", build_match_vectors),
        ("change.json", build_change_vectors),
        ("loose-match.json", build_loose_match_vectors),
        ("round-part.json", build_round_part_vectors),
    )
    json_files = {name: rendered(builder(assets)) for name, builder in builders}
    return json_files, assets.files


def recorded() -> Iterator[tuple[Path, bytes]]:
    json_files, asset_files = build_all()
    for name, content in sorted(json_files.items()):
        yield FIXTURES / name, content.encode("utf-8")
    for name, content in sorted(asset_files.items()):
        yield INPUTS / name, content


def _assert_json_matches(
    case: unittest.TestCase,
    produced: object,
    recorded_value: object,
    tolerances: dict[str, float] | None,
    path: str,
    key: str | None = None,
) -> None:
    case.assertIs(type(produced), type(recorded_value), f"{path}: {REWRITE}")
    if isinstance(produced, dict) and isinstance(recorded_value, dict):
        case.assertEqual(
            list(produced.keys()), list(recorded_value.keys()), f"{path}: {REWRITE}"
        )
        for child_key in produced:
            child_tolerances = (
                None if child_key in {"shown", "tolerances"} else tolerances
            )
            _assert_json_matches(
                case,
                produced[child_key],
                recorded_value[child_key],
                child_tolerances,
                f"{path}.{child_key}",
                child_key,
            )
    elif isinstance(produced, list) and isinstance(recorded_value, list):
        case.assertEqual(len(produced), len(recorded_value), f"{path}: {REWRITE}")
        for index, (left, right) in enumerate(
            zip(produced, recorded_value, strict=True)
        ):
            _assert_json_matches(case, left, right, tolerances, f"{path}[{index}]", key)
    elif isinstance(produced, float) and isinstance(recorded_value, float):
        if tolerances is not None:
            tolerance = tolerances.get(key, 1e-12) if key is not None else 1e-12
            case.assertLessEqual(
                abs(produced - recorded_value),
                tolerance,
                f"{path}: {produced!r} != {recorded_value!r} within {tolerance}; {REWRITE}",
            )
        else:
            case.assertEqual(produced, recorded_value, f"{path}: {REWRITE}")
    else:
        case.assertEqual(produced, recorded_value, f"{path}: {REWRITE}")


def _assert_asset_matches(
    case: unittest.TestCase, name: str, produced: bytes, recorded_bytes: bytes
) -> None:
    if produced == recorded_bytes:
        return
    if name.endswith(".png") and not name.startswith("decode-"):
        with (
            Image.open(io.BytesIO(produced)) as left,
            Image.open(io.BytesIO(recorded_bytes)) as right,
        ):
            case.assertEqual(left.mode, right.mode, f"{name}: {REWRITE}")
            case.assertEqual(left.size, right.size, f"{name}: {REWRITE}")
            case.assertEqual(left.tobytes(), right.tobytes(), f"{name}: {REWRITE}")
            return
    case.assertEqual(produced, recorded_bytes, REWRITE)


class ImageVectorTests(unittest.TestCase):
    def test_the_recorded_image_vectors_are_what_python_produces(self) -> None:
        expected_paths: set[Path] = set()
        if os.environ.get(WRITE_VARIABLE) == "1":
            FIXTURES.mkdir(parents=True, exist_ok=True)
            INPUTS.mkdir(parents=True, exist_ok=True)
        for path, content in recorded():
            expected_paths.add(path)
            if os.environ.get(WRITE_VARIABLE) == "1":
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(content)
            rel = str(path.relative_to(FIXTURES))
            with self.subTest(path=rel):
                self.assertTrue(path.is_file(), f"missing {path}; {REWRITE}")
                disk = path.read_bytes()
                if path.suffix == ".json":
                    produced_json = json.loads(content)
                    recorded_json = json.loads(disk)
                    tolerances = recorded_json.get("tolerances")
                    if isinstance(tolerances, dict):
                        self.assertEqual(
                            produced_json.get("tolerances"),
                            tolerances,
                            f"{rel}.tolerances: {REWRITE}",
                        )
                        _assert_json_matches(
                            self,
                            produced_json,
                            recorded_json,
                            {str(k): float(v) for k, v in tolerances.items()},
                            rel,
                        )
                    else:
                        self.assertEqual(content, disk, REWRITE)
                else:
                    _assert_asset_matches(self, path.name, content, disk)
        if os.environ.get(WRITE_VARIABLE) == "1":
            for existing in list(FIXTURES.rglob("*")):
                if existing.is_file() and existing not in expected_paths:
                    existing.unlink()
        actual_paths = {p for p in FIXTURES.rglob("*") if p.is_file()}
        self.assertEqual(expected_paths, actual_paths, REWRITE)


if __name__ == "__main__":
    unittest.main()
