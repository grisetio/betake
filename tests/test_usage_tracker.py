from __future__ import annotations

import unittest
from collections.abc import Mapping

from betake.download_claims import LATE_DOWNLOADS_KEY
from betake.driver import LOADING_KEY
from betake.journal import (
    Answer,
    CountBucket,
    EventOutcome,
    GapBucket,
    ResultFlag,
    UsageCount,
    UsageTable,
)
from betake.registry import (
    REGISTRY,
    Audience,
    CommandKind,
    command_for_operation,
    commands_for_recovery_tags,
    error_recovery_tags,
    warning_recovery_tags,
)
from betake.usage import NO_ACTION, ClientUsage, CommandStep, UsageTracker

BLOCKED = "browser_state_changed"
CLIENT = ClientUsage("0123456789abcdef", stderr_discarded=True)


def step(
    operation: str,
    outcome: EventOutcome = EventOutcome.SUCCEEDED,
    *,
    error_code: str | None = None,
    session: str = "session-a",
    tab_id: str | None = "tab-7",
    result: Mapping[str, object] | None = None,
    ref: str | None = None,
    minted: range = range(0),
    warning_codes: tuple[str, ...] = (),
) -> CommandStep:
    command = command_for_operation(operation)
    assert command is not None
    return CommandStep(
        session=session,
        operation=operation,
        kind=command.kind,
        outcome=outcome,
        error_code=error_code,
        tab_id=tab_id,
        site="mail.example",
        hands_off=operation == "tab.take_back",
        result=result,
        warning_codes=warning_codes,
        ref=ref,
        minted=minted,
        client=CLIENT,
    )


def failed(operation: str, code: str = BLOCKED, **kwargs: object) -> CommandStep:
    return step(operation, EventOutcome.FAILED, error_code=code, **kwargs)  # pyright: ignore[reportArgumentType]


def of(counts: tuple[UsageCount, ...], table: UsageTable) -> list[tuple[str, ...]]:
    return [count.keys for count in counts if count.table is table]


def hinted_operations(error_code: str, operation: str) -> set[str]:
    return {
        command.operation
        for command in commands_for_recovery_tags(
            error_recovery_tags(error_code, operation)
        )
    }


class UsageTrackerTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tracker = UsageTracker("0.1.0")
        self.now = 1_000.0

    def finish(self, command: CommandStep, after: float = 1.0):
        self.now += after
        return self.tracker.finish(command, self.now)

    def test_tabs_get_session_pseudonyms_that_do_not_carry_the_tab(self) -> None:
        first, _ = self.finish(step("page.read", tab_id="tab-7"))
        second, _ = self.finish(step("page.read", tab_id="tab-9"))
        again, _ = self.finish(step("page.read", tab_id="tab-7"))
        other, _ = self.finish(step("page.read", session="session-b", tab_id="tab-9"))
        self.assertEqual(
            ("t1", "t2", "t1", "t1"),
            tuple(usage.tab for usage in (first, second, again, other)),
        )
        self.tracker.forget("session-a")
        reset, _ = self.finish(step("page.read", tab_id="tab-9"))
        self.assertEqual("t1", reset.tab)

    def test_a_ref_names_the_command_that_minted_it_and_how_long_ago(self) -> None:
        self.finish(step("page.read", minted=range(1, 11)))
        self.finish(step("page.find_label", minted=range(11, 13)))
        self.finish(step("page.get_url"))
        usage, counts = self.finish(step("page.click", ref="@e4"))
        self.assertEqual(("page.read", 3), (usage.ref_origin, usage.ref_age))
        self.assertEqual(
            [("page.click", "page.read", CountBucket.FEW.value, "succeeded", "")],
            of(counts, UsageTable.REFS),
        )
        unknown, counts = self.finish(step("page.click", ref="@e99"))
        self.assertEqual((None, None), (unknown.ref_origin, unknown.ref_age))
        self.assertEqual(
            [("page.click", "", CountBucket.UNKNOWN.value, "succeeded", "")],
            of(counts, UsageTable.REFS),
        )

    def test_result_flags_come_from_the_requests_own_result_keys(self) -> None:
        usage, counts = self.finish(
            step(
                "page.click",
                result={"changed": True, "downloads": [{"saved": True}]},
            )
        )
        self.assertEqual(frozenset({ResultFlag.DOWNLOADS}), usage.flags)
        self.assertEqual([("page.click", "downloads")], of(counts, UsageTable.FLAGS))
        quiet, _ = self.finish(step("page.click", result={"no_effect": True}))
        self.assertEqual(frozenset({ResultFlag.NO_EFFECT}), quiet.flags)
        caught, counts = self.finish(
            step("page.click", result={LOADING_KEY: {"url": "https://slow.example/"}})
        )
        self.assertEqual(frozenset({ResultFlag.LOADING}), caught.flags)
        self.assertEqual([("page.click", "loading")], of(counts, UsageTable.FLAGS))
        self.assertNotIn("slow.example", repr(caught))

    def test_a_late_download_counts_against_the_action_that_started_it(
        self,
    ) -> None:
        carrier, counts = self.finish(
            step(
                "page.get_url",
                tab_id="tab-9",
                result={
                    "url": "https://mail.example/",
                    LATE_DOWNLOADS_KEY: [
                        {"tab_id": "tab-7", "after": "click"},
                        {"tab_id": "tab-7", "after": "click"},
                        {"tab_id": "tab-8"},
                        {"tab_id": "tab-8", "after": "page.click"},
                    ],
                },
            )
        )
        self.assertEqual(frozenset(), carrier.flags)
        self.assertEqual(
            ("page.click", "page.click", NO_ACTION, NO_ACTION),
            carrier.late_download_after,
        )
        self.assertEqual(
            [(action, "late_download") for action in carrier.late_download_after],
            of(counts, UsageTable.FLAGS),
        )
        self.assertEqual(
            [
                ("page.click", "late_download"),
                ("page.click", "late_download"),
                (NO_ACTION, "late_download"),
                (NO_ACTION, "late_download"),
            ],
            of(counts, UsageTable.FLAGS),
        )

    def test_a_late_download_carried_by_wait_download_counts_against_its_action(
        self,
    ) -> None:
        self.finish(step("page.click", result={"changed": True}))
        waited, counts = self.finish(
            step(
                "page.wait_download",
                tab_id=None,
                result={LATE_DOWNLOADS_KEY: [{"tab_id": "tab-7", "after": "click"}]},
            )
        )
        self.assertEqual(("page.click",), waited.late_download_after)
        self.assertEqual(frozenset(), waited.flags)
        self.assertEqual(
            [("page.click", "late_download")], of(counts, UsageTable.FLAGS)
        )

    def test_hint_followed_is_decided_by_the_next_command_on_the_tab(self) -> None:
        hinted = hinted_operations(BLOCKED, "page.click")
        self.assertTrue(hinted)
        unhinted = next(
            command.operation
            for command in REGISTRY
            if command.audience is Audience.MODEL
            and command.kind is CommandKind.OBSERVATION
            and command.operation not in hinted
        )
        shown, _ = self.finish(failed("page.click"))
        self.assertEqual(error_recovery_tags(BLOCKED, "page.click"), shown.hint)
        other_tab, _ = self.finish(step(min(hinted), tab_id="tab-other"))
        self.assertIsNone(other_tab.followed_hint)
        ignored, counts = self.finish(step(unhinted))
        self.assertIs(False, ignored.followed_hint)
        self.assertEqual(
            [("page.click", BLOCKED, unhinted, "succeeded", "", Answer.NO.value)],
            of(counts, UsageTable.AFTER_ERROR),
        )
        self.finish(failed("page.click"))
        followed, counts = self.finish(step(min(hinted)))
        self.assertIs(True, followed.followed_hint)
        self.assertEqual(Answer.YES.value, of(counts, UsageTable.AFTER_ERROR)[0][-1])
        after_success, _ = self.finish(step("page.read"))
        self.assertIsNone(after_success.followed_hint)

    def test_a_read_after_a_blocked_or_stale_action_follows_the_hint(self) -> None:
        for code in (BLOCKED, "stale_ref"):
            self.finish(failed("page.click", code))
            usage, _ = self.finish(step("page.read"))
            with self.subTest(code=code):
                self.assertIs(True, usage.followed_hint)

    def test_warnings_show_their_hint_too(self) -> None:
        usage, _ = self.finish(step("page.read", warning_codes=("browser_restarted",)))
        self.assertEqual(warning_recovery_tags("browser_restarted"), usage.hint)

    def test_gap_is_time_since_the_previous_command_in_the_session(self) -> None:
        first, counts = self.finish(step("page.read"))
        self.assertIsNone(first.gap_ms)
        self.assertEqual(GapBucket.FIRST.value, of(counts, UsageTable.COMMANDS)[0][3])
        later, counts = self.finish(step("page.read", tab_id="tab-9"), after=42.5)
        self.assertEqual(42_500, later.gap_ms)
        self.assertEqual(
            [("page.read", "succeeded", "", GapBucket.UNDER_2M.value, "yes")],
            of(counts, UsageTable.COMMANDS),
        )

    def test_a_retry_loop_is_counted_once_and_tries_until_success(self) -> None:
        loops: list[tuple[str, ...]] = []
        for operation in (
            "page.open",
            "page.fill",
            "page.type",
            "page.press",
            "page.click",
        ):
            _, counts = self.finish(failed(operation))
            loops += of(counts, UsageTable.LOOPS)
            _, counts = self.finish(step("page.read"))
            self.assertEqual([], of(counts, UsageTable.RECOVERY))
        self.assertEqual([("action", BLOCKED)], loops)
        self.finish(step("page.snapshot"))
        _, counts = self.finish(step("page.click"))
        self.assertEqual(
            [("action", BLOCKED, CountBucket.FEW.value, "page.click", "page.snapshot")],
            of(counts, UsageTable.RECOVERY),
        )
        _, counts = self.finish(step("page.click"))
        self.assertEqual([], of(counts, UsageTable.RECOVERY))

    def test_a_different_failure_starts_a_new_run(self) -> None:
        loops: list[tuple[str, ...]] = []
        for code in (BLOCKED, BLOCKED, "stale_ref", BLOCKED, BLOCKED):
            _, counts = self.finish(failed("page.click", code))
            loops += of(counts, UsageTable.LOOPS)
        self.assertEqual([], loops)

    def test_handoff_return_counts_time_and_refusals_to_the_first_action(
        self,
    ) -> None:
        self.finish(step("tab.handoff"))
        self.finish(step("tab.take_back"), after=600)
        self.finish(failed("page.click"), after=10)
        self.finish(step("page.read"), after=5)
        self.finish(failed("page.fill"), after=5)
        _, counts = self.finish(step("page.click"), after=20)
        self.assertEqual(
            [("page.click", GapBucket.UNDER_2M.value, CountBucket.TWO.value)],
            of(counts, UsageTable.HANDOFF),
        )
        _, counts = self.finish(step("page.click"))
        self.assertEqual([], of(counts, UsageTable.HANDOFF))

    def test_maintenance_commands_have_no_tab(self) -> None:
        usage, counts = self.finish(
            CommandStep(
                session="session-a",
                operation="detection.report",
                kind=CommandKind.OBSERVATION,
                outcome=EventOutcome.SUCCEEDED,
                client=CLIENT,
            )
        )
        self.assertIsNone(usage.tab)
        self.assertEqual(1, len(counts))
        self.assertEqual("0123456789abcdef", counts[0].skill_hash)


if __name__ == "__main__":
    unittest.main()
