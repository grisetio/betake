from __future__ import annotations

import re
import unittest
from typing import cast

from benchmark.pick_fixtures import FORMAT_BAR_TARGET, FORMATS, format_bar_page
from benchmark.studio_fixtures import png_image
from betake.registry import READ_REF_LIMIT
from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import engine_neutral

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

AGENDA_SLOTS = (
    ("07:40", "08:00", "08:20", "08:40", "09:00", "09:20", "09:40"),
    ("07:40", "08:20", "09:00", "10:20", "11:00"),
    ("08:00", "08:40", "09:20", "14:00", "14:40"),
    ("07:40", "10:00", "15:20", "16:00"),
)
AGENDA = (
    "<html><head><title>Agenda</title><style>"
    "body{font:16px sans-serif;width:640px}"
    ".days,.slots{display:flex;gap:8px}"
    ".days>div,.slots>div{width:120px}"
    ".slots>div{display:flex;flex-direction:column;gap:4px}"
    "</style></head><body><h1>Agenda</h1>"
    '<div class="days"><div>Dim. 15/11</div><div>Lun. 16/11</div>'
    "<div>Mar. 17/11</div><div>Mer. 18/11</div></div>"
    '<div class="slots">'
    + "".join(
        "\n  <div>"
        + "".join(
            f'\n    <button type="button">\n      {slot}\n    </button>'
            for slot in column
        )
        + "\n  </div>"
        for column in AGENDA_SLOTS
    )
    + "\n</div><div>Other dates</div></body></html>"
)
WEEK_DAYS = (
    ("16/11", "09:00", "10:00"),
    ("17/11", "11:00", "11:20"),
    ("18/11", "08:00", "09:00", "09:40"),
    ("19/11", "14:00", "15:00"),
    ("20/11", "16:20", "17:00"),
    ("21/11", "10:40", "11:20"),
)
WEEK = (
    "<html><head><title>Week</title><style>"
    "body{font:16px sans-serif;width:640px}"
    ".week{display:grid;grid-template-columns:repeat(3,120px);gap:8px}"
    ".week span{display:block}"
    '</style></head><body><h1>Week</h1><div class="week">'
    + "".join(
        "<div>" + "".join(f"<span>{value}</span>" for value in day) + "</div>"
        for day in WEEK_DAYS
    )
    + "</div></body></html>"
)
REPEATED_SLOTS = (
    "<html><head><title>Repeated slots</title><style>"
    "body{font:16px sans-serif;width:640px}"
    ".slots{display:flex;gap:8px}"
    ".slots>div{display:flex;flex-direction:column;width:120px}"
    ".unseen{position:absolute;width:1px;height:1px;overflow:hidden;"
    "clip:rect(0 0 0 0)}"
    "</style></head><body>"
    "<div>Next available: 09:00</div><div>Choose a slot</div>"
    '<div class="slots">'
    '<div><button type="button">09:00</button></div>'
    '<div><button type="button">09:00</button><button type="button">09:40</button>'
    "</div>"
    '<div><span class="unseen">18/11</span><button type="button">09:00</button>'
    '<button type="button">10:20</button></div>'
    "</div><div>Between rows</div>"
    '<div class="slots">'
    '<div><button type="button">08:00</button><button type="button">08:20</button>'
    "</div>"
    '<div style="display:contents"><button type="button">12:00</button></div>'
    '<div><button type="button">14:00</button><button type="button">14:20</button>'
    "</div>"
    "</div><div>After the slots</div></body></html>"
)
REPEATED_SLOT_COUNTS = {
    "Next available": 1,
    "Choose a slot": 1,
    "18/11": 1,
    "Between rows": 1,
    "After the slots": 1,
    "09:00": 4,
    "09:40": 1,
    "10:20": 1,
    "08:00": 1,
    "08:20": 1,
    "12:00": 1,
    "14:00": 1,
    "14:20": 1,
}
LAYOUT_CARDS = (
    ("Kettle", "29 €"),
    ("Toaster", "35 €"),
    ("Blender", "59 €"),
    ("Juicer", "79 €"),
    ("Grinder", "45 €"),
)
UNCHANGED_LAYOUTS = (
    '<html><head><meta charset="utf-8"><title>Layouts</title><style>'
    "body{font:16px sans-serif;width:720px}"
    ".bar{display:flex;gap:16px;list-style:none;margin:0;padding:0}"
    "header{display:flex;justify-content:space-between}"
    ".cards{display:grid;grid-template-columns:repeat(3,220px);gap:12px}"
    "</style></head><body>"
    '<header><a href="plain.html">Shop</a>'
    '<ul class="bar"><li><a href="plain.html">Home</a></li>'
    '<li><a href="plain.html">Products</a></li>'
    '<li><a href="plain.html">About</a></li></ul>'
    '<div><span>Hello, sign in</span><br><a href="plain.html">Account</a></div>'
    "</header>"
    '<nav><ul class="bar"><li><a href="plain.html">News</a></li>'
    '<li><a href="plain.html">Sport</a></li>'
    '<li><a href="plain.html">Weather</a></li></ul></nav>'
    '<div><button type="button">Bold</button> <button type="button">Italic</button>'
    ' <button type="button">Save</button></div>'
    "<table><tr><th>Item</th><th>Price</th></tr>"
    "<tr><td>Widget</td><td>$5</td></tr><tr><td>Gadget</td><td>$7</td></tr></table>"
    '<div class="cards">'
    + "".join(
        f"<div><h3>{name}</h3><p>{price}</p>"
        f"<p>{name} keeps its promise for years of daily use.</p>"
        f'<a href="plain.html">Buy {name}</a></div>'
        for name, price in LAYOUT_CARDS
    )
    + "</div></body></html>"
)
LAYOUT_LINES = (
    "Shop\nHome\nProducts\nAbout\nHello, sign in\nAccount\n"
    "News\nSport\nWeather\nBold Italic Save\n"
    "Item\tPrice\nWidget\t$5\nGadget\t$7\n"
)


