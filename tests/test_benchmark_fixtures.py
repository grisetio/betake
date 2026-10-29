from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import unittest
import urllib.error
import urllib.request
from typing import cast

from benchmark.fixtures import (
    LISTING,
    LISTING_PAGE_COUNT,
    LISTING_TARGET_NAME,
    LISTING_TOOLS_COUNT,
    REVIEW_COUNT,
    SHOP_A_TOTAL_CENTS,
    SHOP_B_TOTAL_CENTS,
    FixtureSite,
    money,
    receipt_for,
)
from benchmark.pick_fixtures import (
    DEFAULT_LAYOUT_SEED,
    FORMATS,
    ICONS,
    LAYOUT_SEED_ENV,
    PALETTE_TARGET,
    SWATCHES,
    wrong_picks,
)
from benchmark.server import FixtureServer
from benchmark.studio_fixtures import (
    GALLERY,
    GALLERY_TARGET,
    INVOICE,
    INVOICE_NAME,
    INVOICE_REFERENCE,
    STATEMENT,
    STATEMENT_BALANCE,
    STATEMENT_NAME,
)
from benchmark.visual_fixtures import (
    CHART_MONTHS,
    CHART_PEAK_MONTH,
    CHART_PEAK_VISITORS,
    DEFAULT_PAINT,
    PAINTS,
    SIGNUP_DAYS,
    SIGNUPS_LOWEST_COUNT,
    SIGNUPS_LOWEST_DAY,
    TARGET_PAINT,
    TARGET_TOTAL,
    TARGET_TRIM,
    configuration_total,
)


class ListingTests(unittest.TestCase):
    def test_names_are_unique(self) -> None:
        names = [item.name for item in LISTING]

        self.assertEqual(len(names), len(set(names)))

    def test_pages_partition_the_catalogue(self) -> None:
        site = FixtureSite()
        rows = []
        for number in range(1, LISTING_PAGE_COUNT + 1):
            body = cast("str", site.handle("GET", f"/listing?page={number}").body)
            rows.extend(re.findall(r"<tr><td>(.*?)</td><td>(.*?)</td>", body))

        self.assertEqual([(item.name, item.category) for item in LISTING], rows)
        self.assertEqual(
            LISTING_TOOLS_COUNT, sum(1 for _, category in rows if category == "Tools")
        )

    def test_target_item_is_on_a_later_page_only(self) -> None:
        site = FixtureSite()

        first = site.handle("GET", "/listing?page=1").body
        fourth = site.handle("GET", "/listing?page=4").body

        self.assertNotIn(LISTING_TARGET_NAME, first)
        self.assertIn(LISTING_TARGET_NAME, fourth)
        self.assertIn("$41.50", fourth)

    def test_navigation_links_follow_the_page_number(self) -> None:
        site = FixtureSite()

        self.assertNotIn("Previous", site.handle("GET", "/listing?page=1").body)
        self.assertIn("page=2", site.handle("GET", "/listing?page=1").body)
        last = site.handle("GET", f"/listing?page={LISTING_PAGE_COUNT}").body
        self.assertNotIn("Next page", last)
        self.assertEqual(404, site.handle("GET", "/listing?page=99").status)
        self.assertEqual(404, site.handle("GET", "/listing?page=x").status)


class SiteTests(unittest.TestCase):
    def test_every_internal_link_resolves(self) -> None:
        site = FixtureSite()
        pending = ["/", "/docs/", "/shop-a/", "/shop-b/", "/search?q=cold+brew"]
        seen: set[str] = set()
        while pending:
            path = pending.pop()
            if path in seen:
                continue
            seen.add(path)
            response = site.handle("GET", path)
            self.assertEqual(200, response.status, path)
            pending.extend(re.findall(r'href="(/[^"]*)"', cast("str", response.body)))
        self.assertIn("/docs/changelog", seen)
        self.assertIn("/shop-b/shipping", seen)
        self.assertIn("/search/result/1", seen)

    def test_search_without_the_topic_finds_nothing(self) -> None:
        body = FixtureSite().handle("GET", "/search?q=tea").body

        self.assertIn("No results", body)

    def test_search_snippets_do_not_leak_the_answer(self) -> None:
        body = cast("str", FixtureSite().handle("GET", "/search?q=cold+brew").body)

        self.assertNotRegex(body, r"\b18\b")

    def test_reviews_are_served_in_pages_until_exhausted(self) -> None:
        site = FixtureSite()
        initial = cast("str", site.handle("GET", "/reviews").body)
        count = initial.count("<li>")
        offset = count
        while True:
            payload = json.loads(
                site.handle("GET", f"/reviews/more?offset={offset}").body
            )
            count += payload["html"].count("<li>")
            offset = count
            if not payload["more"]:
                break

        self.assertEqual(REVIEW_COUNT, count)

    def test_shop_totals_differ_by_shipping_rules(self) -> None:
        self.assertEqual("$143.90", money(SHOP_A_TOTAL_CENTS))
        self.assertEqual("$143.50", money(SHOP_B_TOTAL_CENTS))

    def test_unknown_paths_are_not_found(self) -> None:
        self.assertEqual(404, FixtureSite().handle("GET", "/missing").status)
        self.assertEqual(404, FixtureSite().handle("POST", "/missing").status)


