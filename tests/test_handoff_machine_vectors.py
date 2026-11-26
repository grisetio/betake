from __future__ import annotations

import unittest
from collections.abc import Callable

from betake.handoff import MAX_SUPERSEDED, ViewEntry
from tests.core_vectors import assert_recorded
from tests.handoff_machine_stage import Stage

MODULE = "tests.test_handoff_machine_vectors"
MINUTE = 60_000_000
SECOND = 1_000_000
FIRST = "a" * 32
SECOND_VIEWER = "b" * 32


def started_and_taken_back(stage: Stage) -> None:
    stage.hand_over()
    stage.command("page.read")
    stage.advance(MINUTE + 1)
    stage.command("page.read")
    stage.advance(57 * MINUTE)
    stage.command("page.click", {"ref": "@e1"})
    stage.take_back()
    stage.take_back()


def repeated_start(stage: Stage) -> None:
    stage.hand_over()
    stage.advance(10 * MINUTE)
    stage.hand_over(reason="Something else", timeout_ms=60_000)
    stage.viewer_connects("first")
    stage.hand_over()
    stage.take_back()
    stage.hand_over(timeout_ms=1_000)
    stage.take_back()


def timed_out(stage: Stage) -> None:
    stage.hand_over(timeout_ms=60_000)
    stage.command("page.read")
    stage.advance(MINUTE - 1)
    stage.command("page.read")
    stage.advance(1)
    stage.command("page.press", {"key": "Enter"})
    stage.take_back()
    stage.command("page.press", {"key": "Enter"})
    stage.take_back()


def timed_out_then_handed_over_again(stage: Stage) -> None:
    stage.hand_over(timeout_ms=1_000)
    stage.advance(SECOND)
    stage.hand_over()
    stage.take_back()
    stage.take_back()


def person_active(stage: Stage) -> None:
    stage.hand_over()
    stage.viewer_connects("first")
    stage.take_back()
    stage.hand_over()
    stage.viewer_connects("first")
    stage.person_types("first")
    stage.take_back()
    stage.advance(5 * SECOND - 1)
    stage.take_back()
    stage.advance(1)
    stage.take_back()


def person_active_while_forwarding(stage: Stage) -> None:
    stage.hand_over()
    stage.viewer_connects("first")
    stage.hold_forwards()
    stage.person_types("first")
    stage.advance(30 * SECOND)
    stage.take_back()
    stage.forward_ends()
    stage.take_back()
    stage.advance(5 * SECOND)
    stage.take_back()


def person_steps_through_history(stage: Stage) -> None:
    stage.hand_over()
    stage.viewer_connects("first")
    stage.person_steps_back("first")
    stage.take_back()
    stage.advance(5 * SECOND)
    stage.take_back()


def timeout_while_person_active(stage: Stage) -> None:
    stage.hand_over(timeout_ms=60_000)
    stage.viewer_connects("first")
    stage.advance(58 * SECOND)
    stage.person_types("first")
    stage.advance(2 * SECOND)
    stage.take_back()


def viewers_replace_and_resume(stage: Stage) -> None:
    stage.hand_over()
    stage.viewer_connects("first", identity=FIRST)
    stage.viewer_connects("second", identity=SECOND_VIEWER)
    stage.viewer_connects("first again", identity=FIRST)
    stage.viewer_connects("second again", identity=SECOND_VIEWER)
    stage.viewer_connects("unnamed")
    stage.viewer_connects("second once more", identity=SECOND_VIEWER)
    stage.viewer_connects("another unnamed")
    stage.viewer_connects("third", identity="c" * 32)
    stage.viewer_connects("malformed", identity="xyz")
    stage.viewer_leaves("third")
    stage.viewer_connects("first returns", identity=FIRST)
    stage.viewer_connects("third returns", identity="c" * 32)
    stage.take_back()
    stage.viewer_connects("late", identity=FIRST)


def superseded_viewers_are_forgotten_past_the_limit(stage: Stage) -> None:
    stage.hand_over()
    names = [f"{number:032x}" for number in range(MAX_SUPERSEDED + 2)]
    for name in names:
        stage.viewer_connects(name, identity=name)
    stage.viewer_connects("first back", identity=names[0])
    stage.viewer_connects("oldest kept", identity=names[2])
    stage.take_back()


def nothing_the_viewer_does_ends_a_handoff(stage: Stage) -> None:
    stage.hand_over()
    stage.viewer_connects("first")
    for kind in ("done", "cancel", "resume", "end"):
        stage.viewer_says("first", {"type": kind})
    stage.viewer_leaves("first")
    stage.viewer_connects("second")
    stage.take_back()