def layout_reading(card_gap: str) -> str:
    return LAYOUT_LINES + "\n".join(
        card_gap.join(
            (name, price, f"{name} keeps its promise for years of daily use.")
        )
        + f"{card_gap}Buy {name}"
        for name, price in LAYOUT_CARDS
    )


AS_TEXT = re.compile(r"<(/?)(?:button|a)\b[^>]*>")
COLUMN_STYLE = (
    "body{font:16px sans-serif;width:720px}"
    ".row{display:flex;gap:8px}"
    ".row>div{display:flex;flex-direction:column;width:120px}"
    ".gone{visibility:hidden}"
    ".run>div{display:inline-block;vertical-align:top;width:120px}"
    ".run>div>*{display:block}"
    ".weeks{display:flex;gap:24px}"
    ".cards{display:grid;grid-template-columns:repeat(3,200px);gap:12px}"
    ".narrow>div{width:40px}"
)


def column_page(title: str, body: str) -> str:
    return (
        f'<html><head><meta charset="utf-8"><title>{title}</title>'
        f"<style>{COLUMN_STYLE}</style></head><body>{body}</body></html>"
    )


def slots(*values: str) -> str:
    return (
        "<div>"
        + "".join(f'<button type="button">{value}</button>' for value in values)
        + "</div>"
    )


def lines(*values: str) -> str:
    return "<div>" + "".join(f"<div>{value}</div>" for value in values) + "</div>"


def row(*columns: str, style: str = "") -> str:
    shown = f' style="{style}"' if style else ""
    return f'<div class="row"{shown}>' + "".join(columns) + "</div>"


