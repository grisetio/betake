from __future__ import annotations

import os
import unittest

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness, snapshot_ref

STYLED_CHOICES = (
    '<html><head><meta charset="utf-8"><title>Choices</title><style>'
    ".zero{position:absolute;opacity:0;width:0;height:0;margin:0}"
    ".nopointer{position:absolute;opacity:0;pointer-events:none}"
    ".under{position:absolute;opacity:0;z-index:-1}"
    ".sronly{position:absolute;width:1px;height:1px;overflow:hidden;"
    "clip:rect(0,0,0,0);margin:-1px;border:0;padding:0}"
    ".box{display:inline-block;width:16px;height:16px;border:1px solid #333}"
    ".card{display:block;border:1px solid #999;padding:8px;margin:4px;"
    "cursor:pointer}"
    "</style></head><body>"
    "<fieldset><legend>Fees</legend>"
    '<label><input type="checkbox" class="zero" name="legroom">'
    '<span class="box"></span> Extra legroom</label>'
    '<label><input type="checkbox" class="nopointer" name="meal">'
    '<span class="box"></span> Hot meal</label>'
    '<label><input type="checkbox" class="under" name="bag">'
    '<span class="box"></span> Second bag</label>'
    '<label><input type="checkbox" class="sronly" name="lounge">'
    '<span class="box"></span> Lounge access</label>'
    '<input type="checkbox" id="terms" class="zero" name="terms">'
    '<label for="terms"><span class="box"></span> I accept the '
    '<a href="#terms-text">terms</a></label>'
    "</fieldset>"
    "<fieldset><legend>Trim</legend>"
    '<label class="card"><input type="radio" name="trim" value="rwd" class="zero"'
    " checked><span>Propulsion</span> <span>306 €</span></label>"
    '<label class="card"><input type="radio" name="trim" value="lr"'
    ' class="zero"><span>Grande Autonomie</span> <span>462 €</span></label>'
    '<label class="card"><input type="radio" name="trim" value="perf"'
    ' class="nopointer"><span>Performance</span> <span>829 €</span></label>'
    "</fieldset>"
    '<p id="terms-text">Terms text</p>'
    '<p id="status">choices ready</p>'
    "<script>document.addEventListener('change',()=>{"
    "document.getElementById('status').textContent='state: '+"
    "[...document.querySelectorAll('input:checked')].map((input)=>"
    "input.type==='radio'?input.name+'='+input.value:input.name).join(' ');"
    "});</script>"
    "</body></html>"
)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox choice tests",
)
class CamoufoxChoiceTests(CamoufoxLiveHarness, unittest.TestCase):
    def fixture_url(self, name: str, html: str) -> str:
        (self.root / "fixture-pages" / name).write_text(html, encoding="utf-8")
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def test_visually_hidden_native_choices_get_exact_targets(self) -> None:
        url = self.fixture_url("choices.html", STYLED_CHOICES)
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            self.session_result(session, "tab", "new", url)
            self.session_result(session, "wait", "--text", "choices ready")
            content = str(self.session_result(session, "snapshot", "-i")["content"])

            self.assertNotIn("no-ref", content)
            names = {
                "legroom": 'checkbox "Extra legroom"',
                "meal": 'checkbox "Hot meal"',
                "bag": 'checkbox "Second bag"',
                "lounge": 'checkbox "Lounge access"',
                "terms": 'checkbox "I accept the terms"',
                "trim-rwd": 'radio "Propulsion 306 €"',
                "trim-lr": 'radio "Grande Autonomie 462 €"',
                "trim-perf": 'radio "Performance 829 €"',
            }
            refs = {key: snapshot_ref(content, needle) for key, needle in names.items()}
            for key, ref in refs.items():
                with self.subTest(control=key):
                    self.assertEqual(
                        {"value": key.split("-")[0]},
                        self.session_result(
                            session, "get", "attribute", f"@{ref}", "name"
                        ),
                    )

            meal = self.session_result(
                session, "find", "role", "checkbox", "--name", "hot meal"
            )["matches"]
            self.assertEqual(1, len(meal))
            self.assertEqual("Hot meal", meal[0]["name"])
            self.assertEqual(
                {"value": "meal"},
                self.session_result(
                    session, "get", "attribute", str(meal[0]["ref"]), "name"
                ),
            )
            performance = self.session_result(
                session, "find", "role", "radio", "--name", "Performance 829 €"
            )["matches"]
            self.assertEqual(["Performance 829 €"], [m["name"] for m in performance])
            self.assertEqual(
                {"value": "perf"},
                self.session_result(
                    session, "get", "attribute", str(performance[0]["ref"]), "value"
                ),
            )

            content = str(self.session_result(session, "snapshot", "-i")["content"])
            refs = {key: snapshot_ref(content, needle) for key, needle in names.items()}
            for key in ("legroom", "meal", "bag", "lounge", "terms"):
                self.session_result(session, "check", f"@{refs[key]}")
            self.session_result(
                session, "wait", "--text", "state: legroom meal bag lounge terms"
            )
            self.session_result(session, "uncheck", f"@{refs['meal']}")
            self.session_result(session, "check", f"@{refs['legroom']}")
            self.session_result(
                session, "wait", "--text", "state: legroom bag lounge terms"
            )
            self.assertEqual({"url": url}, self.session_result(session, "get", "url"))

            self.session_result(session, "click", f"@{refs['trim-perf']}")
            self.session_result(session, "wait", "--text", "trim=perf")
            self.session_result(session, "check", f"@{refs['trim-lr']}")
            self.session_result(session, "wait", "--text", "trim=lr")
            refused = self.session_error(session, "uncheck", f"@{refs['trim-lr']}")
            self.assertEqual("invalid_target", refused["code"])
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
