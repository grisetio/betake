from __future__ import annotations

import copy
import dataclasses
import json
import os
import tempfile
import unittest
import zoneinfo
from collections.abc import Iterator
from pathlib import Path
from typing import Any

from betake.machine_identity import (
    MACHINE_IDENTITY_VERSION,
    Area,
    Graphics,
    MachineIdentity,
    MachineIdentityError,
    Size,
    encoded_identity,
    identity_path,
    load_machine_identity,
)
from betake.machine_measure import MeasuredDisplay, MeasuredMachine
from betake.machine_setup import MachineSetup, SetupReport, setup_text
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY, synthetic_capture

FIXTURES = Path(__file__).resolve().parents[1] / "fixtures" / "machine"
IDENTITY_PATH = FIXTURES / "identity.json"
SETUP_PATH = FIXTURES / "setup.json"
ZONE_DIRECTORY = FIXTURES / "zoneinfo"
WRITE_VARIABLE = "BETAKE_WRITE_MACHINE_VECTORS"
ROOT = "{root}"
NOWHERE = "/nowhere"

BASE: dict[str, Any] = json.loads(encoded_identity(SYNTHETIC_IDENTITY))
NON_ASCII = dataclasses.replace(
    SYNTHETIC_IDENTITY,
    graphics=Graphics('Größe "quoted" \\ back/slash', "Renderer – 日本語"),
    fonts=("Noto Sans CJK 日本語", "Ærial ö", "Emoji \U0001f600", "Tilde ~"),
)
LONE_SURROGATES = dataclasses.replace(
    SYNTHETIC_IDENTITY,
    graphics=Graphics("Vendor \ud800", "Renderer \udfff \U0001f600"),
    fonts=("Lone \ue000", "Lone \U0001f600", "Lone \udc00\ud800", "Lone \ud800"),
)


def compact(**changes: object) -> bytes:
    return json.dumps({**BASE, **changes}).encode()


def without(key: str) -> bytes:
    return json.dumps(
        {name: value for name, value in BASE.items() if name != key}
    ).encode()


def nested(key: str, **changes: object) -> bytes:
    return compact(**{key: {**BASE[key], **changes}})


WRITTEN_BY_PYTHON: tuple[tuple[str, bytes], ...] = (
    ("written-by-python", encoded_identity(SYNTHETIC_IDENTITY)),
    ("written-by-python-non-ascii", encoded_identity(NON_ASCII)),
    ("written-by-python-lone-surrogates", encoded_identity(LONE_SURROGATES)),
    (
        "written-by-python-without-graphics-or-fonts",
        encoded_identity(
            dataclasses.replace(SYNTHETIC_IDENTITY, graphics=None, fonts=())
        ),
    ),
)

