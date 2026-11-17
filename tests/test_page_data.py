from __future__ import annotations

import json
import unittest

from betake.data_paths import format_path, parse_path
from betake.driver import (
    DriverEmbeddedScript,
    DriverJsonResponse,
    DriverMetaTag,
    EmbeddedDataKind,
)
from betake.page_data import (
    DATA_MATCH_LIMIT,
    REDACTED,
    DataLookupError,
    DataSource,
    embedded_sources,
    is_json_type,
    meta_sources,
    redacted_json,
    render_data,
    response_sources,
    safe_url,
)
from betake.page_scripts import embedded_scripts, meta_tags

PRICES = {
    "car": "Atlas GT",
    "trims": [
        {"id": "standard", "name": "Standard Range", "price": 41900},
        {"id": "long-range", "name": "Long Range", "price": 48900},
    ],
    "paints": [{"id": "ember", "name": "Ember Red", "hex": "#c0262d", "price": 1500}],
}


def captured(
    sequence: int, value: object, url: str = "https://a.test/p"
) -> DriverJsonResponse:
    content = redacted_json(json.dumps(value).encode())
    return DriverJsonResponse(sequence, url, len(content), content)


def sources(*values: object) -> list[DataSource]:
    return response_sources(
        [captured(index, value) for index, value in enumerate(values, 1)]
    )


def render(
    found: list[DataSource],
    source_id: str | None = None,
    *,
    find: str | None = None,
    path: str | None = None,
    full: bool = False,
    loading: int = 0,
) -> str:
    return render_data(
        found,
        source_id=source_id,
        find=find,
        path=path,
        full=full,
        loading=loading,
    )


class JsonTypeTests(unittest.TestCase):
    def test_only_json_media_types_are_kept(self) -> None:
        for declared in (
            "application/json",
            "application/json; charset=utf-8",
            "Text/JSON",
            "application/vnd.api+json",
            "application/ld+json",
        ):
            self.assertTrue(is_json_type(declared), declared)
        for declared in (None, "", "text/html", "text/plain", "text/javascript"):
            self.assertFalse(is_json_type(declared), declared)


class RedactionTests(unittest.TestCase):
    def test_token_cookie_and_password_fields_are_redacted_at_any_depth(self) -> None:
        body = {
            "user": {
                "name": "Ada",
                "accessToken": "abc",
                "session": {"id": 7},
                "password": "pw",
            },
            "items": [{"csrf_token": "x", "price": 3}],
            "Set-Cookie": "sid=1",
            "authorization": "Bearer q",
            "api_key": "k",
            "refresh_token": None,
        }

        kept = json.loads(redacted_json(json.dumps(body).encode()))

        self.assertEqual(
            {
                "user": {
                    "name": "Ada",
                    "accessToken": REDACTED,
                    "session": REDACTED,
                    "password": REDACTED,
                },
                "items": [{"csrf_token": REDACTED, "price": 3}],
                "Set-Cookie": REDACTED,
                "authorization": REDACTED,
                "api_key": REDACTED,
                "refresh_token": None,
            },
            kept,
        )

    def test_a_jwt_is_redacted_whatever_its_key(self) -> None:
        jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.c2lnbmF0dXJl"

        kept = json.loads(redacted_json(json.dumps({"value": jwt}).encode()))

        self.assertEqual({"value": REDACTED}, kept)

    def test_ordinary_fields_are_kept(self) -> None:
        body = {"zipCode": "5003", "keys": [1], "monkey": "m", "author": "A"}

        self.assertEqual(body, json.loads(redacted_json(json.dumps(body).encode())))

    def test_urls_lose_credentials_fragments_and_secret_query_values(self) -> None:
        self.assertEqual(
            "https://api.test:8443/v1/prices?model=gt&access_token=[redacted]"
            "&key=[redacted]&X-Amz-Signature=[redacted]",
            safe_url(
                "https://user:pass@api.test:8443/v1/prices?model=gt&access_token=s3"
                "&key=k&X-Amz-Signature=abc#frag"
            ),
        )