def take_back_races_the_timeout(stage: Stage) -> None:
    stage.hand_over(timeout_ms=300)
    stage.viewer_connects("first")
    stage.hold_return()
    stage.advance(300_000)
    stage.command("page.read")
    stage.hand_over()
    stage.viewer_connects("late")
    stage.take_back(waits=True)
    stage.take_back()


def viewing_until_the_farewell_is_sent(stage: Stage) -> None:
    stage.hand_over(timeout_ms=1_000)
    stage.viewer_connects("first")
    stage.hold_return()
    stage.hold_farewells()
    stage.advance(SECOND)
    stage.hand_over()
    stage.viewer_connects("late")
    stage.send_farewells()
    stage.hand_over()
    stage.release_return()
    stage.take_back()


def take_back_waits_for_a_closing_tab(stage: Stage) -> None:
    stage.hand_over()
    stage.hold_return()
    stage.tab_closes("tab-1")
    stage.take_back(tab="tab-1", waits=True)
    stage.take_back(tab="tab-1")


def closed_tab(stage: Stage) -> None:
    stage.hand_over()
    stage.viewer_connects("first")
    stage.tab_closes("tab-1")
    stage.take_back(tab="tab-1")
    stage.take_back(tab="tab-1")


def closed_after_the_timeout(stage: Stage) -> None:
    stage.hand_over(timeout_ms=1_000)
    stage.advance(SECOND)
    stage.tab_closes("tab-1")
    stage.take_back(tab="tab-1")


def browser_stops(stage: Stage) -> None:
    stage.hand_over()
    stage.viewer_connects("first")
    stage.browser_stops()
    stage.take_back(tab="tab-1")


def browser_stops_after_a_take_back(stage: Stage) -> None:
    stage.hand_over()
    stage.take_back()
    stage.browser_stops()
    stage.command("page.press", {"key": "Enter"})


def forgotten_session(stage: Stage) -> None:
    stage.hand_over(timeout_ms=1_000)
    stage.advance(SECOND)
    stage.session_forgotten()
    stage.take_back(tab="tab-1")


def other_tabs_and_sessions(stage: Stage) -> None:
    stage.hand_over()
    stage.command("page.read")
    stage.command("tab.select", {"tab_id": "tab-1"})
    stage.command("tab.close", {"tab_id": "tab-1"})
    stage.command("tab.new", {"url": "https://other.example/"})
    stage.command("page.read", {"tab_id": "tab-2"})
    stage.command("page.read")
    stage.command("tab.list")
    stage.command("tab.list", session="other-agent")
    stage.command("page.read", session="other-agent")
    stage.take_back(session="other-agent")
    stage.hand_over(tab="tab-1")
    stage.take_back()
    stage.command("page.press", {"key": "Enter", "tab_id": "tab-1"})
    stage.command("page.press", {"key": "Enter"})
    stage.take_back()
    stage.take_back(tab="tab-7")


def a_tab_named_off_the_wire_is_not_taken_back(stage: Stage) -> None:
    stage.hand_over()
    stage.take_back(tab="tab-01")
    stage.take_back()


def two_tabs_handed_over(stage: Stage) -> None:
    stage.command("tab.new", {"url": "https://other.example/"})
    stage.command("tab.new", {"url": "https://third.example/"})
    stage.hand_over(tab="tab-1", timeout_ms=60_000)
    stage.hand_over(tab="tab-2")
    stage.take_back()
    stage.advance(MINUTE)
    stage.take_back()
    stage.take_back(tab="tab-2")
    stage.take_back()
    stage.take_back()


def acting_after_a_handoff(stage: Stage) -> None:
    refless: tuple[tuple[str, dict[str, object]], ...] = (
        ("page.press", {"key": "Enter"}),
        ("page.scroll", {"direction": "down", "pixels": 300}),
        ("page.click", {"at": [10, 10]}),
        ("page.click", {"ref": "@e1", "at": [10, 10]}),
        ("page.reload", {}),
        ("page.back", {}),
        ("page.forward", {}),
    )
    for operation, arguments in (
        ("page.read", {}),
        ("page.snapshot", {}),
        ("page.snapshot", {"interactive": True}),
        ("page.look", {}),
        ("page.open", {"url": "https://other.example/"}),
    ):
        stage.hand_over()
        stage.take_back()
        for refused, refused_arguments in refless:
            stage.command(refused, refused_arguments)
        stage.command("page.find_label", {"label": "Continue"})
        stage.command("page.press", {"key": "a"})
        stage.command("page.press", {"ref": "@e1", "key": "a"})
        stage.command("page.press", {"key": "a"})
        for scoped in ("page.read", "page.snapshot", "page.look"):
            stage.command(scoped, {"ref": "@e1"})
            stage.command("page.press", {"key": "a"})
        stage.command("page.get_url")
        stage.command("tab.list")
        stage.command("page.press", {"key": "a"})
        stage.command(operation, arguments)
        stage.command("page.press", {"key": "a"})


