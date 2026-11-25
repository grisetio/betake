from __future__ import annotations

import json
import re
import time
import unittest

from tests.broker_test_support import RunningBroker
from tests.live_engines import engine_neutral, serial_live
from tests.live_support import LiveHarness, snapshot_ref

TELLS = """<!doctype html>
<html><head><meta charset="utf-8"><title>Tells</title>
<script>
(() => {
  const origin = location.origin;
  const hits = { calls: [], traps: [], mutations: 0, loaded: false };
  const initialAttributes = Array.from(document.documentElement.attributes, a => a.name);
  const outside = label => {
    const frames = String(new Error("probe").stack || "").split("\\n").filter(Boolean);
    const own = frames.filter(frame => frame.includes(origin)).length;
    if (own < frames.length || own <= 2) hits.calls.push(label);
  };
  const prototypes = [
    ["EventTarget", EventTarget.prototype], ["Node", Node.prototype],
    ["Element", Element.prototype], ["HTMLElement", HTMLElement.prototype],
    ["Document", Document.prototype], ["HTMLInputElement", HTMLInputElement.prototype],
    ["HTMLButtonElement", HTMLButtonElement.prototype],
  ];
  for (const [owner, prototype] of prototypes) {
    for (const key of Object.getOwnPropertyNames(prototype)) {
      const descriptor = Object.getOwnPropertyDescriptor(prototype, key);
      if (key === "constructor" || !descriptor.configurable) continue;
      if (typeof descriptor.value === "function") {
        const original = descriptor.value;
        descriptor.value = function (...args) { outside(`${owner}.${key}`); return original.apply(this, args); };
      } else if (descriptor.get) {
        const getter = descriptor.get;
        descriptor.get = function () { outside(`${owner}.${key}`); return getter.call(this); };
      } else continue;
      Object.defineProperty(prototype, key, descriptor);
    }
  }
  const trap = label => () => { hits.traps.push(label); return undefined; };
  Object.defineProperty(Error, "prepareStackTrace", { configurable: true, get: trap("Error.prepareStackTrace"), set: trap("Error.prepareStackTrace=") });
  Object.defineProperty(window, "__probe", { configurable: true, enumerable: true, get: trap("window.__probe") });
  Object.defineProperty(Object.prototype, "__proto_probe", { configurable: true, get: trap("Object.prototype.__proto_probe") });
  const initialGlobals = new Set(Object.getOwnPropertyNames(window));
  const report = () => document.getElementById("report");
  new MutationObserver(records => {
    for (const record of records) {
      if (hits.loaded && !report().contains(record.target)) hits.mutations += 1;
    }
  }).observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
  window.addEventListener("load", () => {
    hits.loaded = true;
    const control = document.getElementById("target");
    setTimeout(Element.prototype.hasAttribute.bind(control, "id"));
    setInterval(() => {
      const added = Object.getOwnPropertyNames(window).filter(name => !initialGlobals.has(name));
      const attributes = Array.from(document.documentElement.attributes, a => a.name);
      report().textContent = "report " + JSON.stringify({
        calls: hits.calls.slice(0, 8), callCount: hits.calls.length,
        traps: hits.traps.slice(0, 8), mutations: hits.mutations, added,
        attributes: attributes.join(" ") === initialAttributes.join(" "),
      });
    }, 100);
  });
})();
</script>
<style>body { font: 16px sans-serif; height: 2000px; }</style>
</head><body>
<h1>Tells</h1>
<button id="target" type="button">Target</button>
<label>Field <input id="field" name="field"></label>
<a id="link" href="#landing">Landing</a>
<div id="host"></div>
<p id="report">pending</p>
<script>
document.getElementById("host").attachShadow({ mode: "open" }).innerHTML = "<button>Shadowed</button>";
</script>
</body></html>
"""

REPORT = re.compile(r"report (\{.*?\})(?:\n|$)")


@serial_live(
    reason="asserts page-load classification completes within the 250 ms budget"
)
@engine_neutral
class LiveQuietReadTests(LiveHarness, unittest.TestCase):
    journaled = True

    def report(self, session: str) -> dict[str, object]:
        content = str(self.session_result(session, "read")["content"])
        found = REPORT.search(content)
        assert found is not None, content
        return json.loads(found.group(1))

    def page_loads(self, session: str) -> list[tuple[object, object]]:
        completed = self.cli(session, "logs", "--full", "--json")
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        return [
            (record["page_class"], record["http_status"])
            for record in json.loads(completed.stdout)["result"]["records"]
            if record["event_type"] == "page.load"
        ]

    def test_observing_finding_and_looking_leave_no_trace_in_the_page(self) -> None:
        (self.root / "fixture-pages" / "tells.html").write_text(TELLS, encoding="utf-8")
        url = self.pages.index_url.rsplit("/", 1)[0] + "/tells.html"
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new")
            self.session_result(session, "open", url)
            self.session_result(session, "wait", "--text", "report {")
            snapshot = str(self.session_result(session, "snapshot")["content"])
            target = snapshot_ref(snapshot, 'button "Target"')
            self.session_result(session, "snapshot", "-i")
            self.session_result(session, "find", "role", "button", "--name", "Target")
            self.session_result(session, "find", "text", "Landing")
            self.session_result(session, "find", "label", "Field")
            self.session_result(session, "get", "text", f"@{target}")
            self.session_result(session, "look")
            self.session_result(session, "look", f"@{target}")
            self.session_result(session, "read")
            time.sleep(0.5)

            self.assertEqual(
                {
                    "calls": ["Element.hasAttribute"],
                    "callCount": 1,
                    "traps": [],
                    "mutations": 0,
                    "added": [],
                    "attributes": True,
                },
                self.report(session),
            )
            self.assertEqual([("ok", 200)], self.page_loads(session))


if __name__ == "__main__":
    unittest.main()
