from __future__ import annotations

import errno
import unittest
from datetime import UTC, datetime

from live_web.deadlines import DeadlineExpired
from live_web.launch_failures import (
    LaunchFailure,
    LaunchFailureCause,
    classify_launch_failure,
)
from live_web.protocol.errors import (
    BROWSER_CRASHED,
    IDENTITY_INCOMPATIBLE,
    PROFILE_IN_USE,
    ProtocolError,
)

PRIVATE_PATH = "/home/someone/.local/share/live-web/profile/cookies.sqlite"


EngineTimeoutError = type("TimeoutError", (Exception,), {})


def _wrapped(cause: BaseException) -> ProtocolError:
    try:
        try:
            raise cause
        except BaseException as error:
            raise ProtocolError(
                BROWSER_CRASHED, "the pinned browser failed to start"
            ) from error
    except ProtocolError as wrapped:
        return wrapped


class ClassifyLaunchFailureTests(unittest.TestCase):
    def test_errno_values_map_to_their_cause(self) -> None:
        cases = {
            errno.EROFS: LaunchFailureCause.READ_ONLY_FILESYSTEM,
            errno.EACCES: LaunchFailureCause.PERMISSION_DENIED,
            errno.EPERM: LaunchFailureCause.PERMISSION_DENIED,
            errno.ENOENT: LaunchFailureCause.FILE_MISSING,
            errno.ENOTDIR: LaunchFailureCause.FILE_MISSING,
            errno.ENOSPC: LaunchFailureCause.NO_SPACE,
            errno.EDQUOT: LaunchFailureCause.NO_SPACE,
            errno.EMFILE: LaunchFailureCause.RESOURCES_EXHAUSTED,
            errno.ENOMEM: LaunchFailureCause.RESOURCES_EXHAUSTED,
            errno.EADDRINUSE: LaunchFailureCause.ADDRESS_IN_USE,
            errno.ETIMEDOUT: LaunchFailureCause.TIMEOUT,
            errno.EIO: LaunchFailureCause.OS_ERROR,
        }
        for number, cause in cases.items():
            with self.subTest(errno=errno.errorcode[number]):
                error = OSError(number, "private detail", PRIVATE_PATH)
                self.assertIs(cause, classify_launch_failure(error))

    def test_os_error_subclasses_without_errno_map_by_type(self) -> None:
        cases = (
            (PermissionError("denied"), LaunchFailureCause.PERMISSION_DENIED),
            (FileNotFoundError("missing"), LaunchFailureCause.FILE_MISSING),
            (NotADirectoryError("missing"), LaunchFailureCause.FILE_MISSING),
            (OSError("other"), LaunchFailureCause.OS_ERROR),
        )
        for error, cause in cases:
            with self.subTest(error=type(error).__name__):
                self.assertIs(cause, classify_launch_failure(error))

    def test_builtin_deadline_and_engine_timeouts_map_to_timeout(self) -> None:
        for error in (
            TimeoutError("timed out"),
            DeadlineExpired(),
            EngineTimeoutError("engine launch timed out"),
        ):
            with self.subTest(error=type(error).__module__):
                self.assertIs(
                    LaunchFailureCause.TIMEOUT, classify_launch_failure(error)
                )

    def test_profile_and_identity_protocol_errors_keep_their_cause(self) -> None:
        self.assertIs(
            LaunchFailureCause.PROFILE_IN_USE,
            classify_launch_failure(ProtocolError(PROFILE_IN_USE, "held")),
        )
        self.assertIs(
            LaunchFailureCause.IDENTITY_INCOMPATIBLE,
            classify_launch_failure(ProtocolError(IDENTITY_INCOMPATIBLE, "bad")),
        )

    def test_a_wrapped_launch_failure_is_classified_by_its_cause(self) -> None:
        wrapped = _wrapped(OSError(errno.EROFS, "Read-only file system", PRIVATE_PATH))

        self.assertIs(
            LaunchFailureCause.READ_ONLY_FILESYSTEM, classify_launch_failure(wrapped)
        )

    def test_a_specific_cause_deeper_in_the_chain_wins_over_a_generic_one(
        self,
    ) -> None:
        try:
            try:
                raise PermissionError(errno.EACCES, "denied", PRIVATE_PATH)
            except PermissionError as error:
                raise OSError("launch failed") from error
        except OSError as outer:
            generic = outer

        self.assertIs(
            LaunchFailureCause.PERMISSION_DENIED, classify_launch_failure(generic)
        )

    def test_implicit_context_is_followed_unless_suppressed(self) -> None:
        try:
            try:
                raise OSError(errno.ENOSPC, "full")
            except OSError:
                raise RuntimeError("launch failed")
        except RuntimeError as error:
            implicit = error
        try:
            try:
                raise OSError(errno.ENOSPC, "full")
            except OSError:
                raise RuntimeError("launch failed") from None
        except RuntimeError as error:
            suppressed = error

        self.assertIs(LaunchFailureCause.NO_SPACE, classify_launch_failure(implicit))
        self.assertIs(
            LaunchFailureCause.UNCLASSIFIED, classify_launch_failure(suppressed)
        )

    def test_unknown_failures_are_unclassified(self) -> None:
        self.assertIs(
            LaunchFailureCause.UNCLASSIFIED,
            classify_launch_failure(RuntimeError(PRIVATE_PATH)),
        )
        self.assertIs(
            LaunchFailureCause.UNCLASSIFIED,
            classify_launch_failure(ProtocolError(BROWSER_CRASHED, PRIVATE_PATH)),
        )

    def test_a_cyclic_chain_terminates(self) -> None:
        first = RuntimeError("first")
        second = RuntimeError("second")
        first.__cause__ = second
        second.__cause__ = first

        self.assertIs(LaunchFailureCause.UNCLASSIFIED, classify_launch_failure(first))

    def test_causes_are_fixed_identifiers(self) -> None:
        for cause in LaunchFailureCause:
            with self.subTest(cause=cause):
                self.assertRegex(cause.value, r"^[a-z]+(_[a-z]+)*$")


class LaunchFailureTests(unittest.TestCase):
    def test_a_failure_counts_at_least_one_launch(self) -> None:
        with self.assertRaises(ValueError):
            LaunchFailure(
                LaunchFailureCause.TIMEOUT, datetime(2026, 10, 26, tzinfo=UTC), 0
            )


if __name__ == "__main__":
    unittest.main()
