from __future__ import annotations

import ast
import json
import unittest
from collections.abc import Callable
from datetime import UTC, datetime
from pathlib import Path
from types import SimpleNamespace
from typing import cast

from betake import broker, observation
from betake.broker import Broker, BrowserState
from betake.challenges import ChallengeNeedsHuman, ChallengeResolution
from betake.driver import NavigationFailureReason, navigation_failure
from betake.launch_failures import LaunchFailure, LaunchFailureCause
from betake.page_classifier import ChallengeKind
from betake.protocol import ProtocolError, ProtocolViolation
from betake.protocol.compatibility import ensure_operation_available
from betake.protocol.errors import (
    AUTHENTICATION_FAILED,
    BROWSER_CRASHED,
    BROWSER_PAGE,
    BROWSER_STATE_CHANGED,
    JOURNAL_FAILED,
    OUTPUT_TOO_LARGE,
    PROTOCOL_VIOLATION,
    QUEUE_TIMEOUT,
    STABLE_ERROR_CODES,
    UNEXPECTED_FAILURE_DETAIL,
    UNKNOWN_OUTCOME,
    WRONG_TAB_KIND,
)
from betake.protocol.framing import FRAME_OUTPUT_TOO_LARGE_DETAIL
from betake.protocol.requests import Request
from betake.protocol.version import ProtocolRange, negotiate
from betake.session import session_identity
from betake.site_pacing import PacingTimeout, SiteBlocked, SiteCoolingDown
from betake.supervision import SupervisionPolicy
from betake.tab_state import TabState
from tests.core_vectors import assert_recorded

MODULE = "tests.test_core_error_vectors"
ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "src" / "betake"
IMPORT_RECOVERY_FIXTURE = (
    ROOT
    / "fixtures"
    / "protocol"
    / "v1"
    / "v1.0"
    / "errors"
    / "import_recovery_required.json"
)
SECURITY_UPDATE_FIXTURE = (
    ROOT
    / "fixtures"
    / "protocol"
    / "v1"
    / "v1.0"
    / "errors"
    / "security_update_pending.json"
)
SITES = ("example.com", "bücher.example")
REOPENS = (0, 951_782_400, 1_800_000_000, 253_402_300_799)
WORKSPACE = "session-default"


def detail_call(path: str, code: str, fragment: str) -> ast.expr:
    tree = ast.parse((SOURCE / path).read_text(encoding="utf-8"))
    found = {
        ast.unparse(node.args[1]): node.args[1]
        for node in ast.walk(tree)
        if isinstance(node, ast.Call)
        and len(node.args) >= 2
        and ast.unparse(node.args[0]) == code
        and fragment in ast.unparse(node.args[1])
    }
    if len(found) != 1:
        raise AssertionError(
            f"{path}: {len(found)} details for {code} with {fragment!r}"
        )
    return found.popitem()[1]


def literal(path: str, code: str, fragment: str) -> str:
    detail = detail_call(path, code, fragment)
    if not isinstance(detail, ast.Constant) or not isinstance(detail.value, str):
        raise TypeError(f"{path}: the {code} detail with {fragment!r} is not a literal")
    return detail.value


def only_literal(path: str, code: str) -> str:
    tree = ast.parse((SOURCE / path).read_text(encoding="utf-8"))
    details = {
        node.args[1].value
        for node in ast.walk(tree)
        if isinstance(node, ast.Call)
        and len(node.args) >= 2
        and ast.unparse(node.args[0]) == code
        and isinstance(node.args[1], ast.Constant)
    }
    if len(details) != 1:
        raise AssertionError(f"{path}: {len(details)} literal details for {code}")
    return cast("str", details.pop())


def formatted(path: str, code: str, fragment: str, **names: object) -> str:
    expression = ast.Expression(detail_call(path, code, fragment))
    return cast("str", eval(compile(expression, path, "eval"), {}, names))


def entry(variant: str, code: str, detail: str, **params: object) -> dict[str, object]:
    return {"variant": variant, "params": params, "code": code, "detail": detail}


def raised(
    variant: str, action: Callable[[], object], **params: object
) -> dict[str, object]:
    try:
        action()
    except ProtocolViolation as violation:
        error = violation.to_protocol_error()
    except ProtocolError as error_raised:
        error = error_raised
    else:
        raise AssertionError(f"{variant} {params} raised nothing")
    return entry(variant, error.code, error.detail, **params)


