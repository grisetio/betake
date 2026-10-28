from __future__ import annotations

import os
import unittest
from typing import cast

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness

LONG = (
    "<html><head><title>Long</title><style>"
    "body{margin:0;height:9000px;font-family:sans-serif}"
    "#editor{position:fixed;left:80px;top:80px;width:520px;height:420px;"
    "background:#fff;border:1px solid #333}"
    "#editor h2{height:60px;margin:0}"
    "#inner{height:340px;overflow:auto}#inner div{height:1400px}"
    "#status{position:fixed;right:10px;bottom:10px}"
    "</style></head><body>"
    '<div id="editor" role="dialog" aria-label="Editor"><h2>Editor</h2>'
    '<div id="inner"><div>inner content</div></div></div>'
    '<p id="status">long ready</p>'
    "<script>"
    "const inner=document.getElementById('inner');"
    "inner.addEventListener('scroll',()=>{"
    "document.getElementById('status').textContent='inner '+inner.scrollTop;});"
    "</script></body></html>"
)

SHORT = (
    "<html><head><title>Short</title><style>body{margin:0}"
    "#locked{width:200px;height:100px;overflow:hidden}#locked div{height:600px}"
    "</style></head><body>"
    '<div id="locked" role="region" aria-label="Locked"><div>locked</div></div>'
    '<p id="status">long ready</p></body></html>'
)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox scroll tests",
)
class CamoufoxScrollTests(CamoufoxLiveHarness, unittest.TestCase):
    def opened(self, name: str, source: str) -> str:
        (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        url = self.pages.index_url.rsplit("/", 1)[0] + "/" + name
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        self.start_browser(admin_path)
        session = self.session_name()
        self.session_result(session, "tab", "new", url)
        self.session_result(session, "wait", "--text", "long ready")
        return session

    def ref_of(self, session: str, role: str, name: str) -> str:
        found = self.session_result(session, "find", "role", role, "--name", name)
        matches = cast("list[dict[str, object]]", found["matches"])
        self.assertEqual(1, len(matches), matches)
        return str(matches[0]["ref"])

    def test_a_long_scroll_moves_its_whole_distance_and_stops_at_the_top(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.opened("long.html", LONG)

            down = self.session_result(session, "scroll", "down", "3000")
            up = self.session_result(session, "scroll", "up", "4000")
            plain = self.cli(session, "scroll", "up", "500")

        self.assertEqual([0, 3000], down["scrolled"])
        self.assertEqual({"direction": "down", "moved": 3000}, down["scroll"])
        self.assertEqual([0, -3000], up["scrolled"])
        self.assertEqual(
            {"direction": "up", "moved": 3000, "asked": 4000, "stop": "edge"},
            up["scroll"],
        )
        self.assertEqual(0, plain.returncode, plain.stderr)
        self.assertEqual(
            "did not scroll up: already at the top\nno interactive changes\n",
            plain.stdout,
        )

    def test_a_dialog_scroll_moves_the_inner_area_that_holds_its_content(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.opened("long.html", LONG)
            editor = self.ref_of(session, "dialog", "Editor")

            inner = self.session_result(session, "scroll", editor, "down", "400")
            self.session_result(session, "wait", "--text", "inner 400")
            past_end = self.session_result(session, "scroll", editor, "down", "2000")

        self.assertNotIn("scrolled", inner)
        self.assertEqual({"direction": "down", "moved": 400}, inner["scroll"])
        self.assertNotIn("scrolled", past_end)
        self.assertEqual(
            {"direction": "down", "moved": 660, "asked": 2000, "stop": "edge"},
            past_end["scroll"],
        )

    def test_a_scroll_where_nothing_can_scroll_says_so(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.opened("short.html", SHORT)
            locked = self.ref_of(session, "region", "Locked")

            refused = self.session_result(session, "scroll", locked, "down", "200")

        self.assertEqual(
            {
                "changed": False,
                "scroll": {
                    "direction": "down",
                    "moved": 0,
                    "asked": 200,
                    "stop": "unscrollable",
                },
            },
            refused,
        )


if __name__ == "__main__":
    unittest.main()
