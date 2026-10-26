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
