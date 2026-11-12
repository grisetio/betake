from __future__ import annotations

import re
from collections import deque
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from typing import Final

from .download_claims import LATE_DOWNLOADS_KEY
from .driver import LOADING_KEY
from .journal import (
    UNKNOWN_VALUE,
    USAGE_LOOP_LENGTH,
    Answer,
    EventOutcome,
    RequestUsage,
    ResultFlag,
    UsageCount,
    UsageTable,
    answer,
    count_bucket,
    gap_bucket,
    is_skill_hash,
)
from .registry import (
    CommandKind,
    command_for_path,
    commands_for_recovery_tags,
    error_recovery_tags,
    warning_recovery_tags,
)

MINTED_RANGES_KEPT: Final[int] = 512
NO_ACTION: Final[str] = ""
RESULT_FLAG_KEYS: Final[Mapping[str, ResultFlag]] = {
    "no_effect": ResultFlag.NO_EFFECT,
    "downloads": ResultFlag.DOWNLOADS,
    LOADING_KEY: ResultFlag.LOADING,
}
_PUBLIC_REF = re.compile(r"@e([1-9][0-9]*)")


@dataclass(frozen=True, slots=True)
class ClientUsage:
    skill_hash: str | None = None
    stderr_discarded: bool | None = None

    def __post_init__(self) -> None:
        if self.skill_hash is not None and not is_skill_hash(self.skill_hash):
            raise ValueError("skill hash must be a short hex digest")
        if (
            self.stderr_discarded is not None
            and type(self.stderr_discarded) is not bool
        ):
            raise ValueError("stderr discarded must be a boolean")


NO_CLIENT_USAGE: Final[ClientUsage] = ClientUsage()


@dataclass(frozen=True, slots=True)
class CommandStep:
    session: str
    operation: str
    kind: CommandKind | None
    outcome: EventOutcome
    error_code: str | None = None
    tab_id: str | None = None
    site: str | None = None
    hands_off: bool = False
    result: Mapping[str, object] | None = None
    warning_codes: tuple[str, ...] = ()
    ref: str | None = None
    minted: range = range(0)
    client: ClientUsage = NO_CLIENT_USAGE

    @property
    def succeeded(self) -> bool:
        return self.outcome is EventOutcome.SUCCEEDED


@dataclass(frozen=True, slots=True)
class _Minted:
    refs: range
    operation: str
    index: int


@dataclass(frozen=True, slots=True)
class _Previous:
    operation: str
    outcome: EventOutcome
    error_code: str | None
    hint: tuple[str, ...]


@dataclass(slots=True)
class _Streak:
    error_code: str
    failures: int = 1


@dataclass(slots=True)
class _Run:
    error_code: str
    length: int = 1


@dataclass(slots=True)
class _TabUsage:
    pseudonym: str
    previous: _Previous | None = None
    streaks: dict[CommandKind, _Streak] = field(default_factory=dict)
    runs: dict[CommandKind, _Run] = field(default_factory=dict)
    handed_back_at: float | None = None
    refused_since_handoff: int = 0


@dataclass(slots=True)
class _SessionUsage:
    commands: int = 0
    last_at: float | None = None
    tabs: dict[str, _TabUsage] = field(default_factory=dict)
    minted: deque[_Minted] = field(
        default_factory=lambda: deque(maxlen=MINTED_RANGES_KEPT)
    )


def ref_number(public_ref: str) -> int | None:
    matched = _PUBLIC_REF.fullmatch(public_ref)
    return None if matched is None else int(matched.group(1))


def result_flags(result: Mapping[str, object] | None) -> frozenset[ResultFlag]:
    if result is None:
        return frozenset()
    return frozenset(flag for key, flag in RESULT_FLAG_KEYS.items() if result.get(key))


def late_download_actions(result: Mapping[str, object] | None) -> tuple[str, ...]:
    entries = None if result is None else result.get(LATE_DOWNLOADS_KEY)
    if not isinstance(entries, Sequence) or isinstance(entries, str):
        return ()
    return tuple(
        _late_download_action(entry) for entry in entries if isinstance(entry, Mapping)
    )


def _late_download_action(entry: Mapping[object, object]) -> str:
    after = entry.get("after")
    command = command_for_path(after) if isinstance(after, str) else None
    return NO_ACTION if command is None else command.operation


def shown_hint(
    operation: str, error_code: str | None, warning_codes: Iterable[str]
) -> tuple[str, ...]:
    tags = () if error_code is None else error_recovery_tags(error_code, operation)
    for code in warning_codes:
        tags = (*tags, *warning_recovery_tags(code))
    return tuple(dict.fromkeys(tags))


def follows_hint(hint: tuple[str, ...], operation: str) -> bool:
    return any(
        command.operation == operation for command in commands_for_recovery_tags(hint)
    )


