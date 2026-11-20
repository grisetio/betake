from __future__ import annotations

import json
import threading
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Self, cast

from benchmark.checks import Evidence, judge_all
from benchmark.server import FixtureServer
from benchmark.tasks import KNOWN_TASKS
from benchmark.visual_fixtures import (
    CONFIGURATOR_DATA_PATH,
    CONFIGURATOR_PATH,
    DEFAULT_PAINT,
    DEFAULT_TRIM,
    configuration_total,
)
from betake.page_data import REDACTED
from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import engine_neutral
from tests.paper_site import (
    CSRF_TOKEN,
    LANDING_PATH,
    PAPER_AUTHORS,
    PAPER_PATH,
    PaperSite,
)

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
HELD_PAGE = b"""<!doctype html><html><head><title>Late chart</title></head>
<body><h1>Late chart</h1><script>
fetch('/held.json').then((response) => response.json())
  .then((rows) => { document.body.dataset.rows = String(rows.length); });
</script></body></html>
"""
HELD_ROWS = b'[{"month": "June", "visitors": 4210}]'
HELD_SECONDS = 60.0


class HeldJson:
    def __init__(self) -> None:
        self.requested = threading.Event()
        self.released = threading.Event()
        held = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def do_GET(self) -> None:
                if self.path.startswith("/held.json"):
                    held.requested.set()
                    _ = held.released.wait(HELD_SECONDS)
                    body, kind = HELD_ROWS, "application/json"
                else:
                    body, kind = HELD_PAGE, "text/html; charset=utf-8"
                self.send_response(200)
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                _ = self.wfile.write(body)

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def page_url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}/chart"

    def hold(self) -> None:
        self.requested.clear()
        self.released.clear()

    def release_after(self, seconds: float) -> threading.Timer:
        timer = threading.Timer(seconds, self.released.set)
        timer.start()
        return timer

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self.released.set()
        self._server.shutdown()
        self._server.server_close()
        self._thread.join()


@engine_neutral
class LivePageDataTests(InProcessLiveHarness, unittest.TestCase):
    @contextmanager
    def browsing(self) -> Iterator[tuple[FixtureServer, str]]:
        with (
            FixtureServer() as server,
            RunningBroker(self.in_process_broker(), start_browser=False),
        ):
            self.start_browser()
            yield server, self.session_name()
            self.stop_browser()

    def data(self, session: str, *arguments: str) -> str:
        return cast("str", self.session_result(session, "data", *arguments)["content"])

    def test_a_configurator_is_answered_from_the_prices_it_loaded(self) -> None:
        with self.browsing() as (server, session):
            self.session_result(
                session, "tab", "new", server.base_url + CONFIGURATOR_PATH
            )
            total = configuration_total(DEFAULT_TRIM, DEFAULT_PAINT)
            self.session_result(session, "wait", "--text", f"Total ${total:,}")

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

    def test_data_right_after_open_sees_a_json_response_still_loading(self) -> None:
        with HeldJson() as held, self.browsing() as (_, session):
            self.session_result(session, "tab", "new", self.pages.index_url)
            held.hold()
            self.session_result(session, "open", held.page_url)
            self.assertTrue(held.requested.wait(HELD_SECONDS))

            loading = self.data(session)
            held.released.set()
            listed = self.data(session)

            held.hold()
            self.session_result(session, "open", held.page_url + "?again")
            timer = held.release_after(0.5)
            waited = self.data(session)
            timer.join()

        self.assertNotIn(" response ", loading)
        self.assertRegex(loading, r"\b1 request that may return JSON is still loading")
        self.assertIn("run data again", loading)
        held_rows = r"/held\.json \S+ B: \[1\] of \{month, visitors\}$"
        self.assertRegex(listed, r"(?m)^r\d+ response \S+" + held_rows)
        self.assertNotIn("still loading", listed)
        self.assertRegex(waited, r"(?m)^r\d+ response \S+" + held_rows)
        self.assertNotIn("still loading", waited)

    def test_meta_tags_are_read_by_name_without_a_request(self) -> None:
        with PaperSite() as site, self.browsing() as (_, session):
            self.session_result(session, "tab", "new", site.url(LANDING_PATH))
            served = site.served.copy()

            listing = self.data(session)
            whole = self.data(session, "m1")
            pdf_url = self.data(session, "m1", "--path", "citation_pdf_url")
            authors = self.data(session, "m1", "--path", "citation_author")

            self.assertEqual(served, site.served)
        self.assertRegex(
            listing,
            r"(?m)^m1 meta names \d+ B: \{citation_title, citation_author\[2\], "
            r"citation_pdf_url, csrf-token\}$",
        )
        self.assertEqual(
            f"m1 $.citation_pdf_url\n{json.dumps(site.url(PAPER_PATH))}\n", pdf_url
        )
        self.assertEqual(list(PAPER_AUTHORS), json.loads(authors.split("\n", 1)[1]))
        self.assertIn(f'"csrf-token": "{REDACTED}"', whole)
        self.assertNotIn(CSRF_TOKEN, whole)
        self.assertNotIn("og:type", whole)


if __name__ == "__main__":
    unittest.main()
