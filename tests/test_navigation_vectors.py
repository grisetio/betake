from __future__ import annotations

import json
import os
import unittest
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Final

from betake.driver import DriverPageLoad, DriverShownFile
from betake.protocol.errors import BROWSER_PAGE, NAVIGATION_FAILED, ProtocolError
from tests import test_challenges
from tests.navigation_oracle import (
    Advance,
    Call,
    Later,
    Move,
    Pages,
    Reply,
    Restart,
    Show,
    Unreadable,
    View,
    page,
    recorded,
)

VECTORS: Final = (
    Path(__file__).resolve().parents[1] / "fixtures" / "core" / "navigation.json"
)
WRITE_VARIABLE: Final = "BETAKE_WRITE_NAVIGATION_VECTORS"
URL: Final = "https://example.com/"
OTHER_URL: Final = "https://example.com/next"
ELSEWHERE_URL: Final = "https://example.org/"
CLOUDFLARE_WIDGET: Final = test_challenges.CLOUDFLARE_WIDGET
HCAPTCHA: Final = "https://newassets.hcaptcha.com/captcha/v1/hcaptcha.html"
CONSENT_URL: Final = test_challenges.CONSENT_WALL.url
LEFT_CONSENT_URL: Final = "https://www.google.com/search?q=x"
OPEN: Final = Call("page.open", {"url": URL})
TAB: Final = Call("tab.new")

type Read = Callable[[View], Reply]


def normal(view: View) -> Reply:
    return page(view.url)


def automatic(view: View) -> Reply:
    return page(view.url, "Just a moment...")


def checkbox(view: View) -> Reply:
    return page(view.url, "Just a moment...", frames=(CLOUDFLARE_WIDGET,))


def puzzle(view: View) -> Reply:
    return page(view.url, frames=(HCAPTCHA,))


def blocked(view: View) -> Reply:
    return page(view.url, body="Sorry, you have been blocked")


def undeclared(view: View) -> Reply:
    return page(view.url, "Verification Required")


def rich_automatic(view: View) -> Reply:
    return page(view.url, body="Performing security verification", links=40)


def consent_wall(view: View) -> Reply:
    wall = test_challenges.CONSENT_WALL
    return page(view.url, wall.title, body=wall.body_prefix)


def protected(view: View) -> Reply:
    return page(view.url, "", cookies=("datadome",), body="")


def cookie_banner(view: View) -> Reply:
    return page(view.url, "Cookie preferences")


def after(seconds: float, first: Read, then: Read) -> Read:
    return lambda view: first(view) if view.elapsed < seconds else then(view)


def leaves_wall(seconds: float, then: Read = normal) -> Read:
    def read(view: View) -> Reply:
        if view.elapsed < seconds:
            return consent_wall(view)
        if view.url == CONSENT_URL:
            view.move(LEFT_CONSENT_URL, "Results")
        return then(view)

    return read


class Scripted(Pages):
    def __init__(
        self,
        current: Read = normal,
        *,
        shows: Callable[[str], Reply] | None = None,
        click: Read | None = None,
        loaded: Callable[[View, DriverPageLoad], Reply] | None = None,
        settle: Read | None = None,
        shown_file: Read | None = None,
        reload: Read | None = None,
    ) -> None:
        self._current = current
        self._shows = shows
        self._click = click
        self._loaded = loaded
        self._settle = settle
        self._shown_file = shown_file
        self._reload = reload

    def navigate(self, tab_id: str, url: str) -> Reply:
        return (
            super().navigate(tab_id, url) if self._shows is None else self._shows(url)
        )

    def reload(self, view: View) -> Reply:
        return super().reload(view) if self._reload is None else self._reload(view)

    def current(self, view: View) -> Reply:
        return self._current(view)

    def loaded(self, view: View, load: DriverPageLoad) -> Reply:
        if self._loaded is None:
            return super().loaded(view, load)
        return self._loaded(view, load)

    def click(self, view: View) -> Reply:
        return super().click(view) if self._click is None else self._click(view)

    def settle(self, view: View) -> Reply:
        return super().settle(view) if self._settle is None else self._settle(view)

    def shown_file(self, view: View) -> Reply:
        if self._shown_file is None:
            return super().shown_file(view)
        return self._shown_file(view)