class UsageTracker:
    def __init__(self, betake_version: str) -> None:
        self._version = betake_version
        self._sessions: dict[str, _SessionUsage] = {}

    def forget(self, session: str) -> None:
        self._sessions.pop(session, None)

    def finish(
        self, step: CommandStep, now: float
    ) -> tuple[RequestUsage, tuple[UsageCount, ...]]:
        session = self._sessions.setdefault(step.session, _SessionUsage())
        session.commands += 1
        index = session.commands
        gap_ms = (
            None
            if session.last_at is None
            else max(0, int((now - session.last_at) * 1_000))
        )
        session.last_at = now
        if step.minted:
            session.minted.append(_Minted(step.minted, step.operation, index))
        skill = step.client.skill_hash or UNKNOWN_VALUE
        counts = _Counts(self._version, skill)
        code = step.error_code or ""
        counts.add(
            UsageTable.COMMANDS,
            step.operation,
            step.outcome.value,
            code,
            gap_bucket(gap_ms).value,
            answer(step.client.stderr_discarded).value,
        )
        flags = result_flags(step.result)
        for flag in sorted(flags):
            counts.add(UsageTable.FLAGS, step.operation, flag.value)
        late = late_download_actions(step.result)
        for action in late:
            counts.add(UsageTable.FLAGS, action, ResultFlag.LATE_DOWNLOAD.value)
        ref_origin, ref_age = self._ref_origin(session, step.ref, index)
        if step.ref is not None:
            counts.add(
                UsageTable.REFS,
                step.operation,
                ref_origin or "",
                count_bucket(ref_age).value,
                step.outcome.value,
                code,
            )
        if step.site is not None:
            counts.add(
                UsageTable.SITES, step.site, step.operation, step.outcome.value, code
            )
        hint = shown_hint(step.operation, step.error_code, step.warning_codes)
        tab = None if step.tab_id is None else self._tab(session, step.tab_id)
        followed: bool | None = None
        if tab is not None:
            followed = self._follow_tab(tab, step, counts, now)
            tab.previous = _Previous(
                step.operation, step.outcome, step.error_code, hint
            )
        return (
            RequestUsage(
                tab=None if tab is None else tab.pseudonym,
                site=step.site,
                ref_origin=ref_origin,
                ref_age=ref_age,
                flags=flags,
                late_download_after=late,
                hint=hint,
                followed_hint=followed,
                gap_ms=gap_ms,
                stderr_discarded=step.client.stderr_discarded,
                skill_hash=step.client.skill_hash,
            ),
            counts.rows,
        )

    @staticmethod
    def _tab(session: _SessionUsage, tab_id: str) -> _TabUsage:
        tab = session.tabs.get(tab_id)
        if tab is None:
            tab = _TabUsage(f"t{len(session.tabs) + 1}")
            session.tabs[tab_id] = tab
        return tab

    @staticmethod
    def _ref_origin(
        session: _SessionUsage, public_ref: str | None, index: int
    ) -> tuple[str | None, int | None]:
        number = None if public_ref is None else ref_number(public_ref)
        if number is None:
            return None, None
        for minted in reversed(session.minted):
            if number in minted.refs and minted.index < index:
                return minted.operation, index - minted.index
        return None, None

    @staticmethod
    def _follow_tab(
        tab: _TabUsage, step: CommandStep, counts: _Counts, now: float
    ) -> bool | None:
        previous = tab.previous
        followed = (
            None
            if previous is None or not previous.hint
            else follows_hint(previous.hint, step.operation)
        )
        if previous is not None and previous.outcome is not EventOutcome.SUCCEEDED:
            counts.add(
                UsageTable.AFTER_ERROR,
                previous.operation,
                previous.error_code or "",
                step.operation,
                step.outcome.value,
                step.error_code or "",
                (Answer.NOT_APPLICABLE if followed is None else answer(followed)).value,
            )
        kind = step.kind
        if kind is not None:
            if step.succeeded:
                streak = tab.streaks.pop(kind, None)
                tab.runs.pop(kind, None)
                if streak is not None:
                    counts.add(
                        UsageTable.RECOVERY,
                        kind.value,
                        streak.error_code,
                        count_bucket(streak.failures).value,
                        step.operation,
                        "" if previous is None else previous.operation,
                    )
            else:
                failure = step.error_code or ""
                streak = tab.streaks.get(kind)
                if streak is None:
                    tab.streaks[kind] = _Streak(failure)
                else:
                    streak.failures += 1
                run = tab.runs.get(kind)
                if run is None or run.error_code != failure:
                    run = tab.runs[kind] = _Run(failure)
                else:
                    run.length += 1
                if run.length == USAGE_LOOP_LENGTH:
                    counts.add(UsageTable.LOOPS, kind.value, failure)
        if step.hands_off:
            if step.succeeded:
                tab.handed_back_at = now
                tab.refused_since_handoff = 0
        elif tab.handed_back_at is not None and kind is CommandKind.ACTION:
            if step.succeeded:
                counts.add(
                    UsageTable.HANDOFF,
                    step.operation,
                    gap_bucket(max(0, int((now - tab.handed_back_at) * 1_000))).value,
                    count_bucket(tab.refused_since_handoff).value,
                )
                tab.handed_back_at = None
            else:
                tab.refused_since_handoff += 1
        return followed


class _Counts:
    def __init__(self, version: str, skill: str) -> None:
        self._version = version
        self._skill = skill
        self.rows: tuple[UsageCount, ...] = ()

    def add(self, table: UsageTable, *keys: str) -> None:
        self.rows = (*self.rows, UsageCount(table, keys, self._version, self._skill))
