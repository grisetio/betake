from __future__ import annotations

import os
import unittest

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness

HOPS = 12
HOP_DELAY_MS = 40
FILLER = "".join(f"<p>passing paragraph {line}</p>" for line in range(1500))
ROUNDS = 3


def hop_page(index: int) -> str:
    following = "arrived.html" if index + 1 == HOPS else f"hop-{index + 1}.html"
    return (
        f"<html><head><title>Hop {index}</title></head><body>{FILLER}"
        f"<script>setTimeout(()=>{{location.replace('{following}');}},"
        f"{HOP_DELAY_MS});</script></body></html>"
    )


PAGES = {
    **{f"hop-{index}.html": hop_page(index) for index in range(HOPS)},
    "arrived.html": (
        "<html><head><title>Arrived</title></head><body><p>arrived ready</p>"
        "</body></html>"
    ),
}


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox text wait tests",
)
class CamoufoxWaitTextTests(CamoufoxLiveHarness, unittest.TestCase):
    def fixture_url(self, name: str) -> str:
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def test_a_text_wait_follows_a_page_that_navigates_itself_to_the_text(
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
            for _ in range(ROUNDS):
                self.session_result(
                    session, "tab", "new", self.fixture_url("hop-0.html")
                )
                self.assertEqual(
                    {},
                    self.session_result(
                        session, "wait", "--text", "arrived ready", "--timeout", "30s"
                    ),
                )
                self.assertEqual(
                    self.fixture_url("arrived.html"),
                    self.session_result(session, "get", "url")["url"],
                )
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
