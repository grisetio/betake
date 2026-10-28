from __future__ import annotations

import os
import re
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import cast

from benchmark.checks import Evidence, judge_all
from benchmark.server import FixtureServer
from benchmark.studio_fixtures import (
    COVER_NAME,
    COVER_PATH,
    GALLERY_PATH,
    GALLERY_TARGET,
    PHOTO_PATH,
    PORTRAIT_NAME,
    PROJECT_TITLE,
    RENAME_PATH,
    TARGET_PROJECT_TITLE,
)
from benchmark.tasks import KNOWN_TASKS
from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import (
    SMOKE_ENV,
    CamoufoxLiveHarness,
    snapshot_ref,
)

RECEIPT = re.compile(r"REF-[0-9A-F]{6}")


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox dialog and upload tests",
)
class CamoufoxDialogUploadTests(CamoufoxLiveHarness, unittest.TestCase):
    @contextmanager
    def studio(self) -> Iterator[tuple[FixtureServer, str]]:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with (
            FixtureServer() as server,
            RunningBroker(self.broker(), start_browser=False),
        ):
            self.start_browser(admin_path)
            yield server, self.session_name()
            self.stop_browser(admin_path)

    def open_studio(self, server: FixtureServer, session: str, path: str) -> str:
        self.session_result(session, "tab", "new", server.base_url + path)
        self.session_result(session, "wait", "--text", "Save")
        return self.snapshot(session)

    def snapshot(self, session: str) -> str:
        return cast("str", self.session_result(session, "snapshot", "-i")["content"])

    def ref(self, content: str, needle: str) -> str:
        return f"@{snapshot_ref(content, needle)}"

    def task_file(self, task_id: str, name: str) -> Path:
        task = next(task for task in KNOWN_TASKS if task.id == task_id)
        path = self.root / "uploads" / name
        path.parent.mkdir(exist_ok=True)
        path.write_bytes(dict(task.files)[name])
        return path

    def assert_task_passes(
        self, server: FixtureServer, session: str, task_id: str, save: str
    ) -> None:
        self.session_result(session, "click", self.ref(self.snapshot(session), save))
        self.session_result(session, "wait", "--text", "REF-")
        content = cast("str", self.session_result(session, "read")["content"])
        submissions, requests = server.site.snapshot()
        task = next(task for task in KNOWN_TASKS if task.id == task_id)
        answer = " ".join(RECEIPT.findall(content))
        passed, failures = judge_all(
            task.checks, Evidence(answer, submissions, requests)
        )
        self.assertTrue(passed, failures)

    def test_accepting_a_confirm_lets_the_page_continue(self) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, GALLERY_PATH)

            result = self.session_result(
                session, "click", self.ref(content, f"Delete {GALLERY_TARGET}")
            )

            self.assertEqual(
                {
                    "kind": "confirm",
                    "message": f'Delete "{GALLERY_TARGET}"? This cannot be undone.',
                },
                result["dialog"],
            )
            accepted = self.session_result(session, "dialog", "accept")
            self.assertEqual(True, accepted["changed"])
            self.assertNotIn(GALLERY_TARGET, self.snapshot(session))
            self.assert_task_passes(server, session, "studio-delete", "Save gallery")

    def test_a_prompt_is_answered_with_text_or_dismissed(self) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, RENAME_PATH)
            rename = self.ref(content, "Rename project")

            opened = self.session_result(session, "click", rename)
            self.assertEqual(
                {
                    "kind": "prompt",
                    "message": "New project name",
                    "default": PROJECT_TITLE,
                },
                opened["dialog"],
            )
            self.session_result(session, "dialog", "dismiss")
            self.session_result(session, "wait", "--text", PROJECT_TITLE)
            self.session_result(session, "click", rename)
            self.session_result(session, "dialog", "accept", TARGET_PROJECT_TITLE)
            self.session_result(session, "wait", "--text", TARGET_PROJECT_TITLE)
            self.assert_task_passes(server, session, "studio-rename", "Save project")

    def test_an_unanswered_dialog_is_dismissed_when_the_session_next_acts(
        self,
    ) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, GALLERY_PATH)
            self.session_result(
                session, "click", self.ref(content, f"Delete {GALLERY_TARGET}")
            )

            self.assertIn(GALLERY_TARGET, self.snapshot(session))
            error = self.session_error(session, "dialog", "accept")
            self.assertEqual("not_found", error["code"])
            self.assertIn(GALLERY_TARGET, self.snapshot(session))

    def test_a_file_input_takes_a_file(self) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, PHOTO_PATH)
            portrait = self.task_file("studio-photo", PORTRAIT_NAME)

            self.session_result(
                session, "upload", self.ref(content, "Profile photo"), str(portrait)
            )

            self.session_result(session, "wait", "--text", f"Chosen: {PORTRAIT_NAME}")
            self.assert_task_passes(server, session, "studio-photo", "Save photo")

    def test_a_hidden_file_input_takes_a_file_through_its_drop_zone(self) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, COVER_PATH)
            cover = self.task_file("studio-cover", COVER_NAME)

            self.session_result(
                session, "upload", self.ref(content, "Drop a cover image"), str(cover)
            )

            self.session_result(session, "wait", "--text", f"Chosen: {COVER_NAME}")
            self.assert_task_passes(server, session, "studio-cover", "Save cover")

    def test_a_control_that_opens_no_file_chooser_is_refused(self) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, GALLERY_PATH)
            cover = self.task_file("studio-cover", COVER_NAME)

            error = self.session_error(
                session, "upload", self.ref(content, "Save gallery"), str(cover)
            )

            self.assertEqual("invalid_target", error["code"])


if __name__ == "__main__":
    unittest.main()