def clicked(view: View) -> Reply:
    return True


def checkbox_until_clicked(view: View) -> Reply:
    return normal(view) if view.clicks and view.elapsed >= 0.5 else checkbox(view)


def checkbox_on_third_look() -> Scripted:
    looks = 0

    def click(view: View) -> Reply:
        nonlocal looks
        looks += 1
        return looks == 3

    return Scripted(
        lambda view: normal(view) if looks >= 3 else checkbox(view), click=click
    )


def flaky_automatic() -> Read:
    def read(view: View) -> Reply:
        if view.reads and view.elapsed < 2.0:
            return Unreadable()
        return normal(view) if view.elapsed >= 3.0 else automatic(view)

    return read


def grows_checkbox(view: View) -> Reply:
    if view.clicks:
        return normal(view)
    return automatic(view) if view.elapsed < 1.0 else checkbox(view)


def puzzle_after_click(view: View) -> Reply:
    return puzzle(view) if view.clicks else checkbox(view)


def loads_more(view: View) -> Reply:
    if view.reads == 1:
        view.load(f"{URL}#cleared")
        view.load(OTHER_URL, 201)
    return normal(view) if view.elapsed >= 0.5 else automatic(view)


def failed(code: str, detail: str) -> Read:
    return lambda view: ProtocolError(code, detail)


def opened(url: str, timeout_ms: int | None = None) -> Call:
    arguments: dict[str, object] = {"url": url}
    if timeout_ms is not None:
        arguments["timeout_ms"] = timeout_ms
    return Call("page.open", arguments)


AUTOMATIC: Final = "AutomaticChallengeTests"
CHECKBOX: Final = "CheckboxChallengeTests"
CONSENT: Final = "ConsentWallTests"
PUZZLE: Final = "PuzzleChallengeTests"
BLOCKED: Final = "BlockedLandingTests"
NEEDS_HUMAN: Final = "ChallengeNeedsHumanTests"
CHALLENGE_CASES: Final = (AUTOMATIC, CHECKBOX, CONSENT, PUZZLE, BLOCKED, NEEDS_HUMAN)


def tests_of(case: str, *names: str) -> tuple[str, ...]:
    return tuple(f"{case}.test_{name}" for name in names)


@dataclass(frozen=True)
class Scenario:
    name: str
    covers: tuple[str, ...]
    pages: Callable[[], Pages]
    moves: tuple[Move, ...]
    account_sites: tuple[str, ...] = ()


def scenario(
    name: str,
    covers: Sequence[str],
    pages: Callable[[], Pages],
    *moves: Move,
    account_sites: tuple[str, ...] = (),
) -> Scenario:
    return Scenario(name, tuple(covers), pages, (TAB, *moves), account_sites)