JOINED_COLUMNS = {
    "trailing": (
        column_page(
            "Trailing",
            row(
                slots("07:40", "08:00"),
                slots("09:00", "09:20"),
                '<span style="display:contents"><button type="button">12:00</button>'
                "</span>",
            )
            + row(slots("10:00", "10:20"), slots("11:00", "11:20"), "Later")
            + "<div>After</div>",
        ),
        "07:40 08:00 | 09:00 09:20\n12:00\n10:00 10:20 | 11:00 11:20\nLater\nAfter",
    ),
    "hidden": (
        column_page(
            "Hidden",
            row(
                slots("07:40", "08:00"),
                '<div><span class="gone">13:00</span><span class="gone">13:20</span>'
                "</div>",
                slots("10:00", "10:20"),
            )
            + row(
                slots("14:00", "14:20"),
                slots("15:00", "15:20"),
                '<div><span class="gone">16:00</span><span class="gone">16:20</span>'
                "</div>",
            ),
        ),
        "07:40 08:00 | 10:00 10:20\n14:00 14:20 | 15:00 15:20",
    ),
    "repeated": (
        column_page(
            "Repeated",
            "<div><div>First week</div>"
            + row(slots("07:40", "08:00"), slots("09:00", "09:20"))
            + "<div>Second week</div>"
            + row(slots("07:40", "08:00"), slots("09:00", "09:20"))
            + "</div>",
        ),
        "First week\n07:40 08:00 | 09:00 09:20\nSecond week\n07:40 08:00 | 09:00 09:20",
    ),
    "inline-blocks": (
        column_page(
            "Inline blocks",
            '<div class="run">'
            + slots("07:40", "08:00")
            + " "
            + slots("09:00", "09:20")
            + "</div>",
        ),
        "07:40 08:00 | 09:00 09:20",
    ),
    "nested": (
        column_page(
            "Nested",
            '<div class="weeks">'
            + row(slots("07:40", "08:00"), slots("09:00", "09:20"))
            + row(slots("10:00", "10:20"), slots("11:00", "11:20"))
            + "</div>",
        ),
        "07:40 08:00 | 09:00 09:20\n10:00 10:20 | 11:00 11:20",
    ),
}
UNJOINED_COLUMNS = {
    "short-cards": (
        column_page(
            "Short cards",
            '<div class="cards">'
            + "".join(
                f'<div><div>{name}</div><div>{price}</div><a href="plain.html">Buy</a>'
                "</div>"
                for name, price in LAYOUT_CARDS
            )
            + "</div>",
        ),
        "\n".join(f"{name}\n{price}\nBuy" for name, price in LAYOUT_CARDS),
    ),
    "footer": (
        column_page(
            "Footer",
            row(
                *(
                    "<div><div>"
                    + heading
                    + "</div>"
                    + "".join(f'<a href="plain.html">{link}</a>' for link in links)
                    + "</div>"
                    for heading, *links in (
                        ("Company", "About", "Careers"),
                        ("Help", "Contact", "FAQ"),
                        ("Legal", "Privacy", "Terms"),
                    )
                )
            ),
        ),
        "Company\nAbout\nCareers\nHelp\nContact\nFAQ\nLegal\nPrivacy\nTerms",
    ),
    "plans": (
        column_page(
            "Plans",
            row(
                lines("Basic", "$9 / month", "10 GB"),
                lines("Pro", "$29 / month", "100 GB"),
                lines("Team", "$99 / month", "1 TB"),
            ),
        ),
        "Basic\n$9 / month\n10 GB\nPro\n$29 / month\n100 GB\nTeam\n$99 / month\n1 TB",
    ),
    "addresses": (
        column_page(
            "Addresses",
            row(
                lines("Anna Smith", "Bob Jones", "12 Main St"),
                lines("Carol White", "3 High St", "Leeds"),
            ),
        ),
        "Anna Smith\nBob Jones\n12 Main St\nCarol White\n3 High St\nLeeds",
    ),
    "long-and-spaced-values": (
        column_page(
            "Long values",
            row(
                slots("07:40", "08:00"),
                slots("09:00", "09:20"),
                lines("No appointments available this week"),
            )
            + row(slots("10:00 AM", "10:20 AM"), slots("11:00 AM", "11:20 AM")),
        ),
        (
            "07:40\n08:00\n09:00\n09:20\nNo appointments available this week\n"
            "10:00 AM\n10:20 AM\n11:00 AM\n11:20 AM"
        ),
    ),
    "wrapped-values": (
        column_page(
            "Wrapped values",
            '<div class="row narrow">'
            + lines("07:40-08:20")
            + lines("09:00-09:40")
            + "</div>",
        ),
        "07:40-08:20\n09:00-09:40",
    ),
    "reordered": (
        column_page(
            "Reordered",
            row(
                slots("07:40", "08:00"),
                slots("09:00", "09:20"),
                style="flex-direction:row-reverse",
            )
            + '<div class="row"><div style="order:2">'
            + '<button type="button">10:00</button><button type="button">10:20</button>'
            + '</div><div style="order:1">'
            + '<button type="button">11:00</button><button type="button">11:20</button>'
            + "</div></div>",
        ),
        "07:40\n08:00\n09:00\n09:20\n10:00\n10:20\n11:00\n11:20",
    ),
}

