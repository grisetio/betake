from __future__ import annotations

import json
import re
import unittest
from collections import Counter
from typing import cast

from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import Platform, engine_neutral, quarantined
from tests.live_support import (
    snapshot_ref,
)

SWATCH = (
    "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='40'"
    " height='40'%3E%3Crect width='40' height='40' fill='%23fc0'/%3E%3C/svg%3E"
)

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

CONFIGURATOR = (
    '<html><head><meta charset="utf-8"><title>Configurator</title><style>'
    ".card{display:flex;flex-direction:column;border:1px solid #999;padding:8px;"
    "margin:4px;width:320px}"
    ".swatch{display:block;width:40px;height:40px;background:#fc0}"
    'li::before{content:"• "}'
    "</style></head><body>"
    "<h2>Finition (2)</h2>"
    '<div role="radiogroup" aria-label="Finition">'
    '<div role="radio" aria-checked="true" tabindex="0" class="card"'
    ' data-code="style" aria-labelledby="trim-label-style trim-attributes-style">'
    '<div><div id="trim-label-style"><p>Style</p></div></div>'
    '<div><ul id="trim-attributes-style"><li><p>Phares Full LED</p></li>'
    "<li><p>BLIS</p></li></ul></div>"
    '<div><a href="#style-specs" aria-label="Voir plus">Voir plus</a></div>'
    "</div>"
    '<div role="radio" aria-checked="false" tabindex="-1" class="card"'
    ' data-code="select"'
    ' aria-labelledby="trim-label-select trim-attributes-select">'
    '<div><div id="trim-label-select"><p>Select</p></div></div>'
    "<div><ul id=\"trim-attributes-select\"><li><p>Jantes alliage 19''</p></li>"
    "</ul></div>"
    '<div><a href="#select-specs" aria-label="Voir plus">Voir plus</a></div>'
    "</div></div>"
    "<h2>Couleur (2)</h2>"
    '<div role="radiogroup" aria-label="Couleur">'
    '<div role="radio" aria-checked="true" tabindex="0" style="cursor:pointer"'
    f' data-code="yellow"><img alt="Jaune Vivid" width="40" height="40"'
    f' src="{SWATCH}"></div>'
    '<div role="radio" aria-checked="false" tabindex="-1" style="cursor:pointer"'
    f' data-code="white"><img alt="Blanc Glacier" width="40" height="40"'
    f' src="{SWATCH}"></div>'
    "</div>"
    "<h3>Jante sans nom</h3>"
    '<div role="radiogroup"><div role="radio" aria-checked="false" tabindex="-1"'
    ' class="card" data-code="rim"><a href="#rim-specs" class="swatch"></a>'
    "</div></div>"
    "<h3>Add a profile</h3>"
    f'<div><button type="button"><img alt="LinkedIn" width="16" height="16"'
    f' src="{SWATCH}">LinkedIn</button>'
    f'<button type="button"><img alt="Instagram" width="16" height="16"'
    f' src="{SWATCH}">Instagram</button></div>'
    '<p id="status">configurator ready</p>'
    "<script>document.querySelectorAll('[role=radio]').forEach((radio)=>"
    "radio.addEventListener('click',(event)=>{"
    "if(event.target.closest('a'))return;"
    "radio.parentElement.querySelectorAll('[role=radio]').forEach((other)=>"
    "other.setAttribute('aria-checked',String(other===radio)));"
    "document.getElementById('status').textContent='chose '+radio.dataset.code;"
    "}));</script>"
    "</body></html>"
)

LABEL_PRESSES = 200

LINKED_TERMS = (
    '<html><head><meta charset="utf-8"><title>Terms</title><style>'
    ".zero{position:absolute;opacity:0;width:0;height:0;margin:0}"
    ".box{display:inline-block;width:16px;height:16px;border:1px solid #333}"
    "label{display:inline-block;padding:4px}"
    "</style></head><body>"
    '<input type="checkbox" id="terms" class="zero" name="terms">'
    '<label for="terms"><span class="box"></span> I accept the '
    '<a href="#terms-text">terms and conditions of carriage</a></label>'
    '<p id="terms-text">Terms text</p>'
    '<p id="status">followed 0 times</p>'
    "<script>let followed=0;"
    "document.querySelector('a').addEventListener('click',()=>{followed+=1;"
    "document.getElementById('status').textContent="
    "'followed '+followed+' times';});</script>"
    "</body></html>"
)