STORED: tuple[tuple[str, bytes], ...] = (
    *WRITTEN_BY_PYTHON,
    ("compact-with-unsorted-fonts", compact(fonts=["Zeta", "Alpha", "été"])),
    (
        "fractional-pixel-ratio-and-colour-depth",
        compact(pixel_ratio=2.0, colour_depth=30.0),
    ),
    ("fractional-version", compact(version=float(MACHINE_IDENTITY_VERSION))),
    ("repeated-key-keeps-the-last", compact()[:-1] + b', "logical_cores": 12}'),
    ("another-version", compact(version=MACHINE_IDENTITY_VERSION - 1)),
    ("version-as-text", compact(version=str(MACHINE_IDENTITY_VERSION))),
    ("no-version", without("version")),
    ("another-field", compact(userAgent="SYNTHETIC")),
    ("missing-field", without("hdr")),
    ("not-an-object", b"[]"),
    ("not-json", b"{"),
    ("not-utf-8", b'{"version": "\xff"}'),
    ("empty-file", b""),
    ("screen-is-a-list", compact(screen=[1440, 900])),
    ("screen-with-another-key", nested("screen", depth=1)),
    ("screen-without-height", compact(screen={"width": 1440})),
    ("fractional-screen-width", nested("screen", width=1440.0)),
    ("screen-width-as-a-truth-value", nested("screen", width=True)),
    ("screen-height-of-zero", nested("screen", height=0)),
    ("screen-wider-than-any-display", nested("screen", width=16384)),
    ("available-is-null", compact(available=None)),
    ("available-left-below-zero", nested("available", left=-1)),
    ("available-outside-the-screen", nested("available", height=900)),
    ("pixel-ratio-of-three", compact(pixel_ratio=3)),
    ("pixel-ratio-between-whole-numbers", compact(pixel_ratio=1.5)),
    ("pixel-ratio-as-a-truth-value", compact(pixel_ratio=True)),
    ("pixel-ratio-as-text", compact(pixel_ratio="2")),
    ("pixel-ratio-as-a-list", compact(pixel_ratio=[2])),
    ("colour-depth-of-48", compact(colour_depth=48)),
    ("colour-depth-as-an-object", compact(colour_depth={})),
    ("hdr-at-the-standard-depth", compact(colour_depth=24)),
    ("standard-depth-without-hdr", compact(colour_depth=24, hdr=False)),
    ("hdr-as-a-number", compact(hdr=1)),
    ("refresh-rate-too-low", compact(refresh_rate=23)),
    ("refresh-rate-too-high", compact(refresh_rate=501)),
    ("fractional-refresh-rate", compact(refresh_rate=59.94)),
    ("no-logical-cores", compact(logical_cores=0)),
    ("too-many-logical-cores", compact(logical_cores=257)),
    ("logical-cores-beyond-64-bits", compact(logical_cores=10**30)),
    ("graphics-is-a-list", compact(graphics=["a", "b"])),
    ("graphics-with-another-key", nested("graphics", version="1")),
    ("graphics-vendor-is-empty", nested("graphics", vendor="")),
    ("graphics-vendor-is-a-number", nested("graphics", vendor=7)),
    ("graphics-renderer-with-a-line-break", nested("graphics", renderer="a\nb")),
    ("graphics-renderer-too-long", nested("graphics", renderer="r" * 257)),
    ("graphics-renderer-at-the-limit", nested("graphics", renderer="é" * 256)),
    ("fonts-is-text", compact(fonts="Synthetic Sans")),
    ("fonts-hold-a-number", compact(fonts=["Synthetic Sans", 7])),
    ("fonts-repeat", compact(fonts=["Synthetic Sans", "Synthetic Sans"])),
    ("font-with-a-quote", compact(fonts=['Synthetic "Sans"'])),
    ("font-name-is-empty", compact(fonts=[""])),
    ("font-name-too-long", compact(fonts=["f" * 65])),
    ("font-name-at-the-limit", compact(fonts=["\U0001f600" * 64])),
    ("font-name-of-lone-surrogates-at-the-limit", compact(fonts=["\ud800" * 64])),
    ("escaped-surrogate-pair-joins", compact(fonts=["\ud83d\ude00"])),
    ("escaped-null-before-surrogate-digits", compact(fonts=["\x00d800"])),
    ("graphics-vendor-with-an-escaped-null", nested("graphics", vendor="\x00\x00")),
    ("time-zone-is-a-lone-surrogate", compact(time_zone="\ud800")),
    ("language-is-a-lone-surrogate", compact(languages=["\ud800"])),
    ("too-many-fonts", compact(fonts=[f"Font {number}" for number in range(4097)])),
    ("languages-is-an-object", compact(languages={})),
    ("no-languages", compact(languages=[])),
    ("languages-repeat-in-another-case", compact(languages=["en-NZ", "EN-nz"])),
    ("language-is-not-a-tag", compact(languages=["en_NZ"])),
    ("language-with-a-trailing-line-break", compact(languages=["en\n"])),
    ("too-many-languages", compact(languages=[f"en-{number}" for number in range(17)])),
    ("unknown-time-zone", compact(time_zone="Synthetic/Nowhere")),
    ("time-zone-is-a-number", compact(time_zone=1)),
    ("time-zone-is-null", compact(time_zone=None)),
    ("time-zone-is-a-list", compact(time_zone=["UTC"])),
    ("two-faults-name-the-first-checked", compact(pixel_ratio=3, languages=[])),
)

UNSAFE: tuple[tuple[str, int, int], ...] = (
    ("file-others-can-read", 0o644, 0o700),
    ("directory-others-can-enter", 0o600, 0o755),
)

ZONES: tuple[str, ...] = (
    "UTC",
    "GMT",
    "Etc/GMT+5",
    "EST5EDT",
    "Europe/Paris",
    "Europe/Kyiv",
    "Europe/Kiev",
    "Pacific/Chatham",
    "America/Argentina/Buenos_Aires",
    "America/Ciudad_Juarez",
    "Asia/Calcutta",
    "US/Pacific",
    "Synthetic/Nowhere",
    "",
    "Europe",
    "Europe/",
    "/Europe/Paris",
    "../Europe/Paris",
    "Europe/../Europe/Paris",
    "Europe/Paris ",
    "UTC+1",
    "Etc/Unknown",
    "Etc/UTC",
    "Zulu",
    "zone.tab",
    "tzdata.zi",
    "right/UTC",
    "right/Europe/Paris",
    "posix/Europe/Paris",
    "right/right/UTC",
    "posix/right/UTC",
    "right/Synthetic/Nowhere",
    "right/",
)


