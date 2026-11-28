from __future__ import annotations

import time
import unittest
from typing import cast

from tests.live_engines import engine_neutral, parallel_live
from tests.live_support import (
    LiveHarness,
    snapshot_ref,
)

NOT_ENABLED_DETAIL = "the ref is disabled"
UNREADY_GUIDANCE = (
    "it may still become ready: wait for the page to change, for example with "
    "betake wait --text TEXT, or with betake wait @REF while it is hidden, then try "
    "again"
)
TARGET_READY_GRACE_MS = 3000

CLICK_TIMEOUT_SECONDS = 10.0
LATE_ENABLE_MS = 1_500

FORM = (
    '<html><head><meta charset="utf-8"><title>Form</title></head><body>'
    '<button type="button" id="save" disabled>Enregistrer</button> '
    '<button type="button" id="prepare">Préparer</button> '
    '<button type="button" id="send" disabled>Envoyer</button>'
    '<p id="status">form ready</p>'
    "<script>"
    "const send=document.getElementById('send');"
    "document.getElementById('prepare').addEventListener('click',()=>"
    f"setTimeout(()=>{{send.disabled=false;}},{LATE_ENABLE_MS}));"
    "send.addEventListener('click',()=>{"
    "document.getElementById('status').textContent='sent';});"
    "</script></body></html>"
)


@parallel_live
@engine_neutral
class LiveUnreadyTargetTests(LiveHarness, unittest.TestCase):
    def test_a_disabled_control_is_read_as_disabled_and_fails_fast_when_clicked(
        self,
    ) -> None:
        (self.root / "fixture-pages" / "form.html").write_text(FORM, encoding="utf-8")
        url = self.pages.index_url.rsplit("/", 1)[0] + "/form.html"
        with self.broker():
            session = self.session_name()
            self.session_result(session, "tab", "new", url)
            self.session_result(session, "wait", "--text", "form ready")
            content = cast("str", self.session_result(session, "read")["content"])
            snapshot = cast(
                "str", self.session_result(session, "snapshot", "-i")["content"]
            )
            save = f"@{snapshot_ref(snapshot, 'button "Enregistrer"')}"
            prepare = f"@{snapshot_ref(snapshot, 'button "Préparer"')}"
            send = f"@{snapshot_ref(snapshot, 'button "Envoyer"')}"

            started = time.monotonic()
            refused = self.session_error(session, "click", save)
            elapsed = time.monotonic() - started
            self.session_result(session, "click", prepare)
            self.session_result(session, "click", send)
            self.session_result(session, "wait", "--text", "sent")

            self.assertIn(f"Enregistrer [{save} disabled]", content)
            self.assertEqual("invalid_target", refused["code"])
            self.assertEqual(
                f"{NOT_ENABLED_DETAIL}; {UNREADY_GUIDANCE}", refused["detail"]
            )
            self.assertGreaterEqual(elapsed, TARGET_READY_GRACE_MS / 1000)
            self.assertLess(elapsed, CLICK_TIMEOUT_SECONDS)
            self.stop_broker()


if __name__ == "__main__":
    unittest.main()
