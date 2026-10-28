from __future__ import annotations

import io
import unittest

from live_web.cli import main
from live_web.client import ClientResult


def render(*arguments: str, result: dict[str, object]) -> tuple[int, str, str]:
    out, err = io.StringIO(), io.StringIO()
    code = main(
        arguments,
        dispatch=lambda _parsed: ClientResult("request-1", result, ()),
        stdout=out,
        stderr=err,
    )
    return code, out.getvalue(), err.getvalue()


class ActionReportRenderingTests(unittest.TestCase):
    def test_an_unchanged_page_costs_a_single_short_line(self) -> None:
        self.assertEqual(
            (0, "no interactive changes\n", ""),
            render("click", "@e1", result={"changed": False}),
        )

    def test_every_change_kind_has_its_own_line(self) -> None:
        code, out, err = render(
            "click",
            "@e1",
            result={
                "changed": True,
                "navigated": {"url": "https://a.test/next", "title": "Next"},
                "dialogs": [{"kind": "alert", "message": "Saved"}],
                "new_tabs": [
                    {"tab_id": "tab-2", "url": "https://a.test/help", "title": ""}
                ],
                "appeared": [
                    {"ref": "@e9", "role": "button", "name": "Confirm"},
                    {"role": "dialog", "name": None},
                ],
                "more_appeared": 4,
                "disappeared": [{"ref": "@e2", "role": "link", "name": "Next"}],
                "more_disappeared": 1,
            },
        )

        self.assertEqual((0, ""), (code, err))
        self.assertEqual(
            'navigated: https://a.test/next "Next"\n'
            'dialog: alert "Saved" (dismissed)\n'
            "new tab: tab-2 https://a.test/help\n"
            '+ @e9 button "Confirm"\n'
            "+ dialog\n"
            "+ 4 more appeared\n"
            '- @e2 link "Next"\n'
            "- 1 more disappeared\n",
            out,
        )

    def test_an_open_prompt_shows_its_default_and_how_to_answer(self) -> None:
        self.assertEqual(
            (
                0,
                'dialog open: prompt "New name" default "Untitled"\n'
                "answer with live-web dialog accept [TEXT] or live-web dialog dismiss\n",
                "",
            ),
            render(
                "click",
                "@e1",
                result={
                    "changed": True,
                    "dialog": {
                        "kind": "prompt",
                        "message": "New name",
                        "default": "Untitled",
                    },
                },
            ),
        )

    def test_scrolls_moves_and_resizes_read_as_one_line_each(self) -> None:
        code, out, err = render(
            "drag",
            "@e3",
            "--by",
            "0,205",
            result={
                "changed": True,
                "scrolled": [0, 330],
                "scrolled_within": [{"ref": "@e7", "by": [0, -90]}],
                "moved": [
                    {"ref": "@e3", "by": [0, 205]},
                    {"ref": "@e4", "by": [0, -50]},
                    {"ref": "@e5", "by": [0, -50]},
                ],
                "more_moved": 2,
                "resized": [{"ref": "@e3", "from": [300, 150], "to": [300, 300]}],
                "more_resized": 1,
            },
        )

        self.assertEqual((0, ""), (code, err))
        self.assertEqual(
            "page scrolled down 330 px\n"
            "scroll area holding @e7 scrolled up 90 px\n"
            "points from the previous page image no longer apply\n"
            "@e3 moved by +0,+205 px\n"
            "@e4 @e5 moved by +0,-50 px\n"
            "2 more moved\n"
            "@e3 resized from 300x150 to 300x300 px\n"
            "1 more resized\n",
            out,
        )
        self.assertEqual(
            "page scrolled up 40 px and right 12 px\n"
            "points from the previous page image no longer apply\n",
            render(
                "scroll", "up", "40", result={"changed": True, "scrolled": [12, -40]}
            )[1],
        )

    def test_a_geometry_change_is_never_reported_as_no_change(self) -> None:
        out = render(
            "click",
            "@e1",
            result={
                "changed": True,
                "resized": [{"ref": "@e1", "from": [1, 1], "to": [9, 9]}],
            },
        )[1]

        self.assertEqual("@e1 resized from 1x1 to 9x9 px\n", out)

    def test_an_unobserved_page_is_not_reported_as_unchanged(self) -> None:
        self.assertEqual(
            (0, "page changes not observed\n", ""),
            render(
                "scroll", "down", "100", result={"changed": False, "observed": False}
            ),
        )

    def test_malformed_results_fail_loudly(self) -> None:
        code, out, err = render("click", "@e1", result={"appeared": "none"})

        self.assertEqual((1, ""), (code, out))
        self.assertIn("invalid action result", err)


if __name__ == "__main__":
    unittest.main()