def edit(*path: str, value: object) -> dict[str, Any]:
    return {"path": list(path), "value": value}


def remove(*path: str) -> dict[str, Any]:
    return {"path": list(path), "remove": True}


CAPTURES: tuple[tuple[str, tuple[dict[str, Any], ...]], ...] = (
    ("taken-by-a-person", ()),
    (
        "unknown-fields-are-ignored",
        (
            edit("device", "screen", "SYNTHETIC-EXTRA", value="SYNTHETIC-EXTRA-VALUE"),
            edit("device", "SYNTHETIC-EXTRA", value={"value": "SYNTHETIC-EXTRA-VALUE"}),
            edit("SYNTHETIC-EXTRA", value="SYNTHETIC-EXTRA-VALUE"),
        ),
    ),
    ("without-webgl", (edit("device", "webgl", value={"error": "SYNTHETIC-ERROR"}),)),
    (
        "whole-pixel-ratio-as-a-fraction",
        (edit("device", "window", "devicePixelRatio", value=2.0),),
    ),
    (
        "frames-rounding-to-an-even-rate",
        (
            edit(
                "device",
                "frames",
                value={"medianMs": 16.0, "p10Ms": 15.9, "p90Ms": 16.1},
            ),
        ),
    ),
    ("another-schema", (edit("schema", value=2),)),
    ("taken-by-an-agent", (edit("config", "mode", value="agent"),)),
    ("without-config", (remove("config"),)),
    ("without-device", (remove("device"),)),
    ("without-media", (remove("device", "media"),)),
    ("zoomed-page", (edit("device", "window", "devicePixelRatio", value=2.4),)),
    (
        "hdr-at-the-standard-depth",
        (
            edit("device", "screen", "colorDepth", value=24),
            edit("device", "screen", "pixelDepth", value=24),
        ),
    ),
    ("disagreeing-depths", (edit("device", "screen", "pixelDepth", value=24),)),
    ("hdr-not-stated", (remove("device", "media", "(video-dynamic-range: high)"),)),
    (
        "sleeping-display",
        (
            edit(
                "device",
                "frames",
                value={"medianMs": 130.0, "p10Ms": 129.5, "p90Ms": 130.5},
            ),
        ),
    ),
    (
        "uneven-frames",
        (
            edit(
                "device",
                "frames",
                value={"medianMs": 10.0, "p10Ms": 8.3, "p90Ms": 16.7},
            ),
        ),
    ),
    ("without-frame-spread", (remove("device", "frames", "p90Ms"),)),
    ("frame-interval-of-zero", (edit("device", "frames", "medianMs", value=0),)),
    (
        "available-outside-the-screen",
        (edit("device", "screen", "availHeight", value=900),),
    ),
    (
        "unknown-time-zone",
        (edit("device", "intl", "timeZone", value="Synthetic/Nowhere"),),
    ),
    (
        "repeated-languages",
        (edit("device", "navigator", "languages", value=["en-NZ", "EN-nz"]),),
    ),
    ("fonts-not-listed", (remove("device", "fonts"),)),
    ("fractional-screen-width", (edit("device", "screen", "width", value=1440.5),)),
)


def edited(edits: tuple[dict[str, Any], ...]) -> dict[str, Any]:
    record = synthetic_capture()
    for change in edits:
        *parents, last = change["path"]
        container = record
        for key in parents:
            container = container[key]
        if change.get("remove"):
            del container[last]
        else:
            container[last] = copy.deepcopy(change["value"])
    return record


def read_back(
    content: bytes, file_mode: int = 0o600, directory_mode: int = 0o700
) -> dict[str, str]:
    with tempfile.TemporaryDirectory() as scratch:
        path = identity_path(Path(scratch))
        path.parent.mkdir()
        path.write_bytes(content)
        path.chmod(file_mode)
        path.parent.chmod(directory_mode)
        try:
            return {"encoded": encoded_identity(load_machine_identity(path)).decode()}
        except MachineIdentityError as error:
            return {"error": str(error)}


def captured(edits: tuple[dict[str, Any], ...]) -> dict[str, str]:
    try:
        return {
            "encoded": encoded_identity(
                MachineIdentity.from_capture(edited(edits))
            ).decode()
        }
    except MachineIdentityError as error:
        return {"error": str(error)}


