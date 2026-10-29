from __future__ import annotations

import os
import time
import unittest
from typing import cast

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness, snapshot_ref

PAGES = {
    "home.html": (
        "<html><head><title>Home</title></head><body><p>home ready</p>"
        '<a href="landing.html">Next page</a> '
        '<button type="button" id="sign-in">Sign in</button>'
        "<script>document.getElementById('sign-in').addEventListener('click',"
        "()=>{window.open('signin.html','_blank');});</script></body></html>"
    ),
    "landing.html": (
        "<html><head><title>Landing</title></head><body><p>landing ready</p>"
        "</body></html>"
    ),
    "signin.html": (
        "<html><head><title>Sign in</title></head><body><p>signing in</p>"
        "<script>setTimeout(()=>{location.href='signed-in.html';},500);</script>"
        "</body></html>"
    ),
    "signed-in.html": (
        "<html><head><title>Signed in</title></head><body><p>signed in</p>"
        "</body></html>"
    ),
}


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox tab list tests",
)
class CamoufoxTabListTests(CamoufoxLiveHarness, unittest.TestCase):
    def fixture_url(self, name: str) -> str:
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def tabs(self, session: str) -> list[dict[str, object]]:
        return cast(
            "list[dict[str, object]]",
            self.session_result(session, "tab", "list")["tabs"],
        )

    def listed_current(self, session: str) -> tuple[object, object]:
        current = next(tab for tab in self.tabs(session) if tab["current"])
        return current["url"], current["title"]

    def test_tab_list_follows_a_click_and_a_pop_up_that_navigates_itself(
        self,
    ) -> None:
        for name, source in PAGES.items():
            (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            opener = self.session_result(
                session, "tab", "new", self.fixture_url("home.html")
            )
            self.session_result(session, "wait", "--text", "home ready")
            content = cast(
                "str", self.session_result(session, "snapshot", "-i")["content"]
            )

            self.session_result(
                session, "click", f"@{snapshot_ref(content, 'button "Sign in"')}"
            )
            deadline = time.monotonic() + 10
            popup = None
            while popup is None and time.monotonic() < deadline:
                popup = next(
                    (
                        tab["tab_id"]
                        for tab in self.tabs(session)
                        if tab["tab_id"] != opener["tab_id"]
                    ),
                    None,
                )
                time.sleep(0.05)
            self.assertIsNotNone(popup)
            self.session_result(session, "tab", "select", str(popup))
            self.session_result(session, "wait", "--url", "*/signed-in.html")
            self.session_result(session, "wait", "--text", "signed in")

            self.assertEqual(
                (self.session_result(session, "get", "url")["url"], "Signed in"),
                self.listed_current(session),
            )
            self.assertEqual(
                self.fixture_url("signed-in.html"),
                self.session_result(session, "get", "url")["url"],
            )

            self.session_result(session, "tab", "select", str(opener["tab_id"]))
            content = cast(
                "str", self.session_result(session, "snapshot", "-i")["content"]
            )
            self.session_result(
                session, "click", f"@{snapshot_ref(content, 'link "Next page"')}"
            )
            self.session_result(session, "wait", "--text", "landing ready")

            self.assertEqual(
                (self.fixture_url("landing.html"), "Landing"),
                self.listed_current(session),
            )
            self.assertEqual(
                self.fixture_url("landing.html"),
                self.session_result(session, "get", "url")["url"],
            )
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
