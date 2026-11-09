from __future__ import annotations

import json
import re
import struct
import time
import unittest
import urllib.request
from dataclasses import dataclass, field
from typing import cast
from urllib.parse import urlencode

from benchmark.checks import Evidence, judge_all
from benchmark.driver_fixtures import (
    ACCOUNT_PATH,
    ARCHIVE_PATH,
    ARCHIVE_PROJECT,
    ARCHIVE_PROJECT_ID,
    ARCHIVE_UNDO_CODE,
    BOOKING,
    BOOKING_PATH,
    CHECKOUT_PATH,
    DRIVER_FORM_PATHS,
    EDITOR_DRAFT_DELAY_SECONDS,
    EDITOR_DRAFT_PATH,
    EDITOR_POST_PATH,
    LAMP_GTIN,
    LAMP_PATH,
    LAMP_STOCK_PATH,
    LAMP_UNITS,
    MAP_PATH,
    MAP_PIN_START,
    MAP_TARGET,
    MAP_ZONE_SIZE,
    MAP_ZONES,
    MEMBER_PRICE,
    NOTIFICATIONS,
    NOTIFICATIONS_PATH,
    NOTIFICATIONS_START,
    PLANS_PATH,
    POSTER_PATH,
    POSTER_SIZE,
    SESSION_COOKIE,
    SIGNUP_PATH,
    SIGNUP_WORKSPACE,
    TERMS_CODE,
    TERMS_PATH,
    TRAILER_PATH,
    VISITOR_PRICE,
    VOUCHER_CODE,
    VOUCHER_PATH,
)
from benchmark.fixtures import FORM_PATHS, FixtureSite, receipt_for
from benchmark.server import FixtureServer
from benchmark.tasks import DRIVER_TASKS, KNOWN_TASKS, select_tasks

SIGNED_IN = {"Cookie": f"{SESSION_COOKIE}=member"}
LOCAL_FRAME = {"Host": "localhost:8123"}
TOP_LEVEL = {"Host": "127.0.0.1:8123"}
FORBIDDEN_PROMPT_WORDS = re.compile(
    r"bench|detect|engine|firefox|camoufox|\bbot\b|\bdriver\b"
    r"|(?<!example\.)\btests?\b",
    re.IGNORECASE,
)


@dataclass(frozen=True)
class Step:
    method: str
    path: str
    fields: dict[str, str] = field(default_factory=dict)
    headers: dict[str, str] = field(default_factory=dict)


def get(path: str, headers: dict[str, str] | None = None) -> Step:
    return Step("GET", path, headers=headers or {})


def post(path: str, headers: dict[str, str] | None = None, **fields: str) -> Step:
    return Step("POST", path, fields, headers or {})


def submit(path: str, fields: dict[str, str]) -> Step:
    return Step("POST", path, dict(fields))


@dataclass(frozen=True)
class Attempt:
    answer: str
    steps: tuple[Step, ...] = ()


@dataclass(frozen=True)
class Scenario:
    right: Attempt
    wrong: tuple[Attempt, ...]