def returned(variant: str, error: ProtocolError, **params: object) -> dict[str, object]:
    return entry(variant, error.code, error.detail, **params)


def admission() -> list[dict[str, object]]:
    minors = (([3, 1], [0]), ([], [0]), ([0, 2, 5], [1, 3]))
    operations = ("page.nope", "it's", 'say "x"', "tab\tnew")
    return [
        entry(
            "AdmissionError::AuthenticationFailed",
            AUTHENTICATION_FAILED,
            literal("broker.py", "AUTHENTICATION_FAILED", "peer"),
        ),
        returned(
            "AdmissionError::NotCommandRole",
            ProtocolViolation(
                "invalid_handshake",
                literal("broker.py", "INVALID_HANDSHAKE", "command connection"),
            ).to_protocol_error(),
        ),
        *(
            raised(
                "AdmissionError::MajorMismatch",
                lambda client=client, broker_major=broker_major: negotiate(
                    ProtocolRange(client, frozenset({0})),
                    ProtocolRange(broker_major, frozenset({0})),
                ),
                client=client,
                broker=broker_major,
            )
            for client, broker_major in ((2, 1), (1, 7))
        ),
        *(
            raised(
                "AdmissionError::NoCommonMinor",
                lambda client=client, broker_minors=broker_minors: negotiate(
                    ProtocolRange(1, frozenset(client)),
                    ProtocolRange(1, frozenset(broker_minors)),
                ),
                client=client,
                broker=broker_minors,
            )
            for client, broker_minors in minors
        ),
        *(
            raised(
                "AdmissionError::OperationMissing",
                lambda operation=operation: ensure_operation_available(
                    operation, 0, {}
                ),
                operation=operation,
                negotiated=0,
            )
            for operation in operations
        ),
        raised(
            "AdmissionError::OperationTooNew",
            lambda: ensure_operation_available("page.read", 1, {"page.read": 2}),
            operation="page.read",
            introduced=2,
            negotiated=1,
        ),
        entry(
            "AdmissionError::JournalFailed",
            JOURNAL_FAILED,
            broker._JOURNAL_FAILED_DETAIL,
        ),
        entry(
            "AdmissionError::QueueTimeout", QUEUE_TIMEOUT, broker._QUEUE_TIMEOUT_DETAIL
        ),
        raised(
            "SessionError::Empty",
            lambda: session_identity(""),
        ),
        raised(
            "RequestIdError::Empty",
            lambda: Request.parse(
                {"type": "request", "request_id": "", "operation": "x", "arguments": {}}
            ),
        ),
        raised(
            "RequestIdError::TooLong",
            lambda: Request.parse(
                {
                    "type": "request",
                    "request_id": "x" * 4_097,
                    "operation": "x",
                    "arguments": {},
                }
            ),
        ),
    ]


def gate_error(**state: object) -> ProtocolError:
    fake = SimpleNamespace(
        _browser_state=BrowserState.FAILED,
        _desired_running=True,
        _machine_failure=None,
        _launch_failure=None,
        _supervision=SupervisionPolicy(),
        _clock=SimpleNamespace(time=lambda: 100.0),
        _next_restart_at=100.0,
    )
    for name, value in state.items():
        setattr(fake, name, value)
    fake._restart_guidance = lambda: Broker._restart_guidance(cast("Broker", fake))
    return Broker._browser_gate_error(cast("Broker", fake))