ROOMS = ("harbor-single", "harbor-double", "garden-single", "garden-double")
DOUBLES = ("harbor-double", "garden-double")
FLOORS = 120
BOOKING = (
    '<html><head><meta charset="utf-8"><title>Booking</title></head><body>'
    '<select id="room" aria-label="Room">'
    '<option value="" disabled selected>Choose a room</option>'
    '<optgroup label="Harbor"><option value="harbor-single">Single</option>'
    '<option value="harbor-double">Double</option></optgroup>'
    '<option value="closed" disabled>Closed</option>'
    '<optgroup label="Annex" disabled><option value="annex-double">Double</option>'
    "</optgroup>"
    '<optgroup label="Garden"><option value="garden-single">Single</option>'
    '<option value="garden-double">Double</option></optgroup>'
    '<option value="hidden-double" hidden>Double</option>'
    "</select>"
    '<select id="floor" aria-label="Floor">'
    + "".join(
        f'<option value="floor-{floor}">Floor {floor}</option>'
        for floor in range(1, FLOORS + 1)
    )
    + f'<option value="floor-{FLOORS + 1}" disabled>Floor {FLOORS + 1}</option>'
    "</select>"
    '<p id="status">booking ready</p>'
    "<script>const seen={room:'',floor:''};"
    "for(const select of document.querySelectorAll('select'))"
    "for(const type of ['input','change'])select.addEventListener(type,(event)=>{"
    "seen[select.id]+=type[0]+(event.isTrusted?'':'!');"
    "document.getElementById('status').textContent="
    "'room events: '+seen.room+'. floor events: '+seen.floor+'.';});"
    "</script></body></html>"
)


