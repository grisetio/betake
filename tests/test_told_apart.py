from __future__ import annotations

import json
import tempfile
import unittest
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import cast

from betake.broker import Broker
from betake.driver import (
    DriverBox,
    DriverElementMatch,
    DriverGeometry,
    DriverPlacement,
    DriverPoint,
)
from betake.told_apart import clip_words, page_look_scale, tell_apart
from tests.broker_client import (
    run_cli,
)
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
)


def placed(x: float, y: float, width: float, height: float) -> DriverPlacement:
    return DriverPlacement(
        DriverBox(x, y + 500, width, height), DriverPoint(x, y), DriverPoint(0, 0)
    )


class RowDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.rows: dict[object, str | None] = {}
        self.placements: dict[object, DriverPlacement] = {}
        self.viewport = DriverPoint(1280, 720)
        self.row_calls: list[int] = []

    async def row_texts(
        self, tab_id: str, targets: Sequence[object]
    ) -> tuple[str | None, ...]:
        self.row_calls.append(len(targets))
        return tuple(self.rows.get(target) for target in targets)

    async def geometry(
        self, tab_id: str, targets: Sequence[object], *, shown: bool = False
    ) -> DriverGeometry:
        return DriverGeometry(
            DriverPoint(0, 500),
            tuple(self.placements.get(target) for target in targets),
            self.viewport,
        )


def rows(*names: str) -> tuple[list[dict[str, object]], dict[str, object]]:
    matches: list[dict[str, object]] = [
        {"ref": f"@e{index}", "role": "button", "name": name}
        for index, name in enumerate(names, start=1)
    ]
    return matches, {str(row["ref"]): object() for row in matches}


class TellApartTests(unittest.IsolatedAsyncioTestCase):
    async def test_repeated_lines_take_their_row_text(self) -> None:
        driver = RowDriver()
        matches, refs = rows("Edit", "Edit", "Add")
        driver.rows = {refs["@e1"]: "Designer  at\nAcme", refs["@e2"]: "Engineer"}

        told = await tell_apart(driver, "tab-1", matches, refs, None)

        self.assertEqual(
            [
                {**matches[0], "within": "Designer at Acme"},
                {**matches[1], "within": "Engineer"},
                matches[2],
            ],
            list(told),
        )
        self.assertEqual([2], driver.row_calls)

    async def test_missing_or_shared_row_text_falls_back_to_a_look_box(self) -> None:
        driver = RowDriver()
        matches, refs = rows("Bar", "Bar", "Bar", "Bar")
        driver.rows = {refs["@e1"]: "Tile", refs["@e2"]: "Tile", refs["@e4"]: "Own"}
        driver.placements = {
            refs["@e1"]: placed(10, 20, 30, 40),
            refs["@e2"]: placed(110, 20, 30, 40),
            refs["@e3"]: placed(211, 21, 31, 41),
        }

        told = await tell_apart(driver, "tab-1", matches, refs, 2.0)

        self.assertEqual(
            [[5, 10, 15, 20], [55, 10, 15, 20], [106, 10, 16, 20], None],
            [row.get("box") for row in told],
        )
        self.assertEqual("Own", told[3]["within"])

    async def test_boxes_follow_a_zoomed_regions_origin(self) -> None:
        driver = RowDriver()
        matches, refs = rows("Bar", "Bar")
        driver.placements = {
            refs["@e1"]: placed(110, 70, 30, 40),
            refs["@e2"]: placed(150, 70, 30, 40),
        }

        told = await tell_apart(
            driver, "tab-1", matches, refs, 0.5, DriverPoint(100, 60)
        )

        self.assertEqual(
            [[20, 20, 60, 80], [100, 20, 60, 80]], [row.get("box") for row in told]
        )

    async def test_lines_that_already_differ_are_left_alone(self) -> None:
        driver = RowDriver()
        matches = [
            {"ref": "@e1", "role": "link", "name": "Docs", "url": "https://a.test/1"},
            {"ref": "@e2", "role": "link", "name": "Docs", "url": "https://a.test/2"},
            {"ref": "@e3", "role": "link", "name": "Home"},
        ]

        told = await tell_apart(
            driver,
            "tab-1",
            matches,
            {str(row["ref"]): object() for row in matches},
            None,
        )

        self.assertEqual(matches, list(told))
        self.assertEqual([], driver.row_calls)

    async def test_a_driver_without_row_texts_or_geometry_leaves_lines_unchanged(
        self,
    ) -> None:
        matches, refs = rows("Edit", "Edit")

        told = await tell_apart(FakeDriver(), "tab-1", matches, refs, None)

        self.assertEqual(matches, list(told))

    def test_row_text_is_clipped_at_a_word(self) -> None:
        self.assertEqual("Short", clip_words(" Short "))
        self.assertEqual(
            "Tidewater coastal resilience app for…",
            clip_words("Tidewater coastal resilience app for harbour towns"),
        )
        self.assertEqual("abcdefghi…", clip_words("abcdefghijklmnop", 10))

    def test_a_page_look_scale_follows_the_viewport(self) -> None:
        self.assertEqual(1.0, page_look_scale(None))
        self.assertEqual(1.0, page_look_scale(DriverPoint(1280, 720)))
        self.assertEqual(2.0, page_look_scale(DriverPoint(2560, 1440)))


class FindLineTests(unittest.TestCase):
    def broker(self, root: Path, driver: FakeDriver) -> Broker:
        return Broker(
            root / "broker.sock",
            driver=driver,
        )

    def test_repeated_find_lines_end_with_their_row_or_box(self) -> None:
        driver = RowDriver()
        first, second, third, add = object(), object(), object(), object()
        driver.role_matches = (
            DriverElementMatch("button", "Edit", first),
            DriverElementMatch("button", "Edit", second),
            DriverElementMatch("button", "Edit", third),
            DriverElementMatch("button", "Add role", add),
        )
        driver.rows = {first: "Designer at Acme", second: "Writer at Initech"}
        driver.placements = {third: placed(12, 34, 56, 18)}

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                plain = run_cli(root, ("find", "role", "button"))
                listed = run_cli(root, ("find", "role", "button", "--json"))

        self.assertEqual(0, plain.returncode, plain.stderr)
        self.assertEqual(
            '@e1\tbutton\t"Edit"\tin "Designer at Acme"\n'
            '@e2\tbutton\t"Edit"\tin "Writer at Initech"\n'
            '@e3\tbutton\t"Edit"\tat 12,34 size 56x18\n'
            '@e4\tbutton\t"Add role"\n',
            plain.stdout,
        )
        matches = cast(
            "list[Mapping[str, object]]", json.loads(listed.stdout)["result"]["matches"]
        )
        self.assertEqual(
            ["Designer at Acme", "Writer at Initech", None, None],
            [match.get("within") for match in matches],
        )
        self.assertEqual([12, 34, 56, 18], matches[2]["box"])

    def test_unique_find_lines_are_unchanged(self) -> None:
        driver = RowDriver()
        driver.role_matches = (
            DriverElementMatch("button", "Save", object()),
            DriverElementMatch("button", "Cancel", object()),
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                plain = run_cli(root, ("find", "role", "button"))

        self.assertEqual('@e1\tbutton\t"Save"\n@e2\tbutton\t"Cancel"\n', plain.stdout)
        self.assertEqual([], driver.row_calls)


if __name__ == "__main__":
    unittest.main()