class EmbeddedSourceTests(unittest.TestCase):
    def test_json_ld_hydration_scripts_and_state_assignments_are_parsed(self) -> None:
        scripts = [
            DriverEmbeddedScript(
                EmbeddedDataKind.JSON_LD,
                "",
                json.dumps({"@type": "Product", "name": "Kettle", "price": 30}),
            ),
            DriverEmbeddedScript(
                EmbeddedDataKind.JSON,
                "__NEXT_DATA__",
                json.dumps({"props": {"pageProps": {"token": "t", "n": 1}}}),
            ),
            DriverEmbeddedScript(
                EmbeddedDataKind.STATE,
                "",
                'window.__NUXT__ = {"state": {"total": 9}};\nconsole.log(1)',
            ),
            DriverEmbeddedScript(EmbeddedDataKind.STATE, "", "__X__ = f(1)"),
            DriverEmbeddedScript(EmbeddedDataKind.JSON, "broken", "{"),
        ]

        found = embedded_sources(scripts)

        self.assertEqual(
            [
                ("p1", "json-ld", "Product"),
                ("p2", "script", "#__NEXT_DATA__"),
                ("p3", "state", "__NUXT__"),
            ],
            [(source.id, source.kind.value, source.label) for source in found],
        )
        self.assertEqual(
            {"props": {"pageProps": {"token": REDACTED, "n": 1}}}, found[1].value
        )
        self.assertEqual({"state": {"total": 9}}, found[2].value)


class MetaSourceTests(unittest.TestCase):
    def test_meta_tags_are_one_source_keyed_by_name_with_repeats_listed(
        self,
    ) -> None:
        tags = [
            DriverMetaTag("citation_title", "Tidewater"),
            DriverMetaTag("citation_author", "Mara Lindqvist"),
            DriverMetaTag("citation_author", "Jonas Ekholm"),
            DriverMetaTag("citation_pdf_url", "https://a.test/t.pdf"),
            DriverMetaTag("csrf-token", "csrf-sentinel"),
        ]

        (source,) = meta_sources(tags)

        self.assertEqual(
            {
                "citation_title": "Tidewater",
                "citation_author": ["Mara Lindqvist", "Jonas Ekholm"],
                "citation_pdf_url": "https://a.test/t.pdf",
                "csrf-token": REDACTED,
            },
            source.value,
        )
        self.assertEqual(
            "m1 meta names 138 B: {citation_title, citation_author[2], "
            "citation_pdf_url, csrf-token}\n",
            render([source]),
        )
        self.assertEqual(
            'm1 $.citation_pdf_url\n"https://a.test/t.pdf"\n',
            render([source], "m1", path="citation_pdf_url"),
        )
        self.assertEqual(
            'm1 $.citation_pdf_url = "https://a.test/t.pdf" '
            '(citation_title: "Tidewater", csrf-token: "[redacted]")\n',
            render([source], find="pdf"),
        )

    def test_a_page_without_meta_tags_has_no_meta_source(self) -> None:
        self.assertEqual([], meta_sources([]))

    def test_the_page_reply_yields_its_scripts_and_named_meta_tags(self) -> None:
        found = {
            "scripts": [["json-ld", "", "{}"], ["unknown", "", "{}"]],
            "meta": [["citation_doi", "10.1/x"], ["broken"], [1, "x"]],
        }

        self.assertEqual(
            (DriverEmbeddedScript(EmbeddedDataKind.JSON_LD, "", "{}"),),
            embedded_scripts(found),
        )
        self.assertEqual((DriverMetaTag("citation_doi", "10.1/x"),), meta_tags(found))
        self.assertEqual(((), ()), (embedded_scripts([]), meta_tags(None)))


class ListingTests(unittest.TestCase):
    def test_a_listing_names_each_source_with_its_size_and_shape(self) -> None:
        found = response_sources(
            [
                DriverJsonResponse(
                    4,
                    "https://a.test/options.json",
                    1234,
                    json.dumps(PRICES).encode(),
                ),
                DriverJsonResponse(
                    2, "https://a.test/rows", 80, b'[{"month":"May","visitors":3}]'
                ),
            ]
        )

        self.assertEqual(
            "r2 response https://a.test/rows 80 B: [1] of {month, visitors}\n"
            "r4 response https://a.test/options.json 1.2 KB: "
            "{car, trims[2], paints[1]}\n",
            render(found),
        )

    def test_an_empty_page_says_it_holds_no_data(self) -> None:
        self.assertIn("no data", render([]))

    def test_requests_still_loading_are_counted_with_their_recovery(self) -> None:
        found = sources({"a": 1})

        self.assertEqual(
            "no data yet: the page has received no JSON responses and embeds no "
            "JSON data or meta tags, but 1 request that may return JSON is still "
            "loading; run data again\n",
            render([], loading=1),
        )
        self.assertEqual(
            "r1 response https://a.test/p 7 B: {a}\n"
            "2 requests that may return JSON are still loading; "
            "run data again to list them\n",
            render(found, loading=2),
        )
        self.assertTrue(
            render(found, find="a", loading=1).endswith(
                "1 request that may return JSON is still loading; "
                "repeat the search to include it\n"
            )
        )
        self.assertEqual('r1 $\n{\n "a": 1\n}\n', render(found, "r1", loading=1))
        self.assertEqual("r1 $.a = 1\n", render(found, "r1", find="a", loading=1))