def gate() -> list[dict[str, object]]:
    policy = SupervisionPolicy()
    waits = (0.0, 2.1, 59.5)
    return [
        returned(
            "GateError::NotRunning", gate_error(_browser_state=BrowserState.STOPPED)
        ),
        *(
            returned(
                "GateError::Restarting",
                gate_error(_next_restart_at=100.0 + wait),
                retry_in_seconds=policy.retry_hint_seconds(wait),
            )
            for wait in waits
        ),
        *(
            returned(
                "GateError::CannotStart",
                gate_error(
                    _launch_failure=LaunchFailure(
                        cause=cause,
                        failed_at=datetime(2026, 11, 20, tzinfo=UTC),
                        consecutive_failures=failures,
                    )
                ),
                cause=cause.value,
                failures=failures,
            )
            for cause, failures in (
                (LaunchFailureCause.PROFILE_IN_USE, 3),
                (LaunchFailureCause.UNCLASSIFIED, 12),
            )
        ),
        entry(
            "GateError::SecurityUpdatePending",
            "security_update_pending",
            json.loads(SECURITY_UPDATE_FIXTURE.read_text(encoding="utf-8"))["detail"],
            newest="159.0",
            reason="exploited_in_the_wild",
        ),
        entry(
            "GateError::TransitionConflict",
            BROWSER_STATE_CHANGED,
            broker._BROWSER_TRANSITION_CONFLICT_DETAIL,
        ),
        entry(
            "GateError::ChangedDuringRequest",
            BROWSER_STATE_CHANGED,
            literal("broker.py", "BROWSER_STATE_CHANGED", "stopped or restarted"),
        ),
        entry(
            "GateError::ProfileInUse",
            "profile_in_use",
            literal("firefox_driver.py", "PROFILE_IN_USE", "outside this broker"),
        ),
        entry(
            "GateError::IdentityIncompatible",
            "identity_incompatible",
            literal(
                "installation.py", "IDENTITY_INCOMPATIBLE", "installation directory"
            ),
        ),
        entry(
            "GateError::ImportRecoveryRequired",
            "import_recovery_required",
            json.loads(IMPORT_RECOVERY_FIXTURE.read_text(encoding="utf-8"))["detail"],
        ),
    ]


def tab_limit(limit: int) -> dict[str, object]:
    fake = SimpleNamespace(
        _workspace_tab_ids={WORKSPACE: [f"tab-{n}" for n in range(limit)]},
        _reserved_creations={},
        _workspace_limit=limit,
    )
    fake._owned_count = lambda workspace: TabState._owned_count(
        cast("TabState", fake), workspace
    )
    return raised(
        "TabError::LimitReached",
        lambda: TabState._require_capacity(cast("TabState", fake), WORKSPACE),
        limit=limit,
    )


def tabs() -> list[dict[str, object]]:
    return [
        entry(
            "TabError::NotFound",
            "not_found",
            only_literal("tab_state.py", "NOT_FOUND"),
        ),
        tab_limit(8),
        tab_limit(1),
        entry(
            "TabError::ContextChanged",
            BROWSER_STATE_CHANGED,
            only_literal("tab_state.py", "BROWSER_STATE_CHANGED"),
        ),
    ]


def outcomes() -> list[dict[str, object]]:
    return [
        returned(
            "OutcomeError::TimedOut",
            Broker._deadline_error(None, broker._VisibleInputState()),
        ),
        entry(
            "OutcomeError::TimedOutAfterInput",
            UNKNOWN_OUTCOME,
            broker._EXECUTION_TIMEOUT_DETAIL,
        ),
        entry(
            "OutcomeError::FailedUnexpectedly",
            BROWSER_CRASHED,
            UNEXPECTED_FAILURE_DETAIL,
        ),
        entry(
            "OutcomeError::FailedAfterInput",
            UNKNOWN_OUTCOME,
            UNEXPECTED_FAILURE_DETAIL,
        ),
        entry(
            "OutcomeError::FrameTooLarge",
            OUTPUT_TOO_LARGE,
            FRAME_OUTPUT_TOO_LARGE_DETAIL,
        ),
        entry(
            "OutcomeError::RequestNotFound",
            "not_found",
            literal("broker.py", "NOT_FOUND", "request was not found"),
        ),
    ]


def page() -> list[dict[str, object]]:
    notice = "a dialog titled Cookies covers the page; close it with @e9"
    return [
        entry("PageError::BrowserPage", BROWSER_PAGE, observation.BROWSER_PAGE_DETAIL),
        entry(
            "PageError::StaleRef",
            "stale_ref",
            literal("observation.py", "ObservationErrorCode.STALE_REF", "ref is stale"),
        ),
        entry(
            "PageError::InvalidInspection",
            "observation_failed",
            only_literal("broker.py", "OBSERVATION_FAILED"),
        ),
        entry(
            "PageError::SensitiveInspection",
            "sensitive_input",
            literal("broker.py", "SENSITIVE_INPUT", "inspection of sensitive input"),
        ),
        entry(
            "PageError::ProtectedUpload",
            "sensitive_input",
            literal("broker.py", "SENSITIVE_INPUT", "files holding"),
        ),
        *(
            returned(
                "PageError::NavigationFailed",
                navigation_failure(reason),
                reason=reason.value,
            )
            for reason in NavigationFailureReason
        ),
        entry(
            "PageError::CoveredByModal",
            "covered_by_modal",
            formatted(
                "broker.py",
                "COVERED_BY_MODAL",
                "is covered by the modal",
                ref="@e3",
                covering=notice,
                modal_notice=lambda covering: covering,
            ),
            target="@e3",
            notice=notice,
        ),
        entry(
            "PageError::NoDialogOpen",
            "not_found",
            literal("broker.py", "NOT_FOUND", "no dialog is open"),
        ),
        entry(
            "PageError::TextForPromptOnly",
            "invalid_target",
            literal("broker.py", "INVALID_TARGET", "only a prompt dialog"),
        ),
    ]


