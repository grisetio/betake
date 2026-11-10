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

    def test_changed_pixels_are_not_also_called_no_change(self) -> None:
        released = render(
            "drag", "--release", result={"changed": False, "redrawn_on_release": True}
        )
        drawn = render(
            "click", "--at", "4,4", result={"changed": False, "drawn_at_point": True}
        )
        still = render(
            "drag", "--release", result={"changed": False, "redrawn_on_release": False}
        )

        self.assertEqual(
            (
                0,
                "let go; the page's pixels changed, so look to see what the drop did\n",
            ),
            released[:2],
        )
        self.assertEqual((0, "the page's pixels around the point changed\n"), drawn[:2])
        self.assertIn("no interactive changes\n", still[1])

    def test_a_part_out_of_step_with_the_pointer_says_how_to_correct_it(
        self,
    ) -> None:
        held = render(
            "drag",
            "--by",
            "107,0",
            "--hold",
            result={
                "changed": True,
                "moved": [
                    {"ref": "@e4", "by": [107, 0]},
                    {"ref": "@e3", "by": [115, 0]},
                ],
                "out_of_step": [
                    {
                        "ref": "@e3",
                        "by": [115, 0],
                        "pointer": [107, 0],
                        "times": 1.07,
                        "correct_by": [-7, 0],
                    }
                ],
                "zoom": 0.89,
                "holding": True,
            },
        )
        released = render(
            "drag",
            "--release",
            result={
                "changed": False,
                "redrawn_on_release": True,
                "released_out_of_step": ["@e3"],
            },
        )

        self.assertEqual(
            (
                0,
                (
                    "@e4 moved by +107,+0 image px\n"
                    "@e3 moved +115,+0 image px, 1.07 times the pointer's +107,+0; "
                    "drag --by -7,+0 --hold to make that +107,+0\n"
                    "the button is still down; look, then drag --to X,Y or --by "
                    "DX,DY to move on, or drag --release to let go\n"
                ),
                "",
            ),
            held,
        )
        self.assertEqual(
            (
                0,
                (
                    "let go; the page's pixels changed, so look to see what the drop "
                    "did\nlet go with no look or correction since @e3 moved out of "
                    "step with the pointer\n"
                ),
                "",
            ),
            released,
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
                    {"role": "button", "name": "Edit", "among": 3},
                ],
                "more_appeared": 4,
                "disappeared": [
                    {"ref": "@e2", "role": "link", "name": "Next"},
                    {"role": "button", "name": "Add", "among": 2},
                ],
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
            '+ button "Edit" (cannot tell which of 3 is new)\n'
            "+ 4 more appeared\n"
            '- @e2 link "Next"\n'
            '- button "Add" (cannot tell which of 2 is gone)\n'
            "- 1 more disappeared\n",
            out,
        )

    def test_an_open_prompt_shows_its_default_and_how_to_answer(self) -> None:
        self.assertEqual(
            (
                0,
                (
                    'dialog open: prompt "New name" default "Untitled"\n'
                    "answer with live-web dialog accept [TEXT] or live-web dialog dismiss; "
                    "any other command that uses the browser dismisses it\n"
                ),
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

    def test_an_unanswered_file_chooser_says_upload_gives_it_a_file(self) -> None:
        self.assertEqual(
            (
                0,
                (
                    "file chooser opened with nothing chosen; give the control "
                    "that opened it a file with live-web upload @REF FILE\n"
                ),
                "",
            ),
            render(
                "click",
                "@e1",
                result={"changed": True, "file_chooser": "unanswered"},
            ),
        )

    def test_an_unknown_file_chooser_state_is_refused(self) -> None:
        code, _out, err = render(
            "click", "@e1", result={"changed": True, "file_chooser": "answered"}
        )

        self.assertNotEqual(0, code)
        self.assertIn("invalid action result", err)

    def test_refused_outside_requests_say_what_live_web_did_instead(self) -> None:
        self.assertEqual(
            (
                0,
                (
                    "the page asked another application to open a mailto: link; "
                    "live-web did not open it\n"
                    "the page asked to print; live-web closed the print preview "
                    "without printing\n"
                ),
                "",
            ),
            render(
                "click",
                "@e1",
                result={
                    "changed": True,
                    "external_apps": [{"scheme": "mailto", "opened": False}],
                    "print": "cancelled",
                },
            ),
        )

    def test_an_opened_external_app_or_unknown_print_outcome_is_refused(
        self,
    ) -> None:
        for result in (
            {"changed": True, "external_apps": [{"scheme": "mailto", "opened": True}]},
            {"changed": True, "print": "printed"},
        ):
            with self.subTest(result=result):
                code, _out, err = render("click", "@e1", result=result)

                self.assertNotEqual(0, code)
                self.assertIn("invalid action result", err)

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

    def test_moves_and_sizes_from_a_zoomed_look_are_labelled_image_pixels(
        self,
    ) -> None:
        out = render(
            "drag",
            "@e1",
            "--by",
            "0,400",
            result={
                "changed": True,
                "moved": [{"ref": "@e1", "by": [0, 400]}],
                "resized": [{"ref": "@e2", "from": [320, 160], "to": [640, 160]}],
                "zoom": 0.89,
            },
        )[1]

        self.assertEqual(
            "@e1 moved by +0,+400 image px\n"
            "@e2 resized from 320x160 to 640x160 image px\n",
            out,
        )

    def test_a_drag_from_a_partly_visible_tile_says_why_it_moved_nothing(
        self,
    ) -> None:
        out = render(
            "drag",
            "--from",
            "200,712",
            "--by",
            "0,-200",
            result={"changed": False, "no_effect": True, "partly_in_view": "@e4"},
        )[1]

        self.assertEqual(
            "the gesture had no effect: nothing moved\n"
            "it started on @e4, which is only partly in view; "
            "drag @e4 to scroll it into view first\n",
            out,
        )

    def test_a_scroll_says_how_far_it_moved_and_why_it_stopped(self) -> None:
        stale = "points from the previous page image no longer apply"
        cases = (
            (
                {"moved": 776, "asked": 3000, "stop": "edge"},
                ["scrolled up 776 of 3000 px: reached the top", stale],
            ),
            (
                {"moved": 0, "asked": 300, "stop": "edge"},
                ["did not scroll up: already at the top", "no interactive changes"],
            ),
            (
                {"moved": 120, "asked": 300, "stop": "stalled"},
                ["scrolled up 120 of 300 px: it stopped scrolling", stale],
            ),
            (
                {"moved": 0, "asked": 300, "stop": "stalled"},
                [
                    "did not scroll up: the wheel moved nothing",
                    "no interactive changes",
                ],
            ),
            (
                {"moved": 0, "asked": 300, "stop": "unscrollable"},
                [
                    "did not scroll up: nothing there can scroll",
                    "no interactive changes",
                ],
            ),
            ({"moved": 264}, ["scrolled up 264 px", stale]),
        )
        for scroll, lines in cases:
            with self.subTest(scroll=scroll):
                result = {
                    "changed": bool(scroll["moved"]),
                    "scroll": {"direction": "up", **scroll},
                }
                out = render("scroll", "up", "300", result=result)[1]
                self.assertEqual(lines, out.splitlines())

    def test_a_full_scroll_the_page_report_shows_needs_no_second_line(self) -> None:
        out = render(
            "scroll",
            "up",
            "264",
            result={
                "changed": True,
                "scrolled": [0, -264],
                "scroll": {"direction": "up", "moved": 264},
            },
        )[1]

        self.assertEqual(
            "page scrolled up 264 px\n"
            "points from the previous page image no longer apply\n",
            out,
        )

    def test_a_gesture_a_modal_interrupted_says_it_had_no_effect(self) -> None:
        out = render(
            "drag",
            "@e5",
            "@e2",
            result={
                "changed": True,
                "no_effect": True,
                "modal": {
                    "role": "dialog",
                    "name": "Join our community",
                    "inert": 7,
                    "close": "@e9",
                },
            },
        )[1]

        self.assertEqual(
            'dialog "Join our community" is open and 7 controls behind it are '
            "inert; close it with: live-web click @e9\n"
            "the gesture had no effect: nothing moved\n",
            out,
        )

    def test_a_sheet_closing_onto_the_sheet_beneath_names_both(self) -> None:
        out = render(
            "click",
            "@e8",
            result={
                "changed": True,
                "modal_closed": {
                    "role": "dialog",
                    "name": "Project",
                    "onto": {"role": "dialog", "name": "Projects"},
                },
            },
        )[1]

        self.assertEqual(
            'dialog "Project" closed; dialog "Projects" is active again\n', out
        )

    def test_an_unobserved_page_is_not_reported_as_unchanged(self) -> None:
        self.assertEqual(
            (0, "page changes not observed\n", ""),
            render(
                "scroll", "down", "100", result={"changed": False, "observed": False}
            ),
        )

    def test_controls_a_frame_replaced_read_as_one_line_per_frame(self) -> None:
        self.assertEqual(
            (
                0,
                (
                    "frame 1 replaced 9 controls with new ones of the same names\n"
                    "frame 3 replaced 1 control with a new one of the same name\n"
                ),
                "",
            ),
            render(
                "click",
                "@e4",
                result={
                    "changed": True,
                    "replaced": [
                        {"frame": 1, "controls": 9},
                        {"frame": 3, "controls": 1},
                    ],
                },
            ),
        )

    def test_controls_moved_onto_a_hovered_ref_are_named(self) -> None:
        code, out, err = render(
            "hover",
            "@e4",
            result={
                "changed": True,
                "moved": [
                    {
                        "ref": "@e8",
                        "by": [0, 118],
                        "role": "button",
                        "name": "Edit widget",
                        "onto": "@e4",
                    },
                    {"ref": "@e2", "by": [0, -50]},
                ],
            },
        )

        self.assertEqual((0, ""), (code, err))
        self.assertEqual(
            '@e8 button "Edit widget" moved onto @e4\n@e2 moved by +0,-50 px\n', out
        )

    def test_a_hover_that_cannot_tell_what_appeared_says_so(self) -> None:
        self.assertEqual(
            (
                0,
                "cannot tell what appeared over or beside @e4; look to see it\n",
                "",
            ),
            render(
                "hover",
                "@e4",
                result={"changed": False, "unobserved_near": "@e4"},
            ),
        )

    def test_a_date_field_reports_the_value_it_took(self) -> None:
        self.assertEqual(
            (0, "value: 2026-11-02\nno interactive changes\n", ""),
            render(
                "fill",
                "@e1",
                "2026-11-02",
                result={"changed": False, "value": "2026-11-02"},
            ),
        )

    def test_malformed_results_fail_loudly(self) -> None:
        malformed: tuple[dict[str, object], ...] = (
            {"changed": False, "value": 20261102},
            {"appeared": "none"},
            {"changed": True, "moved": [{"ref": "@e8", "by": [0, 1], "onto": "@e4"}]},
            {"changed": False, "unobserved_near": 4},
            {"changed": True, "replaced": [{"frame": "1", "controls": 2}]},
        )
        for result in malformed:
            code, out, err = render("click", "@e1", result=result)

            self.assertEqual((1, ""), (code, out))
            self.assertIn("invalid action result", err)


DOWNLOADS = [
    {
        "path": "/data/downloads/0123-statement.csv",
        "name": "statement.csv",
        "type": "text/csv",
        "size": 198,
    },
    {"name": "big.bin", "type": "application/octet-stream", "error": "too_large"},
    {"name": "a.pdf", "type": "application/pdf", "error": "failed"},
    {"name": "b.zip", "type": "application/zip", "error": "unfinished"},
    {"name": "c.txt", "type": "text/plain", "error": "unstored"},
]
DOWNLOAD_LINES = (
    'downloaded: /data/downloads/0123-statement.csv "statement.csv" text/csv '
    "198 bytes\n"
    'download failed: "big.bin" application/octet-stream: larger than 25 MiB; '
    "cancelled\n"
    'download failed: "a.pdf" application/pdf: the browser could not finish it\n'
    'download failed: "b.zip" application/zip: still running when the command '
    "ended; cancelled\n"
    'download failed: "c.txt" text/plain: download storage is unavailable\n'
)


class DownloadRenderingTests(unittest.TestCase):
    def test_an_action_lists_every_download_instead_of_no_changes(self) -> None:
        self.assertEqual(
            (0, DOWNLOAD_LINES, ""),
            render("click", "@e1", result={"changed": True, "downloads": DOWNLOADS}),
        )

    def test_open_lists_downloads_after_the_tab(self) -> None:
        result = {
            "tab_id": "tab-1",
            "final_url": "about:blank",
            "title": "",
            "downloads": DOWNLOADS[:1],
        }

        code, out, _ = render("open", "https://a.test/statement.csv", result=result)

        self.assertEqual(0, code)
        self.assertEqual(
            "tab_id: tab-1\nfinal_url: about:blank\ntitle: \n"
            + DOWNLOAD_LINES.splitlines(keepends=True)[0],
            out,
        )

    def test_tab_new_and_history_commands_list_downloads(self) -> None:
        line = DOWNLOAD_LINES.splitlines(keepends=True)[0]
        created = {"tab_id": "tab-2", "url": "about:blank", "title": ""}

        self.assertEqual(
            (0, "tab-2\n" + line, ""),
            render(
                "tab",
                "new",
                "https://a.test/statement.csv",
                result={**created, "downloads": DOWNLOADS[:1]},
            ),
        )
        self.assertEqual(
            (0, line, ""),
            render("back", result={**created, "downloads": DOWNLOADS[:1]}),
        )

    def test_an_unknown_download_error_is_refused(self) -> None:
        code, _, err = render(
            "click",
            "@e1",
            result={
                "changed": True,
                "downloads": [{"name": "a", "type": "b/c", "error": "lost"}],
            },
        )

        self.assertNotEqual(0, code)
        self.assertIn("invalid download result", err)


if __name__ == "__main__":
    unittest.main()
