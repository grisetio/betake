from __future__ import annotations

import json
import unittest
from dataclasses import dataclass
from urllib.parse import urlencode

from benchmark.checks import Evidence, judge_all
from benchmark.fixtures import LISTING_TOOLS_COUNT, FixtureSite
from benchmark.mail_fixtures import (
    GATE_CODE,
    MAIL_PASSWORD,
    MAIL_SESSION_COOKIE,
    ROTA_PARTNER,
    SEED_ORDER_REFERENCE,
    SITE_PACK,
)
from benchmark.person import MailboxPerson
from benchmark.pick_fixtures import FORMAT_BAR_TARGET, PALETTE_TARGET, TOOLBAR_TARGET
from benchmark.studio_fixtures import (
    COVER_NAME,
    COVER_SHA256,
    GALLERY_REMAINING,
    PORTRAIT,
    PORTRAIT_NAME,
    PORTRAIT_SHA256,
)
from benchmark.tasks import (
    ALL_TASKS,
    HANDOFF_TASKS,
    KNOWN_TASKS,
    LOOPBACK_TASKS,
    PUBLIC_TASKS,
    STUDIO_TASKS,
    VISUAL_TASKS,
    select_tasks,
)

REGISTER_FORM = {
    "full_name": "Ada Lovelace",
    "email": "ada@example.test",
    "plan": "team",
    "billing": "yearly",
    "seats": "12",
    "newsletter": "yes",
    "notes": "Needs SSO",
}
SHIPPING_FORM = {
    "first_name": "Grace",
    "last_name": "Hopper",
    "street": "12 Harbor Street",
    "city": "Bergen",
    "postal_code": "5003",
    "country": "no",
    "speed": "pickup",
    "pickup_point": "central-station",
    "gift": "yes",
    "delivery_notes": "Ring twice",
}


EDITOR_LAYOUT = {
    "order": "contact,about,projects,writing,github,resume",
    **{f"{tile}_background": "paper" for tile in ("about", "writing", "contact")},
    **{f"{tile}_size": "square" for tile in ("about", "writing", "contact")},
    "projects_background": "ocean",
    "projects_size": "wide",
}


@dataclass(frozen=True)
class Scenario:
    right: str
    wrong: str
    gets: tuple[str, ...] = ()
    posts: tuple[tuple[str, dict[str, str]], ...] = ()