class VisualFixtureTests(unittest.TestCase):
    def test_configurator_names_colours_only_in_its_data(self) -> None:
        site = FixtureSite()

        page = site.handle("GET", "/configurator").body.lower()
        data = json.loads(site.handle("GET", "/configurator/options.json").body)

        for word in ("green", "red", "blue", "grey", "white", "moss", "ember"):
            with self.subTest(word=word):
                self.assertNotIn(word, page)
        self.assertEqual(DEFAULT_PAINT, data["default"]["paint"])
        self.assertEqual(
            [paint.name for paint in PAINTS], [p["name"] for p in data["paints"]]
        )

    def test_configurator_data_prices_the_target_build(self) -> None:
        data = json.loads(
            FixtureSite().handle("GET", "/configurator/options.json").body
        )
        trim = next(item for item in data["trims"] if item["id"] == TARGET_TRIM)
        paint = next(item for item in data["paints"] if item["id"] == TARGET_PAINT)

        self.assertEqual(TARGET_TOTAL, trim["price"] + paint["price"])
        self.assertEqual(50400, configuration_total(TARGET_TRIM, TARGET_PAINT))

    def test_chart_values_exist_only_in_its_data(self) -> None:
        site = FixtureSite()

        page = site.handle("GET", "/chart").body
        response = site.handle("GET", "/chart/data.json")

        for _, visitors in CHART_MONTHS:
            self.assertNotIn(str(visitors), page)
        self.assertEqual("application/json", response.content_type)
        rows = json.loads(response.body)
        peak = max(rows, key=lambda row: row["visitors"])
        self.assertEqual(
            (CHART_PEAK_MONTH, CHART_PEAK_VISITORS), (peak["month"], peak["visitors"])
        )

    def test_signup_counts_reach_the_page_only_as_binary(self) -> None:
        site = FixtureSite()

        page = cast("str", site.handle("GET", "/signups").body)
        response = site.handle("GET", "/signups/counts.bin")

        self.assertIsInstance(response.body, bytes)
        counts = cast("bytes", response.body)
        self.assertEqual("application/octet-stream", response.content_type)
        with self.assertRaises(ValueError):
            json.loads(counts)
        for _, count in SIGNUP_DAYS:
            self.assertNotIn(str(count), page)
            self.assertNotIn(str(count).encode(), counts)
        decoded = [
            int.from_bytes(counts[index : index + 2])
            for index in range(0, len(counts), 2)
        ]
        self.assertEqual([count for _, count in SIGNUP_DAYS], decoded)
        self.assertEqual(1, decoded.count(SIGNUPS_LOWEST_COUNT))
        self.assertIn(f'"{SIGNUPS_LOWEST_DAY[:3]}"', page)

    def test_editor_tiles_are_disabled_buttons_behind_a_delayed_modal(self) -> None:
        page = FixtureSite().handle("GET", "/editor").body

        self.assertIn("label.disabled = true", page)
        self.assertIn('aria-modal="true"', page)
        self.assertIn("shell.inert = true", page)

    def test_the_layout_editor_opens_its_promo_mid_drag_instead_of_on_a_timer(
        self,
    ) -> None:
        site = FixtureSite()
        timed = site.handle("GET", "/editor").body
        gesture = site.handle("GET", "/layout").body

        self.assertIn("const promoOnGesture = false;", timed)
        self.assertIn("const promoOnGesture = true;", gesture)
        self.assertIn('action="/layout"', gesture)
        self.assertIn('aria-modal="true"', gesture)
        site.handle("POST", "/layout", b"order=contact%2Cabout")
        submissions, _ = site.snapshot()
        self.assertEqual(["/layout"], [item.path for item in submissions])

    def test_configurator_and_editor_record_their_submissions(self) -> None:
        site = FixtureSite()

        site.handle("POST", "/configurator", b"trim=long-range&paint=ember")
        site.handle("POST", "/editor", b"order=contact%2Cabout&projects_size=wide")

        submissions, _ = site.snapshot()
        self.assertEqual(
            ["/configurator", "/editor"], [item.path for item in submissions]
        )
        self.assertEqual("contact,about", submissions[1].fields["order"])


