use std::time::Duration;

use serde_json::{Value, json};

use super::slice1_helpers::{Regex, pages_url, rows, text_of, wrote};
use crate::clock;
use crate::harness::snapshot_ref;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_quiet_reads",
    "LiveQuietReadTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "asserts page-load classification completes within the 250 ms budget",
    },
    &[LiveCaseSpec::new(
        "test_observing_finding_and_looking_leave_no_trace_in_the_page",
        observing_finding_and_looking_leave_no_trace_in_the_page,
    )],
);

const REPORT: &str = r"report (\{.*?\})(?:\n|$)";

fn report(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Value> {
    let content = text_of(&ctx.session_result(session, &["read"])?["content"]);
    let found = Regex::new(REPORT)?
        .search(&content)
        .and_then(|found| found.group(1).map(str::to_owned));
    let Some(found) = found else {
        return Err(CaseError::Failed(content));
    };
    serde_json::from_str(&found).map_err(|error| CaseError::error("JSONDecodeError", error))
}

fn page_loads(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Vec<(Value, Value)>> {
    let completed = ctx.cli(Some(session), &["logs", "--full", "--json"])?;
    ctx.assert_eq_msg(
        0,
        completed.status,
        &format!("{}{}", completed.stdout, completed.stderr),
    )?;
    let payload: Value = serde_json::from_str(&completed.stdout)
        .map_err(|error| CaseError::error("JSONDecodeError", error))?;
    Ok(rows(&payload["result"]["records"])
        .iter()
        .filter(|record| record["event_type"] == "page.load")
        .map(|record| (record["page_class"].clone(), record["http_status"].clone()))
        .collect())
}

fn observing_finding_and_looking_leave_no_trace_in_the_page(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    wrote(&ctx.root.join("fixture-pages").join("tells.html"), TELLS)?;
    let url = pages_url(ctx, "tells.html");
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new"])?;
        ctx.session_result(&session, &["open", &url])?;
        ctx.session_result(&session, &["wait", "--text", "report {"])?;
        let snapshot = text_of(&ctx.session_result(&session, &["snapshot"])?["content"]);
        let target = format!("@{}", snapshot_ref(&snapshot, "button \"Target\"")?);
        ctx.session_result(&session, &["snapshot", "-i"])?;
        ctx.session_result(&session, &["find", "role", "button", "--name", "Target"])?;
        ctx.session_result(&session, &["find", "text", "Landing"])?;
        ctx.session_result(&session, &["find", "label", "Field"])?;
        ctx.session_result(&session, &["get", "text", &target])?;
        ctx.session_result(&session, &["look"])?;
        ctx.session_result(&session, &["look", &target])?;
        ctx.session_result(&session, &["read"])?;
        clock::pause(Duration::from_millis(500));

        ctx.assert_eq(
            json!({
                "calls": ["Element.hasAttribute"],
                "callCount": 1,
                "traps": [],
                "mutations": 0,
                "added": [],
                "attributes": true,
            }),
            report(ctx, &session)?,
        )?;
        ctx.assert_eq([("ok", 200)], page_loads(ctx, &session)?)
    })
}

const TELLS: &str = r##"<!doctype html>
<html><head><meta charset="utf-8"><title>Tells</title>
<script>
(() => {
  const origin = location.origin;
  const hits = { calls: [], traps: [], mutations: 0, loaded: false };
  const initialAttributes = Array.from(document.documentElement.attributes, a => a.name);
  const outside = label => {
    const frames = String(new Error("probe").stack || "").split("\n").filter(Boolean);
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
"##;
