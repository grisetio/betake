from __future__ import annotations

import os
import re
import unittest

from benchmark.pick_fixtures import FORMAT_BAR_TARGET, FORMATS, format_bar_page
from live_web.registry import READ_REF_LIMIT
from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness

CATALOG = (
    "<html><head><title>Catalog</title></head><body>"
    "<h1>Catalog</h1><p>Showing page 1 of 2.</p>"
    '<nav aria-label="Pages"><a href="catalog-2.html">Next page</a></nav>'
    '<div><label for="name">Name</label><input id="name" type="text"></div>'
    '<div><label for="agree">Agree</label><input id="agree" type="checkbox"></div>'
    '<div><button id="drop" type="button">Drop obsolete</button>'
    '<button id="obsolete" type="button">Obsolete</button></div>'
    '<p id="status">idle</p>'
    "<script>"
    "document.getElementById('drop').addEventListener('click',()=>{"
    "document.getElementById('obsolete').remove();});"
    "document.getElementById('agree').addEventListener('change',event=>{"
    "document.getElementById('status').textContent="
    "event.target.checked?'agreed':'idle';});"
    "</script></body></html>"
)
CATALOG_TWO = (
    "<html><head><title>Catalog two</title></head><body>"
    "<h1>Catalog two</h1><p>Showing page 2 of 2.</p></body></html>"
)
PLAIN = (
    "<html><head><title>Plain</title></head><body>"
    "<h1>Plain</h1><p>first paragraph</p><p>second paragraph</p>"
    "<ul><li>one</li><li>two</li></ul></body></html>"
)
INLINE = (
    "<html><head><title>Inline</title></head><body>"
    '<p>Read the <a href="catalog-2.html">second page</a>, then '
    '<a href="plain.html"><img alt="Plain" src="data:,"></a> or '
    '<button type="button" aria-label="Close dialog"></button>.</p>'
    "</body></html>"
)

LINE_BREAKS = (
    "<html><head><title>Line breaks</title></head><body>"
    '<p>12 Main St<br>Springfield <a href="plain.html">map</a></p>'
    "<p>Plain one<br>Plain two</p>"
    "Before<span><div>Inside block</div></span>After"
    '<p>Last <a href="plain.html">link</a></p>'
    "</body></html>"
)
HELD_BLOCKS = (
    "<html><head><title>Held blocks</title></head><body>"
    "Top<br>Before<span><div>Inside block</div></span>After"
    "</body></html>"
)

ADJACENT_CONTROLS = (
    "<html><head><title>Adjacent controls</title></head><body>"
    '<p><button type="button">One</button><button type="button">Two</button>'
    '<a href="plain.html">Three</a>after</p>'
    "</body></html>"
)

TABLE = (
    "<html><head><title>Table</title></head><body><table>"
    "<tr><th>Item</th><th>Price</th><th>Action</th></tr>"
    "<tr><td>Widget</td><td>$5</td>"
    '<td><button type="button">Buy</button></td></tr>'
    "<tr><td>Gadget</td><td>$7</td><td>Sold out</td></tr>"
    "<tr><td></td><td>$9</td>"
    '<td><a href="plain.html">Details</a></td></tr>'
    "</table></body></html>"
)

TEXT_BUTTONS = (
    "<html><head><title>Text buttons</title></head><body>"
    "<p>Edit the note.</p>"
    '<div><button type="button">Bold</button>'
    '<button type="button" aria-label="Italic">Italic</button>'
    '<button type="button" style="text-transform:uppercase">Underline</button>'
    '<input type="submit" value="Save"> <a href="plain.html">Cancel</a></div>'
    "</body></html>"
)

FIND_TEXT = (
    "<html><head><title>Find text</title></head><body>"
    "<ul><li>Delivery in two days</li></ul>"
    "<p>"
    + " ".join(f"lead{index}" for index in range(30))
    + ' Refunds within <a href="plain.html">30 days</a> of delivery. '
    + " ".join(f"tail{index}" for index in range(30))
    + "</p></body></html>"
)