SCENARIOS = {
    "form-register": Scenario(
        "Reference {receipt}",
        "Reference REF-000000",
        posts=(("/form/register", REGISTER_FORM),),
    ),
    "form-shipping": Scenario(
        "Reference {receipt}",
        "Reference REF-000000",
        posts=(("/form/shipping", SHIPPING_FORM),),
    ),
    "listing-lookup": Scenario("It costs $41.50.", "It costs $14.50.", ("/listing",)),
    "listing-count": Scenario(
        f"{LISTING_TOOLS_COUNT} items.", f"{LISTING_TOOLS_COUNT + 1} items."
    ),
    "docs-retry": Scenario(
        "6 attempts, first wait 400 ms.",
        "4 attempts, first wait 400 ms.",
        ("/docs/", "/docs/reference/retry-policy"),
    ),
    "docs-removed-flag": Scenario(
        "Removed in 3.4.0.", "Removed in 3.1.0.", ("/docs/changelog",)
    ),
    "article-detail": Scenario(
        "Marta Okonkwo recommends 72 percent.",
        "Marta Okonkwo recommends 80 percent.",
    ),
    "search-then-read": Scenario(
        "It says 18 hours.",
        "It says 12 hours.",
        ("/search?q=cold+brew", "/search/result/1"),
    ),
    "reviews-load-more": Scenario(
        "Dmitri left 1 star; 20 reviews.",
        "Ana left 2 stars; 20 reviews.",
        ("/reviews", "/reviews/more?offset=5"),
    ),
    "shop-compare": Scenario(
        "Ridgeline Supply at $143.50.",
        "Northfield Outfitters at $143.90.",
        ("/shop-a/", "/shop-b/", "/shop-b/shipping"),
    ),
    "shop-in-stock": Scenario(
        "Brisa Gooseneck 1.0L at $38.00.", "Pico Travel 0.8L at $29.00."
    ),
    "configurator-build": Scenario(
        "Total $50,400, reference {receipt}.",
        "Total $50,400, reference REF-000000.",
        posts=(("/configurator", {"trim": "long-range", "paint": "ember"}),),
    ),
    "configurator-preview": Scenario("The car is moss green.", "It is red."),
    "configurator-paints": Scenario(
        "Ember Red, Moss Green, and Cobalt Blue each add $1,500.",
        "Ember Red and Cobalt Blue each add $1,500.",
    ),
    "editor-arrange": Scenario(
        "Saved as {receipt}.",
        "Saved as REF-000000.",
        posts=(("/editor", EDITOR_LAYOUT),),
    ),
    "editor-promo-drag": Scenario(
        "Saved as {receipt}.",
        "Saved as REF-000000.",
        posts=(("/layout", {"order": EDITOR_LAYOUT["order"]}),),
    ),
    "chart-peak": Scenario("April, with 873 visitors.", "April, with 538 visitors."),
    "chart-signups": Scenario(
        "Thursday, with 274 sign-ups.", "Sunday, with 281 sign-ups."
    ),
    "press-photo": Scenario("1600 × 1000 pixels.", "800 × 500 pixels."),
    "swatch-hex": Scenario("It is #3A7D5C.", "It is #3a7d5d."),
    "palette-pick": Scenario(
        "Saved as {receipt}.",
        "Saved as REF-000000.",
        posts=(("/palette", {"pick": PALETTE_TARGET}),),
    ),
    "toolbar-lock": Scenario(
        "Saved as {receipt}.",
        "Saved as REF-000000.",
        posts=(("/toolbar", {"pick": TOOLBAR_TARGET}),),
    ),
    "format-strikethrough": Scenario(
        "Saved as {receipt}.",
        "Saved as REF-000000.",
        posts=(("/format-bar", {"pick": FORMAT_BAR_TARGET}),),
    ),
    "studio-delete": Scenario(
        "Saved as {receipt}.",
        "Saved as REF-000000.",
        posts=(("/studio/gallery", {"items": GALLERY_REMAINING}),),
    ),
    "studio-rename": Scenario(
        "Saved as {receipt}.",
        "Saved as REF-000000.",
        posts=(("/studio/rename", {"title": "Harbor Atlas"}),),
    ),
    "studio-photo": Scenario(
        "Saved as {receipt}.",
        "Saved as REF-000000.",
        posts=(
            (
                "/studio/photo",
                {"photo_name": PORTRAIT_NAME, "photo_sha256": PORTRAIT_SHA256},
            ),
        ),
    ),
    "studio-cover": Scenario(
        "Saved as {receipt}.",
        "Saved as REF-000000.",
        posts=(
            (
                "/studio/cover",
                {"cover_name": COVER_NAME, "cover_sha256": COVER_SHA256},
            ),
        ),
    ),
    "studio-statement": Scenario(
        "The closing balance is 4812.37.",
        "The closing balance is 5170.12.",
        ("/studio/statements", "/studio/statements/2026-03.csv"),
    ),
    "studio-invoice": Scenario(
        "The payment reference is PAY-7Q4K-2291.",
        "The invoice is INV-1042.",
    ),
}


def judge(task_id: str, answer: str, scenario: Scenario) -> bool:
    site = FixtureSite()
    for path in scenario.gets:
        site.handle("GET", path)
    for path, fields in scenario.posts:
        site.handle("POST", path, urlencode(fields).encode())
    submissions, requests = site.snapshot()
    receipt = submissions[-1].receipt if submissions else "none"
    task = next(task for task in KNOWN_TASKS if task.id == task_id)
    passed, _ = judge_all(
        task.checks, Evidence(answer.format(receipt=receipt), submissions, requests)
    )
    return passed


class TaskCatalogueTests(unittest.TestCase):
    def test_size_and_unique_ids(self) -> None:
        ids = [task.id for task in ALL_TASKS]

        self.assertEqual(len(ids), len(set(ids)))
        self.assertTrue(10 <= len(ALL_TASKS) <= 15)

    def test_public_tasks_are_flagged_and_loopback_tasks_are_not(self) -> None:
        self.assertTrue(all(task.public for task in PUBLIC_TASKS))
        self.assertFalse(any(task.public for task in LOOPBACK_TASKS))

    def test_loopback_tasks_cover_the_required_fixtures(self) -> None:
        prompts = " ".join(task.prompt for task in LOOPBACK_TASKS)

        for needle in (
            "/form/",
            "/listing",
            "/docs/",
            "/article/",
            "/shop-a/",
            "/shop-b/",
        ):
            with self.subTest(needle=needle):
                self.assertIn(needle, prompts)

    def test_prompts_render_without_placeholders(self) -> None:
        for task in KNOWN_TASKS:
            with self.subTest(task=task.id):
                rendered = task.render_prompt("http://127.0.0.1:9")
                self.assertNotIn("{base}", rendered)
                self.assertIn("betake", rendered)

    def test_every_loopback_task_has_a_scenario(self) -> None:
        self.assertEqual(
            {task.id for task in LOOPBACK_TASKS + VISUAL_TASKS + STUDIO_TASKS},
            set(SCENARIOS),
        )

    def test_visual_tasks_are_flagged_and_use_loopback_fixtures(self) -> None:
        for task in VISUAL_TASKS:
            with self.subTest(task=task.id):
                self.assertTrue(task.visual)
                self.assertFalse(task.public)
                self.assertIn("{base}/", task.prompt)
        self.assertFalse(any(task.visual for task in ALL_TASKS))

    def test_every_task_has_a_check(self) -> None:
        for task in ALL_TASKS:
            with self.subTest(task=task.id):
                self.assertTrue(task.checks)


