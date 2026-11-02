from __future__ import annotations

import re
import time
import unittest
from typing import TYPE_CHECKING, Final, cast

from tests.broker_test_support import RunningBroker
from tests.camoufox_live_support import CamoufoxLiveHarness, snapshot_ref
from tests.live_engines import Engine, engine_specific

if TYPE_CHECKING:
    _WorkflowBase = CamoufoxLiveHarness
else:
    _WorkflowBase = object

POLL_SECONDS: Final = 0.05
POP_UP_TIMEOUT_SECONDS: Final = 10.0
SCRIPTED_ON_FIREFOX: Final = (
    "FirefoxSizedPopUpTests in test_camoufox_firefox_popups opens the pop-up"
    " from a page script until #296 adds clicks"
)
OPENER_PAGE: Final = "shop.html"
POP_UP_PAGE: Final = "sign-in-window.html"
SIZED_POP_UP: Final = "320x240"
OPENER_SIZE: Final = re.compile(r"opener inner (\d+x\d+)")
OPENER_UNCHANGED: Final = "visibility visible, 0 changes"
SIZED_POP_UP_PAGES: Final = {
    OPENER_PAGE: (
        "<!doctype html><title>Shop</title>"
        '<p id="size"></p><p id="visibility"></p><p id="pop-up">no pop-up</p>'
        '<button id="open" type="button">Sign in with a pop-up</button><script>'
        "const visibility = document.getElementById('visibility');"
        "const status = document.getElementById('pop-up');"
        "document.getElementById('size').textContent ="
        " `opener inner ${innerWidth}x${innerHeight}`;"
        "let changes = 0;"
        "const show = () => { visibility.textContent ="
        " `visibility ${document.visibilityState}, ${changes} changes`; };"
        "document.addEventListener('visibilitychange', () => {"
        " changes += 1; show(); });"
        "show();"
        "const open = () => {"
        f" const opened = window.open('{POP_UP_PAGE}', 'sign-in',"
        " 'popup,width=320,height=240');"
        " status.textContent = 'pop-up open';"
        " const watch = setInterval(() => { if (opened.closed) {"
        " clearInterval(watch); status.textContent = 'pop-up closed'; } }, 50);"
        "};"
        "document.getElementById('open').addEventListener('click', open);"
        "if (location.hash === '#now') { open(); }"
        "</script>"
    ),
    POP_UP_PAGE: (
        '<!doctype html><title>Sign in</title><p id="size"></p><script>'
        "const size = document.getElementById('size');"
        "const show = () => { size.textContent = `inner ${innerWidth}x${innerHeight}"
        " ${window.opener ? 'with' : 'without'} opener`; };"
        "show(); addEventListener('resize', show);"
        "</script>"
    ),
    "elsewhere.html": "<!doctype html><title>Elsewhere</title><p>elsewhere</p>",
}


class SizedPopUpWorkflow(_WorkflowBase):
    def fixture_url(self, name: str) -> str:
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def tabs(self, session: str) -> list[dict[str, object]]:
        return cast(
            "list[dict[str, object]]",
            self.session_result(session, "tab", "list")["tabs"],
        )

    def open_sized_pop_up(self, session: str) -> str:
        raise NotImplementedError

    def pop_up_size(self, opener_size: str) -> str:
        raise NotImplementedError

    def opener_size(self, session: str, opener: str) -> str:
        content = cast(
            "str", self.session_result(session, "snapshot", "--tab", opener)["content"]
        )
        found = OPENER_SIZE.search(content)
        assert found is not None, content
        return found.group(1)

    def wait_for_pop_up(self, session: str) -> str:
        deadline = time.monotonic() + POP_UP_TIMEOUT_SECONDS
        while time.monotonic() < deadline:
            for tab in self.tabs(session):
                if tab["url"] == self.fixture_url(POP_UP_PAGE):
                    return str(tab["tab_id"])
            time.sleep(POLL_SECONDS)
        self.fail("the pop-up never entered the session's tab list")

    def test_a_sized_pop_up_opens_its_own_window_in_its_opener_session(
        self,
    ) -> None:
        for name, source in SIZED_POP_UP_PAGES.items():
            (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            owner = self.session_name("owner")
            other = self.session_name("other")
            other_tab = str(
                self.session_result(
                    other, "tab", "new", self.fixture_url("elsewhere.html")
                )["tab_id"]
            )
            opener = self.open_sized_pop_up(owner)
            popup = self.wait_for_pop_up(owner)

            size = self.pop_up_size(self.opener_size(owner, opener))
            self.session_result(
                owner, "wait", "--text", f"inner {size} with opener", "--tab", popup
            )
            self.session_result(
                owner, "wait", "--text", OPENER_UNCHANGED, "--tab", opener
            )
            self.assertEqual(
                [other_tab], [str(tab["tab_id"]) for tab in self.tabs(other)]
            )
            self.assertEqual(
                "not_found",
                self.session_error(other, "get", "url", "--tab", popup)["code"],
            )

            self.session_result(owner, "tab", "close", popup)
            self.session_result(
                owner, "wait", "--text", "pop-up closed", "--tab", opener
            )
            self.session_result(
                owner, "wait", "--text", OPENER_UNCHANGED, "--tab", opener
            )
            self.assertEqual([opener], [str(tab["tab_id"]) for tab in self.tabs(owner)])
            self.stop_browser()


@engine_specific(Engine.CAMOUFOX, covered_by=SCRIPTED_ON_FIREFOX)
class CamoufoxSizedPopUpTests(
    SizedPopUpWorkflow, CamoufoxLiveHarness, unittest.TestCase
):
    def open_sized_pop_up(self, session: str) -> str:
        opener = str(
            self.session_result(session, "tab", "new", self.fixture_url(OPENER_PAGE))[
                "tab_id"
            ]
        )
        content = cast("str", self.session_result(session, "snapshot", "-i")["content"])
        self.session_result(
            session,
            "click",
            f"@{snapshot_ref(content, 'button "Sign in with a pop-up"')}",
        )
        return opener

    def pop_up_size(self, opener_size: str) -> str:
        return opener_size


if __name__ == "__main__":
    unittest.main()