TEXT_BUTTONS = (
    "<html><head><title>Text buttons</title></head><body>"
    "<p>Edit the note.</p>"
    '<div><button type="button">Bold</button>'
    '<button type="button" aria-label="Italic">Italic</button>'
    '<button type="button" style="text-transform:uppercase">Underline</button>'
    '<input type="submit" value="Save"> <a href="plain.html">Cancel</a></div>'
    "</body></html>"
)

FIELDS = (
    "<html><head><title>Fields</title></head><body><form>"
    '<p><label for="name">Name</label>'
    '<input id="name" placeholder="Raphael Giraud" value="Ada Lovelace"></p>'
    '<p><label for="nick">Nickname</label><input id="nick" placeholder="Raph"></p>'
    '<p><label for="age">Age</label>'
    '<input id="age" type="number" placeholder="21"></p>'
    '<p><label for="years">Years</label>'
    '<input id="years" type="number" placeholder="3" value="7"></p>'
    '<p><label for="intro">Introduction</label>'
    '<textarea id="intro" placeholder="Hey, I am Raph">Hello\nthere</textarea></p>'
    '<p><label for="bio">Bio</label>'
    '<textarea id="bio" placeholder="Tell us more"></textarea></p>'
    '<p><input id="email" placeholder="Email"></p>'
    '<p><label for="secret">Password</label><input id="secret" type="password" '
    'placeholder="Secret" value="hunter2"></p>'
    '<p><input type="radio" name="plan" id="full" checked>'
    '<label for="full">Full</label> '
    '<input type="radio" name="plan" id="part"><label for="part">Part-time</label>'
    '</p><p><label><input type="checkbox" checked> Remember me</label></p>'
    '<p><label for="country">Country</label><select id="country">'
    "<option>France</option><option selected>Spain</option></select></p>"
    '<div contenteditable="true" role="textbox" aria-label="Notes"></div>'
    "</form></body></html>"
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

UNSAVED = (
    '<meta charset="utf-8"><h1>Decorative</h1>'
    '<p><img src="dot.png" width="8" height="8">No alt</p>'
    '<p><img src="dot.png" alt="" width="8" height="8">Empty alt</p>'
    '<p><img src="dot.png" alt="Swirl" role="presentation" width="8" height="8">'
    "Presented</p>"
    '<p><img src="dot.png" alt="Hidden" aria-hidden="true" width="8" height="8">'
    "Hidden</p>"
    '<p><span role="img" aria-label="Thumbs up">\N{THUMBS UP SIGN}</span> Liked</p>'
    "<figure><pre>print(1)</pre><figcaption>Listing 1</figcaption></figure>"
)


CROSS_ORIGIN_BOX = (
    "<html><body><label>"
    '<input id="box" type="checkbox" style="width:28px;height:28px">'
    ' I am not a robot</label><p id="status">unchecked</p><script>'
    "document.getElementById('box').addEventListener('change',event=>{"
    "document.getElementById('status').textContent="
    "event.target.checked?'robot checked':'unchecked';});"
    "</script></body></html>"
)


def marker_ref(content: str, label: str) -> str:
    match = re.search(rf"{re.escape(label)} \[(@e\d+)[^\]]*\]", content)
    if match is None:
        raise AssertionError(f"no marker for {label!r} in {content!r}")
    return match.group(1)


@engine_neutral
class LiveReadRefTests(InProcessLiveHarness, unittest.TestCase):
    def fixture_url(self, name: str, source: str) -> str:
        (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def test_refs_from_read_act_on_the_marked_elements(self) -> None:
        catalog_url = self.fixture_url("catalog.html", CATALOG)
        self.fixture_url("catalog-2.html", CATALOG_TWO)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", catalog_url)

            content = str(self.session_result(session, "read")["content"])
            self.assertIn("Name [@e", content)
            self.assertRegex(content, r"Name \[@e\d+ textbox empty\]")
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

    def test_a_snapshot_lists_a_read_ref_under_the_same_ref(self) -> None:
        catalog_url = self.fixture_url("catalog.html", CATALOG)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", catalog_url)

            content = str(self.session_result(session, "read")["content"])
            next_ref = marker_ref(content, "Next page")
            self.assertEqual(
                {"content": "Next page"},
                self.session_result(session, "get", "text", next_ref),
            )
            snapshot = str(self.session_result(session, "snapshot")["content"])
            self.assertIn(
                f'link "Next page" [ref={next_ref.removeprefix("@")}]', snapshot
            )
            self.assertEqual(
                {"content": "Next page"},
                self.session_result(session, "get", "text", next_ref),
            )

    def test_scoped_read_marks_only_the_refs_within_the_element(self) -> None:
        catalog_url = self.fixture_url("catalog.html", CATALOG)
        self.fixture_url("catalog-2.html", CATALOG_TWO)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", catalog_url)

            navigation = cast(
                "list[dict[str, str]]",
                self.session_result(
                    session, "find", "role", "navigation", "--name", "Pages"
                )["matches"],
            )[0]["ref"]
            scoped = str(self.session_result(session, "read", navigation)["content"])
            self.assertRegex(scoped, r"^Next page \[@e\d+\]$")
            self.session_result(session, "click", marker_ref(scoped, "Next page"))
            self.session_result(session, "wait", "--text", "Showing page 2 of 2.")

    def test_inline_markers_use_visible_text_or_the_accessible_name(self) -> None:
        inline_url = self.fixture_url("inline.html", INLINE)
        self.fixture_url("catalog-2.html", CATALOG_TWO)
        self.fixture_url("plain.html", PLAIN)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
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
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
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
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", buttons_url)

            self.assertEqual(
                {
                    "content": "Edit the note.\nBold [@e1] Italic [@e2] "
                    "UNDERLINE [@e3] Save [@e4] Cancel [@e5]"
                },
                self.session_result(session, "read"),
            )

    def test_fields_read_with_their_current_values_not_placeholders(self) -> None:
        fields_url = self.fixture_url("fields.html", FIELDS)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", fields_url)

            content = str(self.session_result(session, "read")["content"])
            self.assertRegex(
                content,
                r'^Name \[@e\d+ textbox value "Ada Lovelace"\]\n'
                r"Nickname \[@e\d+ textbox empty\]\n"
                r"Age \[@e\d+ spinbutton empty\]\n"
                r'Years \[@e\d+ spinbutton value "7"\]\n'
                r'Introduction \[@e\d+ textbox value "Hello\\nthere"\]\n'
                r"Bio \[@e\d+ textbox empty\]\n"
                r'\[@e\d+ textbox placeholder "Email" empty\]\n'
                r"Password \[@e\d+ textbox\]\n"
                r"\[@e\d+ radio checked\] Full \[@e\d+ radio\] Part-time\n"
                r"\[@e\d+ checkbox checked\] Remember me\n"
                r'Country \[@e\d+ combobox value "Spain"\]\n'
                r"Notes \[@e\d+ textbox empty\]$",
            )
            for hidden in ("Raphael", "Raph", "21", "Hey", "Tell us", "Secret"):
                self.assertNotIn(hidden, content)
            self.assertNotIn("hunter2", content)

            self.session_result(session, "fill", marker_ref(content, "Nickname"), "Ada")
            part_time = re.findall(r"\[(@e\d+) radio", content)[1]
            self.session_result(session, "click", part_time)
            refreshed = str(self.session_result(session, "read")["content"])
            self.assertRegex(refreshed, r'\nNickname \[@e\d+ textbox value "Ada"\]\n')
            self.assertRegex(
                refreshed, r"\n\[@e\d+ radio\] Full \[@e\d+ radio checked\] Part-time\n"
            )

    def test_text_without_interactive_elements_reads_as_before(self) -> None:
        plain_url = self.fixture_url("plain.html", PLAIN)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", plain_url)
            snapshot = str(self.session_result(session, "snapshot")["content"])
            before = self.session_result(session, "find", "role", "heading")
            heading_ref = cast("list[dict[str, str]]", before["matches"])[0]["ref"]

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

    def test_decorative_images_and_figures_without_media_read_as_before(
        self,
    ) -> None:
        (self.root / "fixture-pages" / "dot.png").write_bytes(
            png_image(8, 8, (10, 20, 30))
        )
        alone = self.fixture_url("unsaved.html", f"<html><body>{UNSAVED}</body></html>")
        beside = self.fixture_url(
            "unsaved-link.html",
            f'<html><body>{UNSAVED}<p><a href="plain.html">Next</a></p></body></html>',
        )
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", alone)
            first = self.session_result(session, "read")
            self.session_result(session, "open", beside)
            second = self.session_result(session, "read")

        text = (
            "Decorative\nNo alt\nEmpty alt\nPresented\nHidden\n"
            "\N{THUMBS UP SIGN} Liked\nprint(1)\nListing 1"
        )
        self.assertEqual({"content": text}, first)
        self.assertEqual({"content": f"{text}\nNext [@e1]"}, second)

    def test_media_inside_figures_and_beside_caption_links_are_marked_once(
        self,
    ) -> None:
        (self.root / "fixture-pages" / "dot.png").write_bytes(
            png_image(40, 40, (10, 20, 30))
        )
        url = self.fixture_url(
            "figures.html",
            "<html><body>"
            '<figure aria-label="Dock photo">'
            '<img src="dot.png" alt="Dock" width="40" height="40">'
            '<figcaption>Dock at <a href="plain.html">noon</a></figcaption></figure>'
            '<figure aria-label="Chart by Ada"><canvas width="40" height="40"></canvas>'
            '<figcaption>Chart by <a href="plain.html">Ada</a></figcaption></figure>'
            '<p><a href="plain.html">'
            '<img src="dot.png" alt="Home" width="40" height="40"></a></p>'
            "</body></html>",
        )
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", url)
            content = self.session_result(session, "read")
            kinds = [
                self.session_result(session, "save", ref)["kind"]
                for ref in ("@e1", "@e4", "@e5")
            ]

        self.assertEqual(
            {
                "content": "Dock [@e1]\nDock at noon [@e2]\n"
                "Chart by Ada [@e3] [@e4]\nHome [@e5]"
            },
            content,
        )
        self.assertEqual(["image", "canvas", "image"], kinds)

    def test_line_breaks_and_blocks_in_inline_elements_keep_their_lines(
        self,
    ) -> None:
        breaks_url = self.fixture_url("breaks.html", LINE_BREAKS)
        held_url = self.fixture_url("held.html", HELD_BLOCKS)
        self.fixture_url("plain.html", PLAIN)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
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
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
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
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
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

    def test_side_by_side_columns_read_as_one_line_with_or_without_controls(
        self,
    ) -> None:
        agenda_url = self.fixture_url("agenda.html", AGENDA)
        text_agenda_url = self.fixture_url(
            "text-agenda.html", AS_TEXT.sub(r"<\1span>", AGENDA)
        )
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", agenda_url)

            content = str(self.session_result(session, "read")["content"])
            columns = r" \| ".join(
                " ".join(rf"{slot} \[@e\d+\]" for slot in column)
                for column in AGENDA_SLOTS
            )
            self.assertRegex(
                content,
                rf"^Agenda\nDim\. 15/11\nLun\. 16/11\nMar\. 17/11\n"
                rf"Mer\. 18/11\n{columns}\nOther dates$",
            )
            plain = re.sub(r" \[@e\d+\]", "", content)
            self.session_result(session, "open", text_agenda_url)
            self.assertEqual({"content": plain}, self.session_result(session, "read"))
            [fetched] = cast(
                "list[dict[str, object]]",
                self.session_result(session, "fetch", text_agenda_url)["pages"],
            )
            self.assertEqual(plain, fetched["content"])

    def test_wrapped_columns_read_one_line_per_visual_row(self) -> None:
        week_url = self.fixture_url("week.html", WEEK)
        rows = (
            " | ".join(" ".join(day) for day in WEEK_DAYS[:3]),
            " | ".join(" ".join(day) for day in WEEK_DAYS[3:]),
        )
        expected = "\n".join(("Week", *rows))
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", week_url)

            self.assertEqual(
                {"content": expected}, self.session_result(session, "read")
            )
            [fetched] = cast(
                "list[dict[str, object]]",
                self.session_result(session, "fetch", week_url)["pages"],
            )
            self.assertEqual(expected, fetched["content"])

    def test_repeated_and_unplaced_column_text_reads_exactly_once(self) -> None:
        slots_url = self.fixture_url("repeated.html", REPEATED_SLOTS)
        text_slots_url = self.fixture_url(
            "text-repeated.html", AS_TEXT.sub(r"<\1span>", REPEATED_SLOTS)
        )
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", slots_url)
            marked = re.sub(
                r" \[@e\d+\]", "", str(self.session_result(session, "read")["content"])
            )
            self.session_result(session, "open", text_slots_url)
            plain = str(self.session_result(session, "read")["content"])
            [fetched] = cast(
                "list[dict[str, object]]",
                self.session_result(session, "fetch", text_slots_url)["pages"],
            )
            for content in (marked, plain, str(fetched["content"])):
                with self.subTest(content=content):
                    self.assertEqual(
                        REPEATED_SLOT_COUNTS,
                        {value: content.count(value) for value in REPEATED_SLOT_COUNTS},
                    )
                    self.assertIn("09:00 | 09:00 09:40 | 18/11 09:00 10:20", content)
                    self.assertIn("08:00\n08:20\n12:00\n14:00\n14:20", content)

    def assert_column_readings(self, cases: dict[str, tuple[str, str]]) -> None:
        plain_url = self.fixture_url("plain.html", PLAIN)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", plain_url)
            for name, (page, expected) in cases.items():
                with self.subTest(name):
                    page_url = self.fixture_url(f"{name}.html", page)
                    text_url = self.fixture_url(
                        f"text-{name}.html", AS_TEXT.sub(r"<\1span>", page)
                    )
                    self.session_result(session, "open", page_url)
                    marked = str(self.session_result(session, "read")["content"])
                    refs = [int(ref) for ref in re.findall(r" \[@e(\d+)\]", marked)]
                    self.assertEqual(sorted(set(refs)), refs)
                    self.assertEqual(
                        len(re.findall(r"<(?:button|a)\b", page)), len(refs)
                    )
                    self.assertEqual(expected, re.sub(r" \[@e\d+\]", "", marked))
                    self.session_result(session, "open", text_url)
                    self.assertEqual(
                        {"content": expected}, self.session_result(session, "read")
                    )
                    [fetched] = cast(
                        "list[dict[str, object]]",
                        self.session_result(session, "fetch", text_url)["pages"],
                    )
                    self.assertEqual(expected, fetched["content"])

    def test_columns_of_short_numeric_values_join_once_and_in_place(self) -> None:
        self.assert_column_readings(JOINED_COLUMNS)

    def test_rows_outside_the_column_rule_keep_their_reading(self) -> None:
        self.assert_column_readings(UNJOINED_COLUMNS)

    def test_rows_of_lines_cells_and_cards_keep_their_reading(self) -> None:
        layouts_url = self.fixture_url("layouts.html", UNCHANGED_LAYOUTS)
        text_layouts_url = self.fixture_url(
            "text-layouts.html", AS_TEXT.sub(r"<\1span>", UNCHANGED_LAYOUTS)
        )
        self.fixture_url("plain.html", PLAIN)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", layouts_url)
            content = str(self.session_result(session, "read")["content"])
            self.assertEqual(layout_reading("\n"), re.sub(r" \[@e\d+\]", "", content))
            self.session_result(session, "open", text_layouts_url)
            self.assertEqual(
                {"content": layout_reading("\n\n")},
                self.session_result(session, "read"),
            )
            [fetched] = cast(
                "list[dict[str, object]]",
                self.session_result(session, "fetch", text_layouts_url)["pages"],
            )
            self.assertEqual(layout_reading("\n\n"), fetched["content"])

    def test_find_text_lists_the_text_around_each_match(self) -> None:
        find_url = self.fixture_url("find.html", FIND_TEXT)
        self.fixture_url("plain.html", PLAIN)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", find_url)

            delivery = self.session_result(session, "find", "text", "two days")
            refunds = self.session_result(session, "find", "text", "Refunds within")

            self.assertEqual(
                [("listitem", None, "Delivery in two days")],
                [
                    (match["role"], match["name"], match["text"])
                    for match in cast("list[dict[str, object]]", delivery["matches"])
                ],
            )
            (paragraph,) = cast("list[dict[str, object]]", refunds["matches"])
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
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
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
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", self.pages.rich_url)
            self.session_result(session, "wait", "--text", "frames ready")

            content = str(self.session_result(session, "read")["content"])
            action_ref = marker_ref(content, "Child action")
            self.assertRegex(content, r"\[frame 1\]\nChild action \[@e\d+\]\n")
            self.session_result(session, "click", action_ref)
            self.session_result(session, "wait", "--text", "child clicked")

    def test_a_checkbox_in_a_cross_origin_frame_after_a_shadow_frame_is_marked(
        self,
    ) -> None:
        frame_url = self.fixture_url("robot-box.html", CROSS_ORIGIN_BOX).replace(
            "//127.0.0.1:", "//localhost:"
        )
        gate_url = self.fixture_url(
            "robot-gate.html",
            "<html><head><title>Gate</title></head><body><p>Prove it.</p>"
            '<div id="widget"></div>'
            f'<iframe width="320" height="120" src="{frame_url}"></iframe><script>'
            "document.getElementById('widget').attachShadow({mode:'open'})"
            ".innerHTML='<iframe srcdoc=\"<button>Shadow widget</button>\"></iframe>';"
            "</script></body></html>",
        )
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", gate_url)
            self.session_result(session, "wait", "--text", "unchecked")

            content = str(self.session_result(session, "read")["content"])
            box = re.search(r"\[(@e\d+) checkbox\] I am not a robot", content)
            if box is None:
                self.fail(content)
            self.session_result(session, "click", box.group(1))
            self.session_result(session, "wait", "--text", "robot checked")


if __name__ == "__main__":
    unittest.main()