SCENARIOS: Final[tuple[Scenario, ...]] = (
    scenario(
        "an ordinary page is opened, settled and recorded",
        tests_of(AUTOMATIC, "a_page_that_is_not_a_challenge_is_left_alone"),
        Scripted,
        OPEN,
    ),
    scenario(
        "unreadable signals are not a challenge",
        tests_of(AUTOMATIC, "unreadable_signals_are_not_treated_as_a_challenge"),
        lambda: Scripted(lambda view: Unreadable()),
        OPEN,
    ),
    scenario(
        "an automatic check is waited out without input",
        tests_of(AUTOMATIC, "an_automatic_check_is_waited_out_without_input"),
        lambda: Scripted(after(1.0, automatic, normal)),
        OPEN,
    ),
    scenario(
        "an automatic check that never clears gives up at the bound",
        tests_of(
            AUTOMATIC, "an_automatic_check_that_never_clears_gives_up_at_the_bound"
        ),
        lambda: Scripted(automatic),
        OPEN,
    ),
    scenario(
        "the challenge wait is bound by the request deadline",
        tests_of(AUTOMATIC, "the_wait_is_also_bound_by_the_request_deadline"),
        lambda: Scripted(automatic),
        opened(URL, 3_000),
    ),
    scenario(
        "an exhausted deadline gives up without waiting",
        tests_of(AUTOMATIC, "an_exhausted_deadline_gives_up_without_waiting"),
        lambda: Scripted(automatic),
        opened(URL, 500),
    ),
    scenario(
        "a deadline longer than the bound does not extend it",
        tests_of(AUTOMATIC, "a_deadline_longer_than_the_bound_does_not_extend_it"),
        lambda: Scripted(automatic),
        opened(URL, 120_000),
    ),
    scenario(
        "a check confirmed by its landing status stays while it shows",
        tests_of(
            AUTOMATIC, "a_check_confirmed_by_its_status_is_not_cleared_while_it_shows"
        ),
        lambda: Scripted(
            rich_automatic, shows=lambda url: Show(url, loads=((url, 403),))
        ),
        OPEN,
    ),
    scenario(
        "a check confirmed by its landing status clears when its wording goes",
        tests_of(
            AUTOMATIC, "a_check_confirmed_by_its_status_clears_when_its_wording_goes"
        ),
        lambda: Scripted(
            after(1.0, rich_automatic, normal),
            shows=lambda url: Show(url, loads=((url, 403),)),
        ),
        OPEN,
    ),
    scenario(
        "a page that turns into a block is unresolved at once",
        tests_of(AUTOMATIC, "a_page_that_turns_into_a_block_is_unresolved_at_once"),
        lambda: Scripted(
            lambda view: automatic(view) if view.reads == 0 else blocked(view)
        ),
        OPEN,
    ),
    scenario(
        "signals that fail mid wait do not count as cleared",
        tests_of(AUTOMATIC, "signals_that_fail_mid_wait_do_not_count_as_cleared"),
        lambda: Scripted(flaky_automatic()),
        OPEN,
    ),
    scenario(
        "a checkbox is clicked once and then waited on",
        tests_of(CHECKBOX, "a_checkbox_is_clicked_once_and_then_waited_on"),
        lambda: Scripted(checkbox_until_clicked, click=clicked),
        OPEN,
    ),
    scenario(
        "a checkbox that reappears is not clicked again",
        (
            *tests_of(CHECKBOX, "a_checkbox_that_reappears_is_not_clicked_again"),
            *tests_of(
                NEEDS_HUMAN,
                "the_detail_is_one_line_naming_the_vendor_kind_and_reopen_time",
            ),
        ),
        lambda: Scripted(checkbox, click=clicked),
        OPEN,
    ),
    scenario(
        "a checkbox that is not there yet is looked for again",
        tests_of(CHECKBOX, "a_checkbox_that_is_not_there_yet_is_looked_for_again"),
        checkbox_on_third_look,
        OPEN,
    ),
    scenario(
        "a checkbox that clears before it appears needs no click",
        tests_of(CHECKBOX, "a_checkbox_that_clears_before_it_appears_needs_no_click"),
        lambda: Scripted(after(1.0, checkbox, normal)),
        OPEN,
    ),
    scenario(
        "an automatic page that grows a checkbox gets one click",
        tests_of(CHECKBOX, "an_automatic_page_that_grows_a_checkbox_gets_one_click"),
        lambda: Scripted(grows_checkbox, click=clicked),
        OPEN,
    ),
    scenario(
        "a click that fails is treated as no checkbox",
        tests_of(CHECKBOX, "a_click_that_raises_is_treated_as_no_checkbox"),
        lambda: Scripted(checkbox, click=lambda view: Unreadable()),
        opened(URL, 2_000),
    ),
    scenario(
        "a puzzle after the click is not attempted",
        tests_of(CHECKBOX, "a_puzzle_after_the_click_is_not_attempted"),
        lambda: Scripted(puzzle_after_click, click=clicked),
        OPEN,
    ),
    scenario(
        "a consent wall is waited out until it redirects",
        tests_of(CONSENT, "a_consent_wall_is_waited_out_until_it_redirects"),
        lambda: Scripted(leaves_wall(4.0)),
        opened(CONSENT_URL),
    ),
    scenario(
        "a consent wall that stays gives up at the bound",
        tests_of(CONSENT, "a_consent_wall_that_stays_gives_up_at_the_bound"),
        lambda: Scripted(consent_wall),
        opened(CONSENT_URL),
    ),
    scenario(
        "a consent wall wait is bound by the request deadline",
        tests_of(CONSENT, "a_consent_wall_wait_is_bound_by_the_request_deadline"),
        lambda: Scripted(consent_wall),
        opened(CONSENT_URL, 3_000),
    ),
    scenario(
        "a cookie banner on an ordinary page costs no wait",
        tests_of(CONSENT, "a_cookie_banner_on_an_ordinary_page_costs_no_wait"),
        lambda: Scripted(cookie_banner),
        OPEN,
    ),
    scenario(
        "a challenge behind a consent wall is still handled",
        tests_of(CONSENT, "a_challenge_behind_a_consent_wall_is_still_handled"),
        lambda: Scripted(leaves_wall(2.0, automatic)),
        opened(CONSENT_URL),
    ),
    scenario(
        "a puzzle is never attempted or waited on",
        tests_of(PUZZLE, "a_puzzle_is_never_attempted_or_waited_on"),
        lambda: Scripted(puzzle, click=clicked),
        OPEN,
    ),
    scenario(
        "a challenge without a declared kind is a puzzle",
        (
            *tests_of(PUZZLE, "a_challenge_without_a_declared_kind_is_a_puzzle"),
            *tests_of(NEEDS_HUMAN, "an_undeclared_kind_is_reported_as_a_puzzle"),
        ),
        lambda: Scripted(undeclared, click=clicked),
        OPEN,
    ),
    scenario(
        "a page blocked on landing is refused and cools its site",
        tests_of(BLOCKED, "a_page_blocked_on_landing_is_reported_without_a_wait"),
        lambda: Scripted(blocked),
        OPEN,
        opened(OTHER_URL),
    ),
    scenario(
        "the landing status joins only the signals of its own document",
        tests_of(BLOCKED, "the_landing_status_joins_the_signals_of_its_own_document"),
        lambda: Scripted(
            protected,
            shows=lambda url: Show(
                url,
                loads=((f"{url}#top", 403),)
                if url == URL
                else ((f"{ELSEWHERE_URL}earlier", 403),),
            ),
        ),
        opened(ELSEWHERE_URL),
        OPEN,
    ),
    scenario(
        "history moves and reloads are paced, settled and recorded",
        (),
        Scripted,
        OPEN,
        opened(OTHER_URL),
        Call("page.back"),
        Call("page.forward"),
        Call("page.reload"),
    ),
    scenario(
        "a failed navigation ends with its failure",
        (),
        lambda: Scripted(shows=lambda url: ProtocolError(NAVIGATION_FAILED, "dns")),
        OPEN,
    ),
    scenario(
        "a settle that meets a browser page still records the navigation",
        (),
        lambda: Scripted(settle=failed(BROWSER_PAGE, "browser page")),
        OPEN,
    ),
    scenario(
        "a settle that fails otherwise ends the navigation",
        (),
        lambda: Scripted(settle=failed(NAVIGATION_FAILED, "gone")),
        OPEN,
    ),
    scenario(
        "a shown file joins the result",
        (),
        lambda: Scripted(
            shown_file=lambda view: DriverShownFile(
                view.url, "application/pdf", "report.pdf", 1_024
            )
        ),
        OPEN,
    ),
    scenario(
        "an account site spaces its third navigation by its gap",
        (),
        Scripted,
        OPEN,
        OPEN,
        OPEN,
        account_sites=("example.com",),
    ),
    scenario(
        "pacing that would outlast the deadline is refused",
        (),
        Scripted,
        OPEN,
        OPEN,
        opened(URL, 3_000),
        account_sites=("example.com",),
    ),
    scenario(
        "a second session waits for the first one's turn",
        (),
        lambda: Scripted(shows=lambda url: Later(1.0, Show(url))),
        Call("tab.new", session="other"),
        Call("page.open", {"url": URL}, alongside=True),
        Call("page.open", {"url": OTHER_URL}, session="other"),
        account_sites=("example.com",),
    ),
    scenario(
        "a navigation that outlasts its deadline times out",
        (),
        lambda: Scripted(shows=lambda url: Later(5.0, Show(url))),
        opened(URL, 2_000),
    ),
    scenario(
        "a slow read is abandoned at its budget",
        (),
        lambda: Scripted(lambda view: Later(2.0, normal(view))),
        OPEN,
    ),
    scenario(
        "a new tab with an address lands, refuses an unresolved challenge",
        (),
        lambda: Scripted(
            lambda view: puzzle(view) if view.url == OTHER_URL else normal(view)
        ),
        Call("tab.new", {"url": URL}),
        Advance(1.0),
        Call("tab.new", {"url": OTHER_URL}),
    ),
    scenario(
        "a tab reopens at its last address after a restart",
        (),
        Scripted,
        OPEN,
        Restart(),
        Call("page.reload"),
    ),
    scenario(
        "a redirect chain journals each load",
        (),
        lambda: Scripted(
            shows=lambda url: Show(
                OTHER_URL, loads=((URL, 301), ("about:blank", None), (OTHER_URL, 200))
            )
        ),
        OPEN,
    ),
    scenario(
        "loads during a cleared challenge are held behind it",
        (),
        lambda: Scripted(loads_more),
        OPEN,
    ),
    scenario(
        "a slow load read is journaled unclassified",
        (),
        lambda: Scripted(
            loaded=lambda view, load: Later(0.5, page(load.url, status=load.status))
        ),
        OPEN,
    ),
    scenario(
        "a challenge on a reloaded page with no new load is journaled on its own",
        (),
        lambda: Scripted(
            after(1.0, automatic, normal),
            reload=lambda view: Show(view.url, view.title, loads=()),
        ),
        OPEN,
        Call("page.reload"),
    ),
)


