from __future__ import annotations

import json
import tempfile
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

from betake.broker import Broker
from betake.driver import (
    DriverEmbeddedScript,
    DriverJsonResponse,
    DriverMetaTag,
    DriverPageData,
    EmbeddedDataKind,
)
from betake.journal import SQLiteJournal
from betake.output_bounds import DEFAULT_CONTENT_BYTES
from betake.registry import CHANGE_REPORT_LIMITS
from tests.broker_client import (
    run_cli,
)
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    bytes_under,
    exported_logs,
)

SENTINEL = "trim-sentinel-7c41d2"
META_SENTINEL = "https://shop.test/meta-sentinel-58d1.pdf"
PRICES = {"trims": [{"id": "lr", "name": SENTINEL, "price": 48900}]}


def response(sequence: int, value: object, url: str) -> DriverJsonResponse:
    content = json.dumps(value).encode()
    return DriverJsonResponse(sequence, url, len(content), content)


class BrokerDataTests(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)
        self.driver = FakeDriver()
        self.driver.page_data_by_tab["tab-1"] = DriverPageData(
            (response(3, PRICES, "https://shop.test/api/prices"),),
            (
                DriverEmbeddedScript(
                    EmbeddedDataKind.JSON_LD,
                    "",
                    json.dumps({"@type": "Product", "name": "Atlas"}),
                ),
            ),
            meta=(DriverMetaTag("citation_pdf_url", META_SENTINEL),),
        )

    def tearDown(self) -> None:
        self._temporary.cleanup()

    @contextmanager
    def running(self) -> Iterator[None]:
        broker = Broker(
            self.root / "broker.sock",
            driver=self.driver,
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
        )
        with RunningBroker(broker):
            yield

    def plain(self, *arguments: str) -> str:
        completed = run_cli(self.root, arguments)
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        return completed.stdout

    def test_data_lists_sources_after_the_page_settles(self) -> None:
        with self.running():
            output = self.plain("data")

        prices = self.driver.page_data_by_tab["tab-1"].responses[0].size
        product = len(self.driver.page_data_by_tab["tab-1"].embedded[0].text)
        meta = len("citation_pdf_url" + META_SENTINEL)
        self.assertEqual(
            f"r3 response https://shop.test/api/prices {prices} B: {{trims[1]}}\n"
            f"p1 json-ld Product {product} B: {{@type, name}}\n"
            f"m1 meta names {meta} B: {{citation_pdf_url}}\n",
            output,
        )
        self.assertIn(
            (
                "tab-1",
                CHANGE_REPORT_LIMITS.quiet_ms,
                CHANGE_REPORT_LIMITS.settle_ms,
            ),
            self.driver.settle_calls,
        )

    def test_data_says_how_many_requests_are_still_loading(self) -> None:
        self.driver.page_data_by_tab["tab-1"] = DriverPageData((), (), loading=1)
        with self.running():
            output = self.plain("data")

        self.assertEqual(
            "no data yet: the page has received no JSON responses and embeds no "
            "JSON data or meta tags, but 1 request that may return JSON is still "
            "loading; run data again\n",
            output,
        )

    def test_find_and_path_read_values_from_a_source(self) -> None:
        with self.running():
            found = self.plain("data", "--find", "price")
            value = self.plain("data", "r3", "--path", "$.trims[0].price")

        self.assertEqual(
            f'r3 $.trims[0].price = 48900 (id: "lr", name: "{SENTINEL}")\n', found
        )
        self.assertEqual("r3 $.trims[0].price\n48900\n", value)

    def test_an_unknown_source_fails_with_its_recovery(self) -> None:
        with self.running():
            completed = run_cli(self.root, ("data", "r9", "--json"))

        payload = json.loads(completed.stdout)
        self.assertEqual("not_found", payload["error"]["code"], payload)
        self.assertIn("run data", payload["error"]["detail"])

    def test_a_path_needs_a_source_and_a_valid_form(self) -> None:
        for arguments in (
            ("data", "--path", "trims"),
            ("data", "r3", "--path", "$.trims[x]"),
            ("data", "r3", "--path", "trims", "--find", "x"),
        ):
            completed = run_cli(self.root, arguments)
            self.assertEqual(2, completed.returncode, arguments)

    def test_a_long_source_is_bounded_with_a_full_recovery(self) -> None:
        rows = [{"index": index, "label": "x" * 40} for index in range(800)]
        self.driver.page_data_by_tab["tab-1"] = DriverPageData(
            (response(1, rows, "https://shop.test/rows"),), ()
        )
        with self.running():
            completed = run_cli(self.root, ("data", "r1", "--json"))
            full = run_cli(self.root, ("data", "r1", "--full", "--json"))

        result = json.loads(completed.stdout)["result"]
        self.assertTrue(result["truncated"])
        self.assertLessEqual(result["returned_bytes"], DEFAULT_CONTENT_BYTES)
        self.assertIn("betake data SOURCE --full", result["recovery"])
        self.assertNotIn("truncated", json.loads(full.stdout)["result"])

    def test_page_data_never_reaches_the_journal(self) -> None:
        with self.running():
            self.plain("data")
            self.plain("data", "--find", SENTINEL)
            self.plain("data", "r3")
            self.plain("data", "m1", "--path", "citation_pdf_url")
        journal = b"".join(
            path.read_bytes()
            for path in (self.root / "journal").rglob("*")
            if path.is_file()
        )

        self.assertNotIn(SENTINEL.encode(), journal)
        self.assertNotIn(b"shop.test/api", journal)
        self.assertNotIn(b"meta-sentinel", journal)

    def test_page_data_reaches_no_record_in_the_broker_root_or_its_exports(
        self,
    ) -> None:
        with self.running():
            self.plain("data")
            self.plain("data", "--find", SENTINEL)
            self.plain("data", "r3")
            self.plain("data", "m1", "--path", "citation_pdf_url")
            exported = exported_logs(self.root)
            usage = self.plain("report", "usage").encode()

        records = exported + usage + bytes_under(self.root)
        self.assertIn(b"page.data", exported)
        for sentinel in (SENTINEL, "shop.test", "meta-sentinel", "Atlas"):
            with self.subTest(sentinel=sentinel):
                self.assertNotIn(sentinel.encode(), records)


if __name__ == "__main__":
    unittest.main()