class PickFixtureTests(unittest.TestCase):
    def test_unnamed_choices_are_identified_only_by_appearance(self) -> None:
        site = FixtureSite()
        for path, choices in (("/palette", SWATCHES), ("/toolbar", ICONS)):
            page = site.handle("GET", path).body.lower()
            with self.subTest(path=path):
                for choice in choices:
                    self.assertNotIn(f'"{choice.name}"', page)
                    self.assertNotIn(f">{choice.name}<", page)
                    self.assertNotIn(choice.name, choice.id)

    def test_the_format_bar_names_its_buttons(self) -> None:
        page = FixtureSite().handle("GET", "/format-bar").body

        for choice in FORMATS:
            self.assertIn(f'aria-label="{choice.name}"', page)

    def test_wrong_picks_count_choices_other_than_the_target(self) -> None:
        self.assertEqual(
            2, wrong_picks("/palette", f"s99,{PALETTE_TARGET},s98,{PALETTE_TARGET}")
        )
        self.assertEqual(0, wrong_picks("/palette", ""))

    def test_pick_pages_record_their_submissions(self) -> None:
        site = FixtureSite()

        for path in ("/palette", "/toolbar", "/format-bar"):
            site.handle("POST", path, b"pick=x01&picks=x02%2Cx01")

        submissions, _ = site.snapshot()
        self.assertEqual(
            ["/palette", "/toolbar", "/format-bar"],
            [item.path for item in submissions],
        )


LAYOUT_PROBE = (
    "import json; from benchmark import pick_fixtures as p; print(json.dumps("
    "[p.LAYOUT_SEED, [[c.id, c.name] for c in p.SWATCHES + p.ICONS + p.FORMATS]]))"
)


def probe_layout(seed: str | None) -> tuple[int, list[list[str]]]:
    environment = {
        name: value for name, value in os.environ.items() if name != LAYOUT_SEED_ENV
    }
    if seed is not None:
        environment[LAYOUT_SEED_ENV] = seed
    completed = subprocess.run(
        [sys.executable, "-c", LAYOUT_PROBE],
        env=environment,
        capture_output=True,
        text=True,
        check=True,
    )
    seed_value, layout = json.loads(completed.stdout)
    return seed_value, layout


class LayoutSeedTests(unittest.TestCase):
    def test_default_layout_uses_seed_103(self) -> None:
        seed, layout = probe_layout(None)

        self.assertEqual((103, 103), (DEFAULT_LAYOUT_SEED, seed))
        self.assertEqual(layout, probe_layout("103")[1])
        self.assertEqual(
            ["s01", "brown"], next(entry for entry in layout if entry[0] == "s01")
        )

    def test_environment_seed_reorders_every_pick_fixture(self) -> None:
        _, default = probe_layout(None)
        seed, reseeded = probe_layout("211")

        self.assertEqual(211, seed)
        for prefix in ("s", "t", "f"):
            with self.subTest(prefix=prefix):
                self.assertNotEqual(
                    [name for id_, name in default if id_.startswith(prefix)],
                    [name for id_, name in reseeded if id_.startswith(prefix)],
                )
        self.assertEqual(
            sorted(name for _, name in default), sorted(name for _, name in reseeded)
        )