def a_failed_look_shows_nothing(stage: Stage) -> None:
    stage.hand_over()
    stage.take_back()
    stage.command("page.read", {"ref": "@e99"})
    stage.command("page.open", {"url": "not a url"})
    stage.command("page.press", {"key": "a"})


def view_falls_back(stage: Stage) -> None:
    stage.hand_over()
    stage.viewer_connects("first")
    stage.view_falls_back("no_candidates")
    stage.command("tab.list")
    stage.command("tab.list")
    stage.command("tab.list", session="other-agent")
    stage.view_falls_back("ice_timeout")
    stage.command("page.read")
    stage.command("tab.list")
    stage.hand_over()
    stage.view_falls_back("no_h264")
    stage.person_types("first")
    stage.take_back()
    stage.command("tab.list")
    stage.advance(5 * SECOND)
    stage.take_back()
    stage.command("tab.list")


def view_fell_back_before_the_timeout(stage: Stage) -> None:
    stage.hand_over(timeout_ms=1_000)
    stage.view_falls_back("no_candidates")
    stage.advance(SECOND)
    stage.command("tab.list")
    stage.take_back()
    stage.hand_over(timeout_ms=1_000)
    stage.view_falls_back("no_h264")
    stage.hand_over()
    stage.advance(SECOND)
    stage.take_back()


def fallback_told_while_returning(stage: Stage) -> None:
    stage.hand_over(timeout_ms=1_000)
    stage.view_falls_back("ice_timeout")
    stage.hold_return()
    stage.advance(SECOND)
    stage.command("tab.list")
    stage.command("page.read")
    stage.release_return()
    stage.take_back()


def start_refused(stage: Stage) -> None:
    stage.hold_pointer("tab-1")
    stage.hand_over()
    stage.take_back()
    stage.release_pointer("tab-1")
    stage.hand_over()
    stage.hold_pointer("tab-1")
    stage.hand_over()
    stage.take_back()


def view_not_set_up(stage: Stage) -> None:
    stage.hold_pointer("tab-1")
    stage.hand_over()
    stage.take_back()
    stage.command("page.press", {"key": "Enter"})


def view_cannot_open(stage: Stage) -> None:
    stage.hand_over(timeout_ms=1_000)
    stage.advance(SECOND)
    stage.admit_fails = True
    stage.hand_over()
    stage.take_back()
    stage.command("page.press", {"key": "Enter"})


def view_unavailable(stage: Stage) -> None:
    stage.entry_instead = ViewEntry(None, "the tailnet node is signed out")
    stage.hand_over()
    stage.entry_instead = ViewEntry(None, None, "the certificate is not ready yet")
    stage.hand_over()
    stage.entry_instead = ViewEntry(None, "")
    stage.hand_over()
    stage.entry_instead = ViewEntry("https://view.example/h/token/", None, "slow")
    stage.hand_over()
    stage.take_back()


SCENARIOS: tuple[Callable[[Stage], None], ...] = (
    started_and_taken_back,
    repeated_start,
    timed_out,
    timed_out_then_handed_over_again,
    person_active,
    person_active_while_forwarding,
    person_steps_through_history,
    timeout_while_person_active,
    viewers_replace_and_resume,
    superseded_viewers_are_forgotten_past_the_limit,
    nothing_the_viewer_does_ends_a_handoff,
    take_back_races_the_timeout,
    viewing_until_the_farewell_is_sent,
    take_back_waits_for_a_closing_tab,
    closed_tab,
    closed_after_the_timeout,
    browser_stops,
    browser_stops_after_a_take_back,
    forgotten_session,
    other_tabs_and_sessions,
    a_tab_named_off_the_wire_is_not_taken_back,
    two_tabs_handed_over,
    acting_after_a_handoff,
    a_failed_look_shows_nothing,
    view_falls_back,
    view_fell_back_before_the_timeout,
    fallback_told_while_returning,
    start_refused,
    view_cannot_open,
    view_unavailable,
)


def played(scenario: Callable[[Stage], None]) -> dict[str, object]:
    stage = Stage(tailnet_not_set_up=scenario is view_not_set_up)
    try:
        scenario(stage)
    finally:
        stage.close()
    return {"name": scenario.__name__, "steps": stage.steps}


class HandoffMachineVectorTests(unittest.TestCase):
    maxDiff = None

    def test_custody_vectors_are_what_the_broker_does(self) -> None:
        assert_recorded(
            self,
            "handoff/custody.json",
            MODULE,
            [played(scenario) for scenario in (*SCENARIOS, view_not_set_up)],
        )


if __name__ == "__main__":
    unittest.main()
