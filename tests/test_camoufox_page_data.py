from __future__ import annotations

import json
import os
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from typing import cast

from benchmark.checks import Evidence, judge_all
from benchmark.server import FixtureServer
from benchmark.tasks import KNOWN_TASKS
from benchmark.visual_fixtures import CONFIGURATOR_DATA_PATH, CONFIGURATOR_PATH
from live_web.page_data import REDACTED
from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness

TOKEN_SENTINEL = "tok-sentinel-51b7"
QUERY_SENTINEL = "query-sentinel-9e02"
EMBEDDED_PAGE = """<!doctype html><html><head><title>Embedded data</title>
<script type="application/ld+json">{"@type": "Product", "name": "Harbor Kettle",
"offers": {"price": "38.00", "priceCurrency": "EUR"}}</script>
<script id="__NEXT_DATA__" type="application/json">{"props": {"pageProps":
{"stock": 12, "csrfToken": "csrf-sentinel"}}}</script>
<script>window.__APP_STATE__ = {"cart": {"items": 3}};</script>
<script>
const originalText = Response.prototype.text;
let touched = 0;
const mark = () => { touched += 1; document.title = 'touched ' + touched; };
const watch = (owner, name) => {
  const original = owner[name];
  owner[name] = function (...args) { mark(); return original.apply(this, args); };
};
watch(Document.prototype, 'querySelectorAll');
watch(Document.prototype, 'getElementsByTagName');
watch(Element.prototype, 'getAttribute');
for (const name of ['text', 'json', 'clone', 'arrayBuffer', 'blob']) {
  watch(Response.prototype, name);
}
const text = Object.getOwnPropertyDescriptor(Node.prototype, 'textContent');
Object.defineProperty(Node.prototype, 'textContent', {
  configurable: true,
  get() { mark(); return text.get.call(this); },
  set(value) { text.set.call(this, value); },
});
fetch('prices.json?access_token=__QUERY__')
  .then((response) => originalText.call(response))
  .then(() => { document.body.dataset.loaded = 'yes'; });
</script></head><body><h1>Kettle</h1></body></html>
"""
PRICES = {"kettle": {"price": 38, "sessionToken": TOKEN_SENTINEL}}


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox page data tests",
)
class CamoufoxPageDataTests(CamoufoxLiveHarness, unittest.TestCase):
    @contextmanager
    def browsing(self) -> Iterator[tuple[FixtureServer, str]]:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with (
            FixtureServer() as server,
            RunningBroker(self.broker(), start_browser=False),
        ):
            self.start_browser(admin_path)
            yield server, self.session_name()
            self.stop_browser(admin_path)

    def data(self, session: str, *arguments: str) -> str:
        return cast("str", self.session_result(session, "data", *arguments)["content"])

    def test_a_configurator_is_answered_from_the_prices_it_loaded(self) -> None:
        with self.browsing() as (server, session):
            self.session_result(
                session, "tab", "new", server.base_url + CONFIGURATOR_PATH
            )
            self.session_result(session, "wait", "--text", "Total")

            listing = self.data(session)
            answer = self.data(session, "--find", "^price$")

            data_url = server.base_url + CONFIGURATOR_DATA_PATH
            self.assertRegex(
                listing,
                rf"(?m)^r\d+ response {data_url} \S+ \S?B: "
                r"\{car, trims\[3\], paints\[5\], default\{2\}\}$",
            )
            source = listing.split(" ", 1)[0]
            paints = json.loads(
                self.data(session, source, "--path", "$.paints").split("\n", 1)[1]
            )
            self.assertEqual(5, len(paints))
            task = next(
                task for task in KNOWN_TASKS if task.id == "configurator-paints"
            )
            submissions, requests = server.site.snapshot()
            passed, failures = judge_all(
                task.checks, Evidence(answer, submissions, requests)
            )
            self.assertTrue(passed, (failures, answer))
            self.assertEqual(
                1, requests.count(f"GET {CONFIGURATOR_DATA_PATH}"), requests
            )

            self.session_result(session, "open", self.pages.index_url)

            self.assertNotIn(" response ", self.data(session))

    def test_embedded_data_is_read_without_the_page_noticing(self) -> None:
        pages = self.root / "fixture-pages"
        (pages / "embedded.html").write_text(
            EMBEDDED_PAGE.replace("__QUERY__", QUERY_SENTINEL), encoding="utf-8"
        )
        (pages / "prices.json").write_text(json.dumps(PRICES), encoding="utf-8")
        url = self.pages.index_url.rsplit("/", 1)[0] + "/embedded.html"
        with self.browsing() as (_, session):
            self.session_result(session, "tab", "new", url)

            listing = self.data(session)
            found = self.data(session, "--find", "price|stock|items")
            title = self.session_result(session, "get", "title")["title"]

        self.assertEqual("Embedded data", title)
        self.assertRegex(listing, r"(?m)^r\d+ response \S+/prices\.json\?access_token=")
        self.assertIn(f"access_token={REDACTED}", listing)
        self.assertNotIn(QUERY_SENTINEL, listing)
        self.assertRegex(listing, r"(?m)^p1 json-ld Product ")
        self.assertRegex(listing, r"(?m)^p2 script #__NEXT_DATA__ ")
        self.assertRegex(listing, r"(?m)^p3 state __APP_STATE__ ")
        for line in (
            "$.kettle.price = 38",
            'p1 $.offers.price = "38.00"',
            "p2 $.props.pageProps.stock = 12",
            "p3 $.cart.items = 3",
        ):
            self.assertIn(line, found)
        self.assertIn(f'csrfToken: "{REDACTED}"', found)
        self.assertIn(f'sessionToken: "{REDACTED}"', found)
        self.assertNotIn(TOKEN_SENTINEL, found)
        self.assertNotIn("csrf-sentinel", found)


if __name__ == "__main__":
    unittest.main()