def challenge(vendor: str | None, kind: ChallengeKind) -> ChallengeResolution:
    return cast(
        "ChallengeResolution",
        SimpleNamespace(classification=SimpleNamespace(vendor=vendor), kind=kind),
    )


def site_refusals() -> list[dict[str, object]]:
    refusals: list[dict[str, object]] = []
    for site in SITES:
        for reopens_at in REOPENS:
            for caused in (False, True):
                refusals.append(
                    returned(
                        "SiteRefusal::CoolingDown",
                        SiteCoolingDown(site, reopens_at, caused_by_this_load=caused),
                        site=site,
                        reopens_at=reopens_at,
                        caused_by_this_load=caused,
                    )
                )
            refusals.append(
                returned(
                    "SiteRefusal::Blocked",
                    SiteBlocked(site, reopens_at),
                    site=site,
                    reopens_at=reopens_at,
                )
            )
        refusals.append(
            returned("SiteRefusal::PacingTimeout", PacingTimeout(site), site=site)
        )
    for vendor in (None, "", "cloudflare"):
        for kind in ChallengeKind:
            refusals.append(
                returned(
                    "SiteRefusal::ChallengeNeedsHuman",
                    ChallengeNeedsHuman(challenge(vendor, kind), SITES[0], REOPENS[2]),
                    vendor=vendor,
                    kind=kind.value,
                    site=SITES[0],
                    reopens_at=REOPENS[2],
                )
            )
    return refusals


def handoff() -> list[dict[str, object]]:
    person = SimpleNamespace(
        _person_active_seconds=5.0, _fallback_note=lambda handed_over: ""
    )
    return [
        entry(
            "HandoffError::PersonStillActive",
            "tab_handed_over",
            formatted(
                "broker.py",
                "TAB_HANDED_OVER",
                "the person is still using",
                key=SimpleNamespace(tab_id="tab-2"),
                self=person,
                handed_over=None,
            ),
            tab="tab-2",
            active_seconds=5,
        ),
        entry(
            "HandoffError::HandedBack",
            BROWSER_STATE_CHANGED,
            broker._HANDED_BACK_TAB_DETAIL,
        ),
        *(
            entry(
                "HandoffError::NothingToTakeBack",
                "not_found",
                formatted(
                    "broker.py",
                    "NOT_FOUND",
                    "no handoff of it is left",
                    key=SimpleNamespace(tab_id=tab),
                ),
                tab=tab,
            )
            for tab in ("tab-3", "tab-01", None)
        ),
    ]


def vectors() -> dict[str, object]:
    return {
        "codes": sorted(
            (STABLE_ERROR_CODES - {WRONG_TAB_KIND})
            | {PROTOCOL_VIOLATION, AUTHENTICATION_FAILED}
        ),
        "errors": [
            *admission(),
            *gate(),
            *tabs(),
            *outcomes(),
            *page(),
            *site_refusals(),
            *handoff(),
        ],
    }


class CoreErrorVectorTests(unittest.TestCase):
    def test_the_recorded_errors_are_what_python_raises(self) -> None:
        assert_recorded(self, "errors.json", MODULE, vectors())

    def test_every_protocol_error_code_has_an_error(self) -> None:
        recorded = vectors()
        errors = cast("list[dict[str, object]]", recorded["errors"])
        self.assertEqual(
            set(cast("list[str]", recorded["codes"])), {e["code"] for e in errors}
        )


if __name__ == "__main__":
    unittest.main()