def zone_known(name: str) -> bool:
    try:
        dataclasses.replace(SYNTHETIC_IDENTITY, time_zone=name)
    except MachineIdentityError:
        return False
    return True


def file_record(content: bytes) -> dict[str, str]:
    try:
        return {"file": content.decode()}
    except UnicodeDecodeError:
        return {"file_hex": content.hex()}


def identity_vectors() -> dict[str, object]:
    return {
        "version": MACHINE_IDENTITY_VERSION,
        "stored": [
            {"name": name, **file_record(content), "outcome": read_back(content)}
            for name, content in STORED
        ],
        "unsafe": [
            {
                "name": name,
                "file_mode": f"{file_mode:04o}",
                "directory_mode": f"{directory_mode:04o}",
                "outcome": read_back(
                    WRITTEN_BY_PYTHON[0][1], file_mode, directory_mode
                ),
            }
            for name, file_mode, directory_mode in UNSAFE
        ],
        "capture": synthetic_capture(),
        "captures": [
            {"name": name, "edits": list(edits), "outcome": captured(edits)}
            for name, edits in CAPTURES
        ],
        "zones": [{"name": name, "known": zone_known(name)} for name in ZONES],
    }


SERVER: dict[str, Any] = {
    "display": None,
    "fonts": ["Noto Serif", "DejaVu Sans"],
    "logical_cores": 4,
    "time_zone": "UTC",
    "languages": ["en-US"],
}
LAPTOP_DISPLAY: dict[str, Any] = {
    "screen": {"width": 1512, "height": 982},
    "available": {"left": 0, "top": 32, "width": 1512, "height": 950},
    "pixel_ratio": 2,
    "colour_depth": 30,
    "hdr": True,
    "refresh_rate": 120,
}
MESA = {"vendor": "Mesa", "renderer": "llvmpipe"}
APPLE = {"vendor": "Apple", "renderer": "Apple M2"}
MANY_FONTS = [f"Added {number:02}" for number in range(12)]
IDENTITY_FILE = "data/profile/machine-identity.json"


def launch(repository: str | None = None) -> dict[str, object]:
    return {"do": "launch", "repository": repository}


def measure(**changes: object) -> dict[str, object]:
    return {"do": "measure", "machine": {**SERVER, **changes}}


def step(do: str, **arguments: object) -> dict[str, object]:
    return {"do": do, **arguments}


SCENARIOS: tuple[tuple[str, tuple[dict[str, object], ...]], ...] = (
    (
        "first-launch-sets-up-the-identity",
        (
            measure(),
            launch(),
            step("pending"),
            step("apply"),
            step("take_reports"),
            step("take_reports"),
        ),
    ),
    (
        "unchanged-machine-keeps-the-file",
        (
            measure(),
            launch(),
            step("apply"),
            measure(fonts=list(reversed(SERVER["fonts"]))),
            launch(),
            step("apply"),
            step("take_reports"),
        ),
    ),
    (
        "changed-machine-lists-the-changes",
        (
            measure(),
            launch(),
            step("apply"),
            measure(time_zone="Europe/Paris", fonts=[*SERVER["fonts"], "Inter"]),
            launch(),
            step("pending"),
            step("apply"),
            step("take_reports"),
        ),
    ),
    (
        "many-fonts-come-and-go",
        (
            measure(),
            launch(),
            step("apply"),
            measure(
                fonts=["Noto Serif", *MANY_FONTS],
                languages=["fr-FR", "en-US"],
                logical_cores=8,
            ),
            launch(),
            step("apply"),
        ),
    ),
    (
        "renderer-joins-the-set-up-then-counts-as-a-change",
        (
            measure(),
            launch(),
            step("observe_graphics", graphics=MESA),
            step("apply"),
            step("observe_graphics", graphics=MESA),
            step("observe_graphics", graphics=MESA),
            step("take_reports"),
            launch(),
            step("apply"),
            step("current"),
            step("observe_graphics", graphics=APPLE),
            step("take_reports"),
            step("observe_graphics", graphics=None),
            step("take_reports"),
        ),
    ),
    (
        "renderer-after-the-reports-were-taken",
        (
            measure(),
            launch(),
            step("current"),
            step("take_reports"),
            step("observe_graphics", graphics=MESA),
            step("take_reports"),
        ),
    ),
    (
        "connected-display-replaces-the-built-in-one",
        (
            measure(),
            launch(),
            step("apply"),
            measure(display=LAPTOP_DISPLAY),
            launch(),
            step("apply"),
            measure(),
            launch(),
            step("apply"),
        ),
    ),
    (
        "unusable-stored-identity",
        (
            measure(),
            launch(),
            step("apply"),
            step("write", path=IDENTITY_FILE, text="{}"),
            launch(),
            step("pending"),
            step("apply"),
            step("current"),
        ),
    ),
    (
        "stored-identity-others-can-read",
        (
            measure(),
            launch(),
            step("apply"),
            step("chmod", path=IDENTITY_FILE, mode="0644"),
            launch(),
            step("apply"),
        ),
    ),
    (
        "data-directory-inside-the-repository",
        (measure(), launch("data"), step("pending"), step("apply"), step("current")),
    ),
    (
        "repository-beside-the-data-directory",
        (measure(), launch("data-elsewhere"), step("apply")),
    ),
    (
        "data-directory-is-a-file",
        (measure(), step("write", path="data", text=""), launch(), step("apply")),
    ),
    (
        "measured-time-zone-is-unknown",
        (measure(time_zone="Synthetic/Nowhere"), launch(), step("apply")),
    ),
    (
        "measured-time-zone-counts-leap-seconds",
        (measure(time_zone="right/UTC"), launch(), step("apply")),
    ),
    (
        "stored-fractions-show-in-a-change",
        (
            step(
                "write",
                path=IDENTITY_FILE,
                text=json.dumps({**BASE, "pixel_ratio": 2.0, "colour_depth": 30.0}),
            ),
            step("chmod", path=IDENTITY_FILE, mode="0600"),
            step("chmod", path="data/profile", mode="0700"),
            measure(),
            launch(),
            step("apply"),
        ),
    ),
)