class SearchTests(unittest.TestCase):
    def test_a_search_matches_keys_and_values_with_paths_and_neighbours(
        self,
    ) -> None:
        output = render(sources(PRICES), find="ember|^price$")

        self.assertEqual(
            "r1 $.trims[0].price = 41900 "
            '(id: "standard", name: "Standard Range")\n'
            "r1 $.trims[1].price = 48900 "
            '(id: "long-range", name: "Long Range")\n'
            'r1 $.paints[0].id = "ember" (name: "Ember Red", hex: "#c0262d", '
            "price: 1500)\n"
            'r1 $.paints[0].name = "Ember Red" (id: "ember", hex: "#c0262d", '
            "price: 1500)\n"
            "r1 $.paints[0].price = 1500 "
            '(id: "ember", name: "Ember Red", hex: "#c0262d")\n',
            output,
        )

    def test_a_matching_container_key_is_previewed(self) -> None:
        output = render(sources(PRICES), find="paints")

        self.assertTrue(output.startswith('r1 $.paints = [{"id":"ember"'), output)

    def test_a_search_names_a_source_and_reports_no_match(self) -> None:
        found = sources({"a": 1}, {"b": "kettle"})

        self.assertEqual('r2 $.b = "kettle"\n', render(found, "r2", find="kett"))
        self.assertIn("no key or value matches", render(found, "r1", find="kett"))

    def test_matches_beyond_the_limit_are_counted_until_full(self) -> None:
        found = sources([{"price": index} for index in range(DATA_MATCH_LIMIT + 5)])

        bounded = render(found, find="price").splitlines()
        full = render(found, find="price", full=True).splitlines()

        self.assertEqual(DATA_MATCH_LIMIT + 1, len(bounded))
        self.assertEqual(
            "… 5 more matches; name a SOURCE, narrow PATTERN, or add --full",
            bounded[-1],
        )
        self.assertEqual(DATA_MATCH_LIMIT + 5, len(full))

    def test_an_invalid_regular_expression_matches_literally(self) -> None:
        self.assertIn('"a(b"', render(sources({"x": "a(b"}), find="a(b"))


class PathTests(unittest.TestCase):
    def test_paths_round_trip_through_their_printed_form(self) -> None:
        steps = ("trims", 1, "a key", "@type", "$ok")

        self.assertEqual('$.trims[1]["a key"]["@type"].$ok', format_path(steps))
        self.assertEqual(steps, parse_path(format_path(steps)))
        self.assertEqual(("trims", 0), parse_path("trims[0]"))

    def test_a_malformed_path_is_rejected(self) -> None:
        with self.assertRaises(ValueError):
            parse_path("$.trims[x]")

    def test_a_source_or_a_value_inside_it_is_printed_as_json(self) -> None:
        found = sources(PRICES)

        self.assertEqual(
            'r1 $.trims[1]\n{\n "id": "long-range",\n "name": "Long Range",\n'
            ' "price": 48900\n}\n',
            render(found, "r1", path="$.trims[1]"),
        )
        self.assertTrue(render(found, "r1").startswith("r1 $\n{"))

    def test_unknown_sources_and_paths_say_how_to_recover(self) -> None:
        found = sources(PRICES)

        with self.assertRaisesRegex(DataLookupError, "no data source r9; run data"):
            render(found, "r9")
        with self.assertRaisesRegex(DataLookupError, r"no value at \$.trims\[5\]"):
            render(found, "r1", path="trims[5]")
        with self.assertRaisesRegex(DataLookupError, "--path needs a SOURCE"):
            render(found, path="trims")


if __name__ == "__main__":
    unittest.main()