def marker_ref(content: str, label: str) -> str:
    match = re.search(rf"{re.escape(label)} \[(@e\d+)[^\]]*\]", content)
    if match is None:
        raise AssertionError(f"no marker for {label!r} in {content!r}")
    return match.group(1)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox read-ref tests",
)
class CamoufoxReadRefTests(CamoufoxLiveHarness, unittest.TestCase):
    def fixture_url(self, name: str, source: str) -> str:
        (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def test_refs_from_read_act_on_the_marked_elements(self) -> None:
        catalog_url = self.fixture_url("catalog.html", CATALOG)
        self.fixture_url("catalog-2.html", CATALOG_TWO)
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", catalog_url)

            content = str(self.session_result(session, "read")["content"])
            self.assertIn("Name [@e", content)
            self.assertRegex(content, r"Name \[@e\d+ textbox\]")
            self.assertRegex(content, r"Agree \[@e\d+ checkbox\]")
            name_ref = marker_ref(content, "Name")
            agree_ref = marker_ref(content, "Agree")
            next_ref = marker_ref(content, "Next page")
            drop_ref = marker_ref(content, "Drop obsolete")
            obsolete_ref = marker_ref(content, "Obsolete")

            self.session_result(session, "fill", name_ref, "Ada")
            self.assertEqual(
                {"value": "Ada"},
                self.session_result(session, "get", "value", name_ref),
            )
            self.session_result(session, "check", agree_ref)
            self.session_result(session, "wait", "--text", "agreed")

            self.session_result(session, "click", drop_ref)
            removed = self.session_error(session, "click", obsolete_ref)
            self.assertEqual("stale_ref", removed["code"])

            self.session_result(session, "click", next_ref)
            self.session_result(session, "wait", "--text", "Showing page 2 of 2.")
            navigated = self.session_error(session, "click", next_ref)
            self.assertEqual("stale_ref", navigated["code"])
            self.assertEqual(
                "stale_ref",
                self.session_error(session, "fill", name_ref, "Grace")["code"],
            )

    def test_read_ref_is_published_like_a_snapshot_ref(self) -> None:
        catalog_url = self.fixture_url("catalog.html", CATALOG)
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", catalog_url)

            content = str(self.session_result(session, "read")["content"])
            next_ref = marker_ref(content, "Next page")
            self.assertEqual(
                {"content": "Next page"},
                self.session_result(session, "get", "text", next_ref),
            )
            snapshot = str(self.session_result(session, "snapshot")["content"])
            self.assertIn('link "Next page"', snapshot)
            superseded = self.session_error(session, "get", "text", next_ref)
            self.assertEqual("stale_ref", superseded["code"])

    def test_scoped_read_marks_only_the_refs_within_the_element(self) -> None:
        catalog_url = self.fixture_url("catalog.html", CATALOG)
        self.fixture_url("catalog-2.html", CATALOG_TWO)
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", catalog_url)

            navigation = self.session_result(
                session, "find", "role", "navigation", "--name", "Pages"
            )["matches"][0]["ref"]
            scoped = str(self.session_result(session, "read", navigation)["content"])
            self.assertRegex(scoped, r"^Next page \[@e\d+\]$")
            self.session_result(session, "click", marker_ref(scoped, "Next page"))
            self.session_result(session, "wait", "--text", "Showing page 2 of 2.")

    def test_inline_markers_use_visible_text_or_the_accessible_name(self) -> None:
        inline_url = self.fixture_url("inline.html", INLINE)
        self.fixture_url("catalog-2.html", CATALOG_TWO)
        self.fixture_url("plain.html", PLAIN)
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", inline_url)

            content = str(self.session_result(session, "read")["content"])
            self.assertRegex(
                content,
                r"^Read the second page \[@e\d+\], then Plain \[@e\d+\] or "
                r"Close dialog \[@e\d+\]\.$",
            )
            self.session_result(session, "click", marker_ref(content, "Plain"))
            self.session_result(session, "wait", "--text", "second paragraph")

    def test_icon_only_controls_read_with_their_accessible_names(self) -> None:
        format_url = self.fixture_url("format-bar.html", format_bar_page())
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", format_url)

            content = str(self.session_result(session, "read")["content"])
            self.assertRegex(content, r"^Note formatting\nFormat the selected note\.\n")
            self.assertRegex(content, r"\nSave \[@e\d+\]$")
            for choice in FORMATS:
                self.assertEqual(
                    1, content.count(f' "{choice.name}"]'), (choice.name, content)
                )
            strike = re.search(
                r'^S \[(@e\d+) "Strikethrough"\]$', content, re.MULTILINE
            )
            assert strike is not None, content
            self.assertEqual(
                {"value": FORMAT_BAR_TARGET},
                self.session_result(
                    session, "get", "attribute", strike.group(1), "data-id"
                ),
            )

    def test_text_labelled_controls_read_byte_for_byte_as_before(self) -> None:
        buttons_url = self.fixture_url("text-buttons.html", TEXT_BUTTONS)
        self.fixture_url("plain.html", PLAIN)
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", buttons_url)

            self.assertEqual(
                {
                    "content": "Edit the note.\nBold [@e1] Italic [@e2] "
                    "UNDERLINE [@e3] Save [@e4] Cancel [@e5]"
                },
                self.session_result(session, "read"),
            )

    def test_text_without_interactive_elements_reads_as_before(self) -> None:
        plain_url = self.fixture_url("plain.html", PLAIN)
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", plain_url)
            snapshot = str(self.session_result(session, "snapshot")["content"])
            before = self.session_result(session, "find", "role", "heading")
            heading_ref = before["matches"][0]["ref"]

            content = self.session_result(session, "read")

            self.assertEqual(
                {"content": "Plain\nfirst paragraph\nsecond paragraph\none\ntwo"},
                content,
            )
            self.assertEqual(
                {"content": "Plain"},
                self.session_result(session, "get", "text", heading_ref),
            )
            self.assertIn("heading", snapshot)

    def test_line_breaks_and_blocks_in_inline_elements_keep_their_lines(
        self,
    ) -> None:
        breaks_url = self.fixture_url("breaks.html", LINE_BREAKS)
        held_url = self.fixture_url("held.html", HELD_BLOCKS)
        self.fixture_url("plain.html", PLAIN)
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", breaks_url)

            content = str(self.session_result(session, "read")["content"])
            self.assertRegex(
                content,
                r"^12 Main St\nSpringfield map \[@e\d+\]\nPlain one\nPlain two\n"
                r"Before\nInside block\nAfter\nLast link \[@e\d+\]$",
            )
            self.session_result(session, "open", held_url)
            self.assertEqual(
                {"content": "Top\nBefore\nInside block\nAfter"},
                self.session_result(session, "read"),
            )

    def test_text_after_an_inline_ref_is_separated_from_it(self) -> None:
        adjacent_url = self.fixture_url("adjacent.html", ADJACENT_CONTROLS)
        self.fixture_url("plain.html", PLAIN)
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", adjacent_url)

            content = str(self.session_result(session, "read")["content"])
            self.assertRegex(
                content, r"^One \[@e\d+\] Two \[@e\d+\] Three \[@e\d+\] after$"
            )

    def test_table_rows_read_in_one_shape_with_or_without_controls(self) -> None:
        table_url = self.fixture_url("table.html", TABLE)
        text_table_url = self.fixture_url(
            "text-table.html", re.sub(r"</?(?:button|a)\b[^>]*>", "", TABLE)
        )
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", table_url)

            content = str(self.session_result(session, "read")["content"])
            self.assertRegex(
                content,
                r"^Item\tPrice\tAction\nWidget\t\$5\tBuy \[@e\d+\]\n"
                r"Gadget\t\$7\tSold out\n\t\$9\tDetails \[@e\d+\]$",
            )
            self.session_result(session, "open", text_table_url)
            self.assertEqual(
                {"content": re.sub(r" \[@e\d+\]", "", content)},
                self.session_result(session, "read"),
            )

    def test_find_text_lists_the_text_around_each_match(self) -> None:
        find_url = self.fixture_url("find.html", FIND_TEXT)
        self.fixture_url("plain.html", PLAIN)
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", find_url)

            delivery = self.session_result(session, "find", "text", "two days")
            refunds = self.session_result(session, "find", "text", "Refunds within")

            self.assertEqual(
                [("listitem", None, "Delivery in two days")],
                [
                    (match["role"], match["name"], match["text"])
                    for match in delivery["matches"]
                ],
            )
            (paragraph,) = refunds["matches"]
            self.assertEqual("paragraph", paragraph["role"])
            self.assertRegex(
                str(paragraph["text"]),
                r"^…lead2\d( lead2\d)* lead29 Refunds within 30 days of delivery\. "
                r"tail0( tail\d)*…$",
            )
            plain = self.cli(session, "find", "text", "two days")
            self.assertEqual(0, plain.returncode, plain.stderr)
            self.assertRegex(
                plain.stdout, r'^@e\d+\tlistitem\tnull\t"Delivery in two days"\n$'
            )

    def test_inline_refs_are_bounded_and_announce_the_rest_once(self) -> None:
        links = "".join(
            f'<p><a href="plain.html">Link {index:03d}</a></p>'
            for index in range(READ_REF_LIMIT + 12)
        )
        many_url = self.fixture_url(
            "many.html", f"<html><body><h1>Many</h1>{links}</body></html>"
        )
        self.fixture_url("plain.html", PLAIN)
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", many_url)

            content = str(self.session_result(session, "read")["content"])

            self.assertEqual(READ_REF_LIMIT, len(re.findall(r"\[@e\d+\]", content)))
            self.assertEqual(1, content.count("12 more controls unmarked"))
            self.assertIn(f"Link {READ_REF_LIMIT:03d}\n", content)
            self.assertNotIn(f"Link {READ_REF_LIMIT:03d} [@", content)
            last_ref = marker_ref(content, f"Link {READ_REF_LIMIT - 1:03d}")
            self.session_result(session, "click", last_ref)
            self.session_result(session, "wait", "--text", "second paragraph")

    def test_refs_inside_frames_are_marked_and_act(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", self.pages.rich_url)
            self.session_result(session, "wait", "--text", "frames ready")

            content = str(self.session_result(session, "read")["content"])
            action_ref = marker_ref(content, "Child action")
            self.assertRegex(content, r"\[frame 1\]\nChild action \[@e\d+\]\n")
            self.session_result(session, "click", action_ref)
            self.session_result(session, "wait", "--text", "child clicked")


if __name__ == "__main__":
    unittest.main()