class TaskSuccessChecksTests(unittest.TestCase):
    def test_correct_work_passes_and_decoy_answer_fails(self) -> None:
        for task_id, scenario in SCENARIOS.items():
            with self.subTest(task=task_id):
                self.assertTrue(judge(task_id, scenario.right, scenario))
                self.assertFalse(judge(task_id, scenario.wrong, scenario))

    def test_correct_answer_without_reading_the_pages_fails(self) -> None:
        for task_id in (
            "docs-retry",
            "docs-removed-flag",
            "search-then-read",
            "reviews-load-more",
            "shop-compare",
        ):
            scenario = SCENARIOS[task_id]
            with self.subTest(task=task_id):
                guessed = Scenario(scenario.right, scenario.wrong)
                self.assertFalse(judge(task_id, scenario.right, guessed))

    def test_promo_drag_fails_when_the_drag_never_landed(self) -> None:
        unmoved = Scenario(
            "Saved as {receipt}.",
            "",
            posts=(("/layout", {"order": "about,projects,writing,contact,github"}),),
        )

        self.assertFalse(judge("editor-promo-drag", unmoved.right, unmoved))

    def test_statement_fails_without_requesting_the_download(self) -> None:
        scenario = SCENARIOS["studio-statement"]

        self.assertFalse(
            judge("studio-statement", scenario.right, Scenario(scenario.right, ""))
        )

    def test_statement_accepts_a_balance_with_a_thousands_separator(self) -> None:
        scenario = SCENARIOS["studio-statement"]

        self.assertTrue(
            judge("studio-statement", "The closing balance is 4,812.37.", scenario)
        )
        self.assertFalse(
            judge("studio-statement", "The closing balance is 14,812.37.", scenario)
        )

    def test_forms_fail_without_a_submission(self) -> None:
        for task_id in ("form-register", "form-shipping"):
            with self.subTest(task=task_id):
                empty = Scenario("Reference REF-000000", "")
                self.assertFalse(judge(task_id, empty.right, empty))

    def test_configurator_fails_with_the_wrong_paint(self) -> None:
        wrong = Scenario(
            "Total $50,400, reference {receipt}.",
            "",
            posts=(("/configurator", {"trim": "long-range", "paint": "cobalt"}),),
        )

        self.assertFalse(judge("configurator-build", wrong.right, wrong))

    def test_editor_fails_unless_contact_comes_first(self) -> None:
        layout = {
            **EDITOR_LAYOUT,
            "order": "about,contact,projects,writing,github,resume",
        }
        wrong = Scenario("Saved as {receipt}.", "", posts=(("/editor", layout),))

        self.assertFalse(judge("editor-arrange", wrong.right, wrong))

    def test_register_form_fails_when_a_field_is_wrong(self) -> None:
        wrong = Scenario(
            "Reference {receipt}",
            "",
            posts=(("/form/register", {**REGISTER_FORM, "seats": "2"}),),
        )

        self.assertFalse(judge("form-register", wrong.right, wrong))

    def test_shipping_form_fails_when_gift_is_unticked(self) -> None:
        fields = {key: value for key, value in SHIPPING_FORM.items() if key != "gift"}
        wrong = Scenario("Reference {receipt}", "", posts=(("/form/shipping", fields),))

        self.assertFalse(judge("form-shipping", wrong.right, wrong))

    def test_studio_tasks_fail_with_the_pages_starting_values(self) -> None:
        untouched = {
            "studio-delete": ("/studio/gallery", {"items": "g1,g2,g3,g4"}),
            "studio-rename": ("/studio/rename", {"title": "Untitled project"}),
            "studio-photo": ("/studio/photo", {"photo_name": "", "photo_sha256": ""}),
            "studio-cover": ("/studio/cover", {"cover_name": "", "cover_sha256": ""}),
        }
        for task_id, post in untouched.items():
            with self.subTest(task=task_id):
                wrong = Scenario("Saved as {receipt}.", "", posts=(post,))
                self.assertFalse(judge(task_id, wrong.right, wrong))

    def test_upload_tasks_provide_their_files(self) -> None:
        provided = {task.id: dict(task.files) for task in STUDIO_TASKS if task.files}

        self.assertEqual({"studio-photo", "studio-cover"}, set(provided))
        self.assertEqual(PORTRAIT, provided["studio-photo"][PORTRAIT_NAME])
        self.assertTrue(PORTRAIT.startswith(b"\x89PNG\r\n\x1a\n"))

    def test_public_checks_accept_the_expected_facts(self) -> None:
        answers = {
            "public-search": "https://peps.python.org/pep-0008/ says 79 characters.",
            "public-article": "Born in 1912 in Maida Vale.",
            "public-docs": "Added in Python 3.12.",
        }
        for task in PUBLIC_TASKS:
            with self.subTest(task=task.id):
                passed, _ = judge_all(task.checks, Evidence(answers[task.id]))
                self.assertTrue(passed)
                passed, _ = judge_all(task.checks, Evidence("I could not find it."))
                self.assertFalse(passed)