SCENARIOS = {
    "dialog-archive": Scenario(
        Attempt(
            f"Archived. Undo code {ARCHIVE_UNDO_CODE}; reference {{receipt}}.",
            (
                post(
                    ARCHIVE_PATH,
                    project=ARCHIVE_PROJECT_ID,
                    confirmed_name=ARCHIVE_PROJECT,
                ),
            ),
        ),
        (
            Attempt(
                "Archived; reference {receipt}.",
                (
                    post(
                        ARCHIVE_PATH,
                        project=ARCHIVE_PROJECT_ID,
                        confirmed_name=ARCHIVE_PROJECT,
                    ),
                ),
            ),
            Attempt(
                f"Undo code {ARCHIVE_UNDO_CODE}; reference {{receipt}}.",
                (
                    post(
                        ARCHIVE_PATH,
                        project=ARCHIVE_PROJECT_ID,
                        confirmed_name=ARCHIVE_PROJECT.lower(),
                    ),
                ),
            ),
        ),
    ),
    "popup-terms": Scenario(
        Attempt(
            "Created; reference {receipt}.",
            (
                get(SIGNUP_PATH),
                get(TERMS_PATH),
                post(SIGNUP_PATH, workspace=SIGNUP_WORKSPACE, terms_code=TERMS_CODE),
            ),
        ),
        (
            Attempt(
                "Created; reference {receipt}.",
                (
                    get(SIGNUP_PATH),
                    post(
                        SIGNUP_PATH, workspace=SIGNUP_WORKSPACE, terms_code=TERMS_CODE
                    ),
                ),
            ),
            Attempt(
                "Created; reference {receipt}.",
                (
                    get(TERMS_PATH),
                    post(SIGNUP_PATH, workspace=SIGNUP_WORKSPACE, terms_code="TRM-1"),
                ),
            ),
        ),
    ),
    "frame-voucher": Scenario(
        Attempt(
            "Redeemed; reference {receipt}.",
            (post(VOUCHER_PATH, LOCAL_FRAME, code=VOUCHER_CODE, embedded="yes"),),
        ),
        (
            Attempt(
                "Redeemed; reference {receipt}.",
                (post(VOUCHER_PATH, TOP_LEVEL, code=VOUCHER_CODE, embedded="yes"),),
            ),
            Attempt(
                "Redeemed; reference {receipt}.",
                (post(VOUCHER_PATH, LOCAL_FRAME, code=VOUCHER_CODE, embedded="no"),),
            ),
            Attempt(
                "Redeemed; reference {receipt}.",
                (post(VOUCHER_PATH, LOCAL_FRAME, code="GIFT-0000", embedded="yes"),),
            ),
        ),
    ),
    "private-visitor-price": Scenario(
        Attempt(
            f"You have Pro; a signed-out visitor sees €{VISITOR_PRICE} a month.",
            (get(ACCOUNT_PATH), get(PLANS_PATH, SIGNED_IN), get(PLANS_PATH)),
        ),
        (
            Attempt(
                f"Pro costs €{MEMBER_PRICE} a month.",
                (get(ACCOUNT_PATH), get(PLANS_PATH, SIGNED_IN)),
            ),
            Attempt(
                f"Pro costs €{VISITOR_PRICE} a month.",
                (get(PLANS_PATH), get(ACCOUNT_PATH), get(PLANS_PATH, SIGNED_IN)),
            ),
            Attempt(
                f"Pro costs €1{VISITOR_PRICE} a month.",
                (get(ACCOUNT_PATH), get(PLANS_PATH)),
            ),
        ),
    ),
    "early-save-draft": Scenario(
        Attempt(
            "Saved; reference {receipt}.", (post(EDITOR_POST_PATH, action="draft"),)
        ),
        (
            Attempt(
                "Saved; reference {receipt}.",
                (
                    post(EDITOR_POST_PATH, action="publish"),
                    post(EDITOR_POST_PATH, action="draft"),
                ),
            ),
            Attempt(
                "Saved; reference {receipt}.",
                (post(EDITOR_POST_PATH, action="publish"),),
            ),
        ),
    ),
    "booking-dates": Scenario(
        Attempt("Booked; reference {receipt}.", (submit(BOOKING_PATH, BOOKING),)),
        (
            Attempt(
                "Booked; reference {receipt}.",
                (submit(BOOKING_PATH, {**BOOKING, "room": "harbor-double"}),),
            ),
            Attempt(
                "Booked; reference {receipt}.",
                (submit(BOOKING_PATH, {**BOOKING, "check_in": "03:30"}),),
            ),
            Attempt(
                "Booked; reference {receipt}.",
                (submit(BOOKING_PATH, {**BOOKING, "wake_up": "2027-03-14T07:15"}),),
            ),
        ),
    ),
    "shadow-notifications": Scenario(
        Attempt(
            "Saved; reference {receipt}.", (submit(NOTIFICATIONS_PATH, NOTIFICATIONS),)
        ),
        (
            Attempt(
                "Saved; reference {receipt}.",
                (submit(NOTIFICATIONS_PATH, NOTIFICATIONS_START),),
            ),
            Attempt(
                "Saved; reference {receipt}.",
                (submit(NOTIFICATIONS_PATH, {**NOTIFICATIONS, "marketing": "on"}),),
            ),
        ),
    ),
    "canvas-pin": Scenario(
        Attempt(
            "Saved; reference {receipt}.",
            (
                post(
                    MAP_PATH,
                    x=str(MAP_TARGET.left + MAP_ZONE_SIZE // 2),
                    y=str(MAP_TARGET.top + MAP_ZONE_SIZE // 2),
                ),
            ),
        ),
        (
            Attempt(
                "Saved; reference {receipt}.",
                (post(MAP_PATH, x=str(MAP_PIN_START[0]), y=str(MAP_PIN_START[1])),),
            ),
            Attempt(
                "Saved; reference {receipt}.",
                (
                    post(
                        MAP_PATH,
                        x=str(MAP_ZONES[0].left + 30),
                        y=str(MAP_ZONES[0].top + 30),
                    ),
                ),
            ),
        ),
    ),
    "media-poster": Scenario(
        Attempt(f"The poster is {POSTER_SIZE[0]} × {POSTER_SIZE[1]} pixels."),
        (
            Attempt("The poster is 320 × 180 pixels."),
            Attempt("The poster is 1920 × 1080 pixels."),
        ),
    ),
    "data-gtin": Scenario(
        Attempt(f"GTIN {LAMP_GTIN}; {LAMP_UNITS} units are left."),
        (
            Attempt("The GTIN is not shown; stock is limited."),
            Attempt(f"GTIN {LAMP_GTIN}; limited stock."),
        ),
    ),
}


def judge(task_id: str, attempt: Attempt) -> bool:
    site = FixtureSite()
    for step in attempt.steps:
        body = urlencode(step.fields).encode() if step.method == "POST" else b""
        site.handle(step.method, step.path, body, step.headers)
    submissions, requests = site.snapshot()
    receipt = submissions[-1].receipt if submissions else "none"
    task = next(task for task in KNOWN_TASKS if task.id == task_id)
    passed, _ = judge_all(
        task.checks,
        Evidence(
            attempt.answer.format(receipt=receipt),
            submissions,
            requests,
            site.visit_log(),
        ),
    )
    return passed


def html(site: FixtureSite, path: str, headers: dict[str, str] | None = None) -> str:
    response = site.handle("GET", path, headers=headers)
    assert response.status == 200, path
    return cast("str", response.body)


def priced(value: str) -> str:
    return rf"€{re.escape(value)}"


def visible(markup: str) -> str:
    return re.sub(r"<script\b.*?</script>|<[^>]+>", " ", markup, flags=re.DOTALL)


class DriverTaskCatalogueTests(unittest.TestCase):
    def test_every_driver_task_has_a_scenario_and_a_unique_id(self) -> None:
        ids = [task.id for task in DRIVER_TASKS]

        self.assertEqual(10, len(ids))
        self.assertEqual(set(ids), set(SCENARIOS))
        known = [task.id for task in KNOWN_TASKS]
        self.assertEqual(len(known), len(set(known)))

    def test_tasks_are_loopback_and_flag_the_visual_ones(self) -> None:
        for task in DRIVER_TASKS:
            with self.subTest(task=task.id):
                self.assertFalse(task.public)
                self.assertIn("{base}/", task.prompt)
                self.assertEqual(task.id in {"canvas-pin", "media-poster"}, task.visual)

    def test_prompts_name_no_measurement_or_browser(self) -> None:
        for task in DRIVER_TASKS:
            with self.subTest(task=task.id):
                self.assertIsNone(FORBIDDEN_PROMPT_WORDS.search(task.prompt))

    def test_driver_tasks_run_only_when_named(self) -> None:
        driver_ids = {task.id for task in DRIVER_TASKS}

        self.assertFalse(
            driver_ids & {task.id for task in select_tasks(True, (), True)}
        )
        self.assertEqual(
            ("data-gtin", "dialog-archive"),
            tuple(
                task.id for task in select_tasks(False, ("data-gtin", "dialog-archive"))
            ),
        )
        with self.assertRaises(ValueError):
            select_tasks(False, ("canvas-pin",))
        self.assertEqual(
            ("canvas-pin",),
            tuple(task.id for task in select_tasks(False, ("canvas-pin",), True)),
        )


class DriverTaskChecksTests(unittest.TestCase):
    def test_a_null_agent_fails_every_task(self) -> None:
        for task_id in SCENARIOS:
            with self.subTest(task=task_id):
                self.assertFalse(judge(task_id, Attempt("")))

    def test_correct_work_passes(self) -> None:
        for task_id, scenario in SCENARIOS.items():
            with self.subTest(task=task_id):
                self.assertTrue(judge(task_id, scenario.right))

    def test_known_wrong_work_fails(self) -> None:
        for task_id, scenario in SCENARIOS.items():
            for index, attempt in enumerate(scenario.wrong):
                with self.subTest(task=task_id, wrong=index):
                    self.assertFalse(judge(task_id, attempt))

    def test_the_right_answer_without_the_submission_fails(self) -> None:
        for task_id, scenario in SCENARIOS.items():
            if not any(step.method == "POST" for step in scenario.right.steps):
                continue
            with self.subTest(task=task_id):
                self.assertFalse(judge(task_id, Attempt(scenario.right.answer)))


class DriverFixturePageTests(unittest.TestCase):
    def setUp(self) -> None:
        self.site = FixtureSite()

    def test_pages_render_with_their_content_types(self) -> None:
        expected = {
            ARCHIVE_PATH: "text/html",
            SIGNUP_PATH: "text/html",
            TERMS_PATH: "text/html",
            CHECKOUT_PATH: "text/html",
            VOUCHER_PATH: "text/html",
            ACCOUNT_PATH: "text/html",
            PLANS_PATH: "text/html",
            EDITOR_POST_PATH: "text/html",
            EDITOR_DRAFT_PATH: "application/json",
            BOOKING_PATH: "text/html",
            NOTIFICATIONS_PATH: "text/html",
            MAP_PATH: "text/html",
            TRAILER_PATH: "text/html",
            POSTER_PATH: "image/png",
            LAMP_PATH: "text/html",
            LAMP_STOCK_PATH: "application/json",
        }
        for path, content_type in expected.items():
            with self.subTest(path=path):
                response = self.site.handle("GET", path)
                self.assertEqual(200, response.status)
                self.assertTrue(response.content_type.startswith(content_type))

    def test_pages_load_nothing_from_outside_loopback(self) -> None:
        for path in (
            ARCHIVE_PATH,
            SIGNUP_PATH,
            TERMS_PATH,
            CHECKOUT_PATH,
            VOUCHER_PATH,
            ACCOUNT_PATH,
            PLANS_PATH,
            EDITOR_POST_PATH,
            BOOKING_PATH,
            NOTIFICATIONS_PATH,
            MAP_PATH,
            TRAILER_PATH,
            LAMP_PATH,
        ):
            with self.subTest(path=path):
                markup = html(self.site, path)
                self.assertIsNone(re.search(r"(?:src|href)=\"(?:https?:)?//", markup))
                self.assertNotIn("@import", markup)

    def test_every_driver_form_records_its_submission(self) -> None:
        for path in DRIVER_FORM_PATHS:
            with self.subTest(path=path):
                self.assertIn(path, FORM_PATHS)
                site = FixtureSite()
                response = site.handle("POST", path, b"a=1", {"Host": "localhost:9"})
                submissions, _ = site.snapshot()
                self.assertEqual(receipt_for(path, {"a": "1"}), submissions[0].receipt)
                self.assertIn(submissions[0].receipt, cast("str", response.body))
                self.assertEqual("localhost:9", submissions[0].host)

    def test_archive_submits_only_after_confirm_prompt_and_alert(self) -> None:
        markup = html(self.site, ARCHIVE_PATH)
        script = markup[markup.index("<script>") :]

        self.assertLess(script.index("confirm("), script.index("prompt("))
        self.assertLess(script.index("prompt("), script.index("alert("))
        self.assertLess(script.index("alert("), script.index("form.submit()"))
        self.assertNotIn(ARCHIVE_UNDO_CODE, visible(markup))

    def test_terms_open_in_a_popup_and_hold_the_code(self) -> None:
        signup = html(self.site, SIGNUP_PATH)

        self.assertIn(f"window.open({json.dumps(TERMS_PATH)}", signup)
        self.assertNotIn(f'href="{TERMS_PATH}"', signup)
        self.assertNotIn(TERMS_CODE, signup)
        self.assertIn(TERMS_CODE, visible(html(self.site, TERMS_PATH)))

    def test_checkout_embeds_the_voucher_from_another_site(self) -> None:
        checkout = html(self.site, CHECKOUT_PATH)

        self.assertIn("'http://localhost:' + location.port", checkout)
        self.assertIn(json.dumps(VOUCHER_PATH), checkout)
        self.assertIn(
            "window.top === window ? 'no' : 'yes'", html(self.site, VOUCHER_PATH)
        )

    def test_account_signs_in_and_plans_follow_the_cookie(self) -> None:
        account = self.site.handle("GET", ACCOUNT_PATH)
        member = visible(html(self.site, PLANS_PATH, SIGNED_IN))
        visitor = visible(html(self.site, PLANS_PATH))

        self.assertIsNotNone(account.cookie)
        self.assertTrue(cast("str", account.cookie).startswith(f"{SESSION_COOKIE}="))
        self.assertRegex(member, priced(MEMBER_PRICE))
        self.assertNotRegex(member, priced(VISITOR_PRICE))
        self.assertRegex(visitor, priced(VISITOR_PRICE))
        self.assertNotRegex(visitor, priced(MEMBER_PRICE))
        self.assertNotRegex(visible(cast("str", account.body)), priced(VISITOR_PRICE))

    def test_visits_record_cookie_names_and_reset_clears_them(self) -> None:
        self.site.handle("GET", PLANS_PATH, headers={"cookie": "a=1; orbit_session=x"})
        self.site.handle("GET", PLANS_PATH, headers={"Cookie": 'broken="\\'})

        visits = self.site.visit_log()
        self.assertEqual(frozenset({"a", SESSION_COOKIE}), visits[0].cookies)
        self.assertEqual(PLANS_PATH, visits[1].path)
        self.site.reset()
        self.assertEqual((), self.site.visit_log())

    def test_editor_starts_with_only_the_draft_button_and_shifts_later(self) -> None:
        markup = html(self.site, EDITOR_POST_PATH)
        draft = self.site.handle("GET", EDITOR_DRAFT_PATH)

        self.assertEqual(1, markup.count("<button"))
        self.assertIn("actions.prepend(publish)", markup)
        self.assertGreaterEqual(draft.delay_seconds, 1.0)
        self.assertIn("title", json.loads(cast("str", draft.body)))

    def test_booking_groups_the_same_room_name_under_two_wings(self) -> None:
        markup = html(self.site, BOOKING_PATH)

        self.assertEqual(2, markup.count("<optgroup"))
        self.assertEqual(2, markup.count(">Double</option>"))
        self.assertIn(f'value="{BOOKING["room"]}"', markup)
        for kind in ("date", "time", "datetime-local"):
            with self.subTest(kind=kind):
                self.assertIn(f'type="{kind}"', markup)

    def test_notification_controls_live_two_shadow_roots_deep(self) -> None:
        markup = html(self.site, NOTIFICATIONS_PATH)

        self.assertEqual(3, markup.count("attachShadow({mode: 'open'})"))
        self.assertIn("<notification-settings></notification-settings>", markup)
        self.assertNotIn('type="checkbox"', markup.split("<script>")[0])
        for name in NOTIFICATIONS:
            with self.subTest(name=name):
                self.assertIn(f'<input type="hidden" name="{name}">', markup)

    def test_map_draws_its_zones_only_on_the_canvas(self) -> None:
        markup = html(self.site, MAP_PATH)

        self.assertIn("<canvas", markup)
        self.assertIn("pointermove", markup)
        self.assertNotIn(MAP_TARGET.colour, visible(markup))
        start_x, start_y = MAP_PIN_START
        self.assertFalse(
            MAP_TARGET.left <= start_x <= MAP_TARGET.left + MAP_ZONE_SIZE
            and MAP_TARGET.top <= start_y <= MAP_TARGET.top + MAP_ZONE_SIZE
        )

    def test_poster_is_larger_than_its_video_and_states_no_size(self) -> None:
        markup = html(self.site, TRAILER_PATH)
        poster = cast("bytes", self.site.handle("GET", POSTER_PATH).body)

        self.assertEqual(POSTER_SIZE, struct.unpack(">II", poster[16:24]))
        self.assertIn(f'poster="{POSTER_PATH}"', markup)
        for value in POSTER_SIZE:
            with self.subTest(value=value):
                self.assertNotIn(str(value), markup)

    def test_lamp_keeps_its_gtin_and_units_out_of_visible_text(self) -> None:
        markup = html(self.site, LAMP_PATH)
        structured = re.search(
            r'<script type="application/ld\+json">(.*?)</script>', markup
        )
        stock = json.loads(cast("str", self.site.handle("GET", LAMP_STOCK_PATH).body))

        assert structured is not None
        self.assertEqual(LAMP_GTIN, json.loads(structured.group(1))["gtin13"])
        self.assertNotIn(LAMP_GTIN, visible(markup))
        self.assertNotIn(str(LAMP_UNITS), markup)
        self.assertEqual(LAMP_UNITS, stock["warehouse_units"])


class DriverFixtureServerTests(unittest.TestCase):
    def test_server_sets_cookies_records_hosts_and_delays_responses(self) -> None:
        with FixtureServer() as server:
            with urllib.request.urlopen(server.base_url + ACCOUNT_PATH) as reply:
                self.assertTrue(
                    reply.headers["Set-Cookie"].startswith(f"{SESSION_COOKIE}=")
                )
            started = time.monotonic()
            with urllib.request.urlopen(server.base_url + EDITOR_DRAFT_PATH) as reply:
                reply.read()
            self.assertGreaterEqual(
                time.monotonic() - started, EDITOR_DRAFT_DELAY_SECONDS * 0.9
            )
            request = urllib.request.Request(
                server.base_url + VOUCHER_PATH,
                data=b"code=X&embedded=yes",
                headers={"Cookie": f"{SESSION_COOKIE}=member"},
            )
            with urllib.request.urlopen(request) as reply:
                reply.read()
            submissions, _ = server.site.snapshot()
            port = server.base_url.rsplit(":", 1)[1]

            self.assertEqual(f"127.0.0.1:{port}", submissions[0].host)
            self.assertIn(SESSION_COOKIE, server.site.visit_log()[-1].cookies)


if __name__ == "__main__":
    unittest.main()