def record(entry: Scenario) -> dict[str, object]:
    vectors = recorded(
        entry.name,
        entry.covers,
        entry.pages(),
        entry.moves,
        account_sites=entry.account_sites,
    )
    return {**vectors, "account_sites": list(entry.account_sites)}


def compact(value: object) -> str:
    return json.dumps(value, separators=(",", ":"))


def rendered(scenarios: Sequence[dict[str, object]]) -> str:
    lines = ["["]
    for index, entry in enumerate(scenarios):
        heading = {
            key: value for key, value in entry.items() if key not in {"runs", "steps"}
        }
        lines.append("{")
        lines.extend(
            f"{json.dumps(key)}: {compact(value)}," for key, value in heading.items()
        )
        for key in ("runs", "steps"):
            items = entry[key]
            assert isinstance(items, list)
            lines.append(f"{json.dumps(key)}: [")
            lines.append(",\n".join(compact(item) for item in items))
            lines.append("]," if key == "runs" else "]")
        lines.append("}," if index < len(scenarios) - 1 else "}")
    lines.append("]")
    return "\n".join(lines) + "\n"


class NavigationVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_the_python_broker_does(self) -> None:
        text = rendered([record(entry) for entry in SCENARIOS])
        if os.environ.get(WRITE_VARIABLE) == "1":
            VECTORS.write_text(text, encoding="utf-8")
        self.assertEqual(
            text,
            VECTORS.read_text(encoding="utf-8") if VECTORS.exists() else "",
            f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
            "unittest tests.test_navigation_vectors",
        )

    def test_scenario_names_are_unique(self) -> None:
        names = [entry.name for entry in SCENARIOS]
        self.assertEqual(len(names), len(set(names)))

    def test_every_challenge_case_has_a_scenario(self) -> None:
        covered = {name for entry in SCENARIOS for name in entry.covers}
        cases = {
            f"{case}.{name}"
            for case in CHALLENGE_CASES
            for name in unittest.defaultTestLoader.getTestCaseNames(
                getattr(test_challenges, case)
            )
        }
        self.assertEqual(cases, covered)


if __name__ == "__main__":
    unittest.main()
