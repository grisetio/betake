from __future__ import annotations

import os
import unittest
from typing import cast

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness, snapshot_ref

TOOLBAR = (
    "<html><head><title>Toolbar</title></head><body>"
    '<button type="button">Theme <span>Custom</span></button>'
    '<button type="button" id="publish">Publish</button>'
    '<p id="status">toolbar ready</p>'
    "<script>document.getElementById('publish').addEventListener('click',()=>{"
    "document.getElementById('status').textContent='published';});</script>"
    "</body></html>"
)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox find tests",
)
class CamoufoxFindMissTests(CamoufoxLiveHarness, unittest.TestCase):
    def test_a_partial_name_misses_names_the_button_and_keeps_earlier_refs(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        (self.root / "fixture-pages" / "toolbar.html").write_text(
            TOOLBAR, encoding="utf-8"
        )
        url = self.pages.index_url.rsplit("/", 1)[0] + "/toolbar.html"
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", url)
            self.session_result(session, "wait", "--text", "toolbar ready")
            snapshot = self.session_result(session, "snapshot", "-i")
            publish = snapshot_ref(str(snapshot["content"]), 'button "Publish"')

            plain = self.cli(session, "find", "role", "button", "--name", "Theme")
            missed = self.session_error(
                session, "find", "role", "button", "--name", "Theme"
            )
            self.session_result(session, "click", f"@{publish}")
            self.session_result(session, "wait", "--text", "published")
            found = self.session_result(
                session, "find", "role", "button", "--name", "Theme Custom"
            )

            self.assertEqual(1, plain.returncode)
            self.assertEqual("", plain.stdout)
            self.assertEqual(
                "not_found: no matches: --name must match the whole name, "
                'ignoring case; closest names: "Theme Custom"',
                plain.stderr.splitlines()[0],
            )
            self.assertEqual("not_found", missed["code"])
            self.assertEqual(
                ["Theme Custom"],
                [
                    match["name"]
                    for match in cast("list[dict[str, object]]", found["matches"])
                ],
            )
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