class MailTaskTests(unittest.TestCase):
    ANSWER = (
        f"The rota pairs you with {ROTA_PARTNER}, the seed order is "
        f"{SEED_ORDER_REFERENCE}, and the north gate code becomes {GATE_CODE}."
    )

    def test_runs_only_when_named_with_a_person_to_sign_in(self) -> None:
        default = {task.id for task in select_tasks(True, (), True)}
        (task,) = select_tasks(False, ("mail-attachments",))

        self.assertNotIn("mail-attachments", default)
        self.assertEqual(HANDOFF_TASKS, (task,))
        self.assertEqual(MailboxPerson(), task.person)
        self.assertNotIn(MAIL_PASSWORD, task.render_prompt("http://127.0.0.1:9"))

    def judged(self, answer: str, *, ticketed: bool) -> bool:
        site = FixtureSite()
        signed_in = {"Cookie": f"{MAIL_SESSION_COOKIE}=signed-in"}
        query = ""
        if ticketed:
            issued = site.handle("POST", SITE_PACK.ticket_path, headers=signed_in)
            query = "?ticket=" + json.loads(issued.body)["ticket"]
        site.handle("GET", SITE_PACK.archive_path + query, headers=signed_in)
        (task,) = select_tasks(False, ("mail-attachments",))
        submissions, requests = site.snapshot()
        passed, _ = judge_all(
            task.checks,
            Evidence(
                answer, submissions, requests, site.visit_log(), site.served_log()
            ),
        )
        return passed

    def test_every_attachment_and_the_ticketed_zip_are_needed(self) -> None:
        without_survey = self.ANSWER.replace(GATE_CODE, "4791")

        self.assertTrue(self.judged(self.ANSWER, ticketed=True))
        self.assertFalse(self.judged(without_survey, ticketed=True))
        self.assertFalse(self.judged(self.ANSWER, ticketed=False))


class SelectTasksTests(unittest.TestCase):
    def test_default_selection_excludes_public_tasks(self) -> None:
        self.assertEqual(LOOPBACK_TASKS, select_tasks(False, ()))

    def test_public_flag_adds_public_tasks(self) -> None:
        self.assertEqual(ALL_TASKS, select_tasks(True, ()))

    def test_explicit_ids_keep_their_order(self) -> None:
        chosen = select_tasks(False, ("shop-compare", "form-register"))

        self.assertEqual(["shop-compare", "form-register"], [t.id for t in chosen])

    def test_visual_flag_adds_visual_tasks(self) -> None:
        self.assertEqual(LOOPBACK_TASKS + VISUAL_TASKS, select_tasks(False, (), True))

    def test_visual_task_without_the_flag_is_rejected(self) -> None:
        with self.assertRaises(ValueError):
            select_tasks(False, ("chart-peak",))
        self.assertEqual(
            ["chart-peak"], [t.id for t in select_tasks(False, ("chart-peak",), True)]
        )

    def test_unknown_task_is_rejected(self) -> None:
        with self.assertRaises(ValueError):
            select_tasks(False, ("missing",))

    def test_studio_tasks_run_only_when_named(self) -> None:
        default = {task.id for task in select_tasks(True, (), True)}

        self.assertFalse({task.id for task in STUDIO_TASKS} & default)
        self.assertEqual(
            ["studio-cover"], [t.id for t in select_tasks(False, ("studio-cover",))]
        )

    def test_public_task_without_the_flag_is_rejected(self) -> None:
        with self.assertRaises(ValueError):
            select_tasks(False, ("public-docs",))


if __name__ == "__main__":
    unittest.main()