class StudioFixtureTests(unittest.TestCase):
    def test_gallery_deletes_only_after_a_confirmation(self) -> None:
        page = FixtureSite().handle("GET", "/studio/gallery").body

        self.assertIn(f'aria-label="Delete {GALLERY_TARGET}"', page)
        self.assertIn("if (!confirm(", page)
        self.assertIn(",".join(piece.id for piece in GALLERY), page)

    def test_rename_takes_the_new_title_from_a_prompt(self) -> None:
        page = FixtureSite().handle("GET", "/studio/rename").body

        self.assertIn("prompt('New project name'", page)

    def test_photo_has_a_labelled_file_input(self) -> None:
        page = FixtureSite().handle("GET", "/studio/photo").body

        self.assertIn('<label for="photo">Profile photo</label>', page)
        self.assertIn('<input id="photo" type="file"', page)

    def test_cover_hides_its_file_input_behind_a_drop_zone(self) -> None:
        page = FixtureSite().handle("GET", "/studio/cover").body

        self.assertIn('<input id="cover" type="file" accept="image/*" hidden>', page)
        self.assertIn('role="button"', page)
        self.assertIn("input.click()", page)

    def test_studio_pages_record_their_submissions(self) -> None:
        site = FixtureSite()

        for path in ("/studio/gallery", "/studio/rename", "/studio/photo"):
            site.handle("POST", path, b"x=1")
        site.handle("POST", "/studio/cover", b"cover_name=c.png&cover_sha256=ab")

        submissions, _ = site.snapshot()
        self.assertEqual(4, len(submissions))
        self.assertEqual(
            {"cover_name": "c.png", "cover_sha256": "ab"}, submissions[-1].fields
        )

    def test_statement_link_serves_an_attachment(self) -> None:
        site = FixtureSite()
        page = site.handle("GET", "/studio/statements").body

        self.assertIn('href="/studio/statements/2026-03.csv"', page)
        self.assertNotIn(STATEMENT_BALANCE, page)
        response = site.handle("GET", "/studio/statements/2026-03.csv")
        self.assertEqual(STATEMENT, response.body)
        self.assertTrue(response.content_type.startswith("text/csv"))
        self.assertEqual(
            f'attachment; filename="{STATEMENT_NAME}"', response.disposition
        )

    def test_invoice_exports_a_blob_through_a_download_link(self) -> None:
        page = cast("str", FixtureSite().handle("GET", "/studio/invoice").body)

        self.assertIn("URL.createObjectURL(new Blob(", page)
        self.assertIn(f"link.download = {json.dumps(INVOICE_NAME)}", page)
        self.assertIn(json.dumps(INVOICE), page)
        self.assertNotIn(INVOICE_REFERENCE, page.split("<script>")[0])


class SubmissionTests(unittest.TestCase):
    def test_post_records_fields_and_returns_the_receipt(self) -> None:
        site = FixtureSite()

        response = site.handle(
            "POST", "/form/register", b"full_name=Ada+Lovelace&plan=team"
        )

        submissions, requests = site.snapshot()
        self.assertEqual(
            {"full_name": "Ada Lovelace", "plan": "team"}, submissions[0].fields
        )
        self.assertIn(submissions[0].receipt, response.body)
        self.assertEqual(("POST /form/register",), requests)

    def test_receipt_depends_on_the_submitted_content(self) -> None:
        self.assertEqual(receipt_for("/a", {"x": "1"}), receipt_for("/a", {"x": "1"}))
        self.assertNotEqual(
            receipt_for("/a", {"x": "1"}), receipt_for("/a", {"x": "2"})
        )

    def test_shipping_rejects_missing_required_fields(self) -> None:
        site = FixtureSite()

        response = site.handle("POST", "/form/shipping", b"first_name=Grace")

        self.assertEqual(422, response.status)
        self.assertIn("last_name", response.body)
        self.assertEqual((), site.snapshot()[0])

    def test_reset_clears_state(self) -> None:
        site = FixtureSite()
        site.handle("POST", "/form/register", b"plan=pro")

        site.reset()

        self.assertEqual(((), ()), site.snapshot())


class ServerTests(unittest.TestCase):
    def test_serves_pages_and_records_posts_over_http(self) -> None:
        with FixtureServer() as server:
            with urllib.request.urlopen(server.base_url + "/docs/") as reply:
                self.assertIn("Meridian Sync", reply.read().decode())
            request = urllib.request.Request(
                server.base_url + "/form/register",
                data=b"plan=team",
                method="POST",
            )
            with urllib.request.urlopen(request) as reply:
                self.assertIn("confirmation reference", reply.read().decode())
            with self.assertRaises(urllib.error.HTTPError) as caught:
                urllib.request.urlopen(server.base_url + "/missing")
            self.assertEqual(404, caught.exception.code)
            submissions, requests = server.site.snapshot()

        self.assertEqual("team", submissions[0].fields["plan"])
        self.assertIn("GET /docs/", requests)

    def test_sends_an_attachment_disposition(self) -> None:
        with FixtureServer() as server:
            url = server.base_url + "/studio/statements/2026-03.csv"
            with urllib.request.urlopen(url) as reply:
                disposition = reply.headers["Content-Disposition"]
                body = reply.read().decode()

        self.assertEqual(f'attachment; filename="{STATEMENT_NAME}"', disposition)
        self.assertEqual(STATEMENT, body)

    def test_binds_to_loopback_only(self) -> None:
        with FixtureServer() as server:
            self.assertTrue(server.base_url.startswith("http://127.0.0.1:"))


if __name__ == "__main__":
    unittest.main()