def machine(spec: dict[str, Any]) -> MeasuredMachine:
    display = spec["display"]
    return MeasuredMachine(
        display=None
        if display is None
        else MeasuredDisplay(
            screen=Size(**display["screen"]),
            available=Area(**display["available"]),
            pixel_ratio=display["pixel_ratio"],
            colour_depth=display["colour_depth"],
            hdr=display["hdr"],
            refresh_rate=display["refresh_rate"],
        ),
        fonts=tuple(spec["fonts"]),
        logical_cores=spec["logical_cores"],
        time_zone=spec["time_zone"],
        languages=tuple(spec["languages"]),
    )


def encoded(identity: MachineIdentity | None) -> str | None:
    return None if identity is None else encoded_identity(identity).decode()


def reported(report: SetupReport) -> dict[str, object]:
    return {
        "previous": encoded(report.previous),
        "identity": encoded(report.identity),
        "built_in_display": report.built_in_display,
        "set_up": report.set_up,
        "changes": [
            {"field": change.field.value, "old": change.old, "new": change.new}
            for change in report.changes
        ],
        "notice": report.notice,
        "text_applied": setup_text(report, applied=True),
        "text_pending": setup_text(report, applied=False),
    }


class Scenario:
    def __init__(self, root: Path) -> None:
        self.root = root
        self.machine = SERVER
        self.setup: MachineSetup | None = None

    def launch(self, repository: str | None) -> None:
        self.setup = MachineSetup(
            self.root / "data",
            measure=lambda: machine(self.machine),
            repository=Path(NOWHERE) if repository is None else self.root / repository,
        )

    def result(self, action: dict[str, Any]) -> object:
        do = action["do"]
        if do == "measure":
            self.machine = action["machine"]
        elif do == "launch":
            self.launch(action["repository"])
        elif do == "write":
            path = self.root / action["path"]
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(action["text"], encoding="utf-8")
        elif do == "chmod":
            (self.root / action["path"]).chmod(int(action["mode"], 8))
        else:
            assert self.setup is not None
            if do == "pending":
                return {"report": reported(self.setup.pending())}
            if do == "apply":
                return {"report": reported(self.setup.apply())}
            if do == "current":
                return {"identity": encoded(self.setup.current())}
            if do == "take_reports":
                return {
                    "reports": [
                        reported(report) for report in self.setup.take_reports()
                    ]
                }
            graphics = action["graphics"]
            self.setup.observe_graphics(
                None if graphics is None else Graphics(**graphics)
            )
        return "done"

    def stored(self) -> tuple[str | None, int | None]:
        path = identity_path(self.root / "data")
        try:
            return path.read_text(encoding="utf-8"), path.stat().st_ino
        except OSError:
            return None, None