@engine_neutral
class LiveChoiceTests(InProcessLiveHarness, unittest.TestCase):
    def fixture_url(self, name: str, html: str) -> str:
        (self.root / "fixture-pages" / name).write_text(html, encoding="utf-8")
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def test_visually_hidden_native_choices_get_exact_targets(self) -> None:
        url = self.fixture_url("choices.html", STYLED_CHOICES)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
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

            meal = cast(
                "list[dict[str, object]]",
                self.session_result(
                    session, "find", "role", "checkbox", "--name", "hot meal"
                )["matches"],
            )
            self.assertEqual(1, len(meal))
            self.assertEqual("Hot meal", meal[0]["name"])
            self.assertEqual(
                {"value": "meal"},
                self.session_result(
                    session, "get", "attribute", str(meal[0]["ref"]), "name"
                ),
            )
            performance = cast(
                "list[dict[str, object]]",
                self.session_result(
                    session, "find", "role", "radio", "--name", "Performance 829 €"
                )["matches"],
            )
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
            self.stop_browser()

    @quarantined(573, Platform.LINUX)
    def test_select_reaches_the_named_option_whatever_label_it_shares(self) -> None:
        url = self.fixture_url("booking.html", BOOKING)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            room, current, changes = "", None, 0
            starts = [(None, goal) for goal in DOUBLES] + [
                (start, goal) for start in ROOMS for goal in DOUBLES
            ]
            for start, goal in starts:
                if start is None:
                    self.session_result(session, "tab", "new", url)
                    self.session_result(session, "wait", "--text", "booking ready")
                    content = str(
                        self.session_result(session, "snapshot", "-i")["content"]
                    )
                    room = "@" + snapshot_ref(content, 'combobox "Room"')
                    current, changes = None, 0
                for value in (start, goal):
                    if value is None or value == current:
                        continue
                    with self.subTest(start=start, goal=goal, value=value):
                        self.session_result(session, "select", room, value)
                        self.assertEqual(
                            {"value": value},
                            self.session_result(session, "get", "value", room),
                        )
                    current, changes = value, changes + 1
                    self.session_result(
                        session, "wait", "--text", f"room events: {'ic' * changes}."
                    )

            content = str(self.session_result(session, "snapshot", "-i")["content"])
            floor = "@" + snapshot_ref(content, 'combobox "Floor"')
            for value in (60, FLOORS, 3, FLOORS - 2):
                self.session_result(session, "select", floor, f"floor-{value}")
                self.assertEqual(
                    {"value": f"floor-{value}"},
                    self.session_result(session, "get", "value", floor),
                )
            self.session_result(session, "wait", "--text", f"floor events: {'ic' * 4}.")
            self.stop_browser()

    def test_label_presses_never_follow_a_link_inside_the_label(self) -> None:
        url = self.fixture_url("terms.html", LINKED_TERMS)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", url)
            self.session_result(session, "wait", "--text", "followed 0 times")
            content = str(self.session_result(session, "snapshot", "-i")["content"])
            terms = snapshot_ref(
                content, 'checkbox "I accept the terms and conditions of carriage"'
            )
            outcomes: Counter[str] = Counter()
            for press in range(LABEL_PRESSES):
                command = "uncheck" if press % 2 else "check"
                completed = self.cli(session, command, f"@{terms}", "--json")
                payload = json.loads(completed.stdout)
                outcomes[
                    "succeeded"
                    if payload["status"] == "succeeded"
                    else str(payload["error"]["code"])
                ] += 1
            followed = re.search(
                r"followed (\d+) times",
                str(self.session_result(session, "snapshot")["content"]),
            )
            assert followed is not None
            self.assertEqual("0", followed.group(1), outcomes)
            self.assertEqual({"url": url}, self.session_result(session, "get", "url"))
            self.assertEqual(Counter(succeeded=LABEL_PRESSES), outcomes)
            self.stop_browser()

    def test_radios_named_by_their_content_keep_the_browser_name(self) -> None:
        url = self.fixture_url("configurator.html", CONFIGURATOR)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", url)
            self.session_result(session, "wait", "--text", "configurator ready")
            content = str(self.session_result(session, "snapshot", "-i")["content"])

            style = snapshot_ref(content, 'radio "Style • Phares Full LED • BLIS"')
            select = snapshot_ref(content, "radio \"Select • Jantes alliage 19''\"")
            yellow = snapshot_ref(content, 'radio "Jaune Vivid"')
            snapshot_ref(content, 'radio "Blanc Glacier"')
            snapshot_ref(content, 'button "LinkedInLinkedIn"')
            snapshot_ref(content, 'button "InstagramInstagram"')
            for ref, code in ((style, "style"), (select, "select"), (yellow, "yellow")):
                self.assertEqual(
                    {"value": code},
                    self.session_result(
                        session, "get", "attribute", f"@{ref}", "data-code"
                    ),
                )
            unnamed = re.findall(r"^\s*- radio \[ref=(e\d+)\]$", content, re.MULTILINE)
            self.assertEqual(1, len(unnamed), content)
            self.assertEqual(
                {"value": "rim"},
                self.session_result(
                    session, "get", "attribute", f"@{unnamed[0]}", "data-code"
                ),
            )
            self.assertNotIn('radio "Jante sans nom"', content)

            found = cast(
                "list[dict[str, object]]",
                self.session_result(
                    session,
                    "find",
                    "role",
                    "radio",
                    "--name",
                    "Select • Jantes alliage 19''",
                )["matches"],
            )
            self.assertEqual(1, len(found))
            self.assertEqual(
                {"value": "select"},
                self.session_result(
                    session, "get", "attribute", str(found[0]["ref"]), "data-code"
                ),
            )
            radios = cast(
                "list[dict[str, object]]",
                self.session_result(session, "find", "role", "radio")["matches"],
            )
            self.assertEqual(
                [
                    "Style • Phares Full LED • BLIS",
                    "Select • Jantes alliage 19''",
                    "Jaune Vivid",
                    "Blanc Glacier",
                    None,
                ],
                [match["name"] for match in radios],
            )
            buttons = cast(
                "list[dict[str, object]]",
                self.session_result(
                    session, "find", "role", "button", "--name", "linkedinlinkedin"
                )["matches"],
            )
            self.assertEqual(["LinkedInLinkedIn"], [m["name"] for m in buttons])
            self.assertIsNotNone(buttons[0]["ref"])
            content = str(self.session_result(session, "snapshot", "-i")["content"])
            select = snapshot_ref(content, "radio \"Select • Jantes alliage 19''\"")
            white = snapshot_ref(content, 'radio "Blanc Glacier"')
            self.session_result(session, "click", f"@{select}")
            self.session_result(session, "wait", "--text", "chose select")
            self.session_result(session, "click", f"@{white}")
            self.session_result(session, "wait", "--text", "chose white")
            self.stop_browser()


if __name__ == "__main__":
    unittest.main()