def played(steps: tuple[dict[str, object], ...]) -> Iterator[dict[str, object]]:
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch).resolve() / "root"
        root.mkdir()
        scenario = Scenario(root)
        for action in steps:
            _, before = scenario.stored()
            try:
                result = scenario.result(action)
            except MachineIdentityError as error:
                result = {"error": str(error).replace(str(root), ROOT)}
            stored, after = scenario.stored()
            yield {
                **action,
                "result": result,
                "stored": stored,
                "replaced": before != after,
            }


def setup_vectors() -> dict[str, object]:
    return {
        "root": ROOT,
        "scenarios": [
            {"name": name, "steps": list(played(steps))} for name, steps in SCENARIOS
        ],
    }


def rendered(vectors: dict[str, object]) -> str:
    return json.dumps(vectors, indent=1) + "\n"


def errors(value: object) -> Iterator[str]:
    if isinstance(value, dict):
        for key, item in value.items():
            if key == "error" and isinstance(item, str):
                yield item
            elif key != "edits":
                yield from errors(item)
    elif isinstance(value, list):
        for item in value:
            yield from errors(item)


def use_zones(tzpath: list[str] | None) -> None:
    zoneinfo.reset_tzpath(tzpath)
    zoneinfo.ZoneInfo.clear_cache()


class MachineVectorTests(unittest.TestCase):
    def setUp(self) -> None:
        use_zones([str(ZONE_DIRECTORY)])
        self.addCleanup(use_zones, None)

    def test_the_recorded_vectors_are_what_the_python_modules_do(self) -> None:
        for path, vectors in (
            (IDENTITY_PATH, identity_vectors()),
            (SETUP_PATH, setup_vectors()),
        ):
            with self.subTest(path=path.name):
                if os.environ.get(WRITE_VARIABLE) == "1":
                    path.parent.mkdir(exist_ok=True)
                    path.write_text(rendered(vectors), encoding="utf-8")
                self.assertEqual(
                    rendered(vectors),
                    path.read_text(encoding="utf-8"),
                    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run "
                    "python -m unittest tests.test_machine_vectors",
                )

    def test_names_are_unique(self) -> None:
        for names in (
            [name for name, _ in STORED],
            [name for name, _ in CAPTURES],
            [name for name, _ in SCENARIOS],
        ):
            self.assertEqual(len(names), len(set(names)))

    def test_what_python_wrote_reads_back_as_the_same_bytes(self) -> None:
        for name, content in WRITTEN_BY_PYTHON:
            with self.subTest(name=name):
                self.assertEqual({"encoded": content.decode()}, read_back(content))

    def test_every_refusal_is_covered(self) -> None:
        identity = {text.split(" at ")[0] for text in errors(identity_vectors())}
        setup = {text.split(ROOT)[0].split(":")[0] for text in errors(setup_vectors())}
        self.assertEqual(
            {
                "the stored identity cannot be read safely",
                "the stored identity is malformed",
                "the stored identity has another version",
                "the stored identity has other fields",
                "the screen width is not a whole number a display presents",
                "the screen height is not a whole number a display presents",
                "the available screen left is not a whole number a display presents",
                "the refresh rate is not a whole number a display presents",
                "the logical core count is not a whole number a display presents",
                "the available screen lies outside the screen",
                (
                    "the pixel ratio is not one betake presents; the capture may have"
                    " been taken with the page zoomed"
                ),
                "the colour depth is not one a display presents",
                "HDR needs a colour depth above 24, and both come from one display",
                "the graphics renderer is not plain text",
                "the fonts are not a list of names",
                "the fonts are not distinct font names",
                "the languages are not a list of names",
                "the languages are not distinct language tags",
                "the time zone is not a known zone",
                "the file is not a capture record",
                "the capture was not taken by a person in their own browser",
                "the capture has no device values",
                "the capture has no media values",
                "the colour depth and pixel depth disagree",
                "the capture does not say whether HDR is on",
                "the capture has no frame intervals",
                (
                    "the frames were too uneven to name a refresh rate; capture again"
                    " with the display awake and the computer idle"
                ),
            },
            identity,
        )
        self.assertEqual(
            {
                "the identity stored at ",
                (
                    "the data directory lies inside the betake repository, so the"
                    " identity could enter version control; set BETAKE_DATA_DIR"
                    " elsewhere, then run betake machine identity"
                ),
                "the identity cannot be stored safely at ",
                "the time zone is not a known zone",
            },
            setup,
        )


if __name__ == "__main__":
    unittest.main()
