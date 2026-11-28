use std::process::Command;
use std::time::Duration;

use betake_adapter_protocol::types::{self, AdapterError, ForwardedInput};
use betake_adapter_protocol::{TabId, ops};
use serde_json::{Value, json};

use super::slice4_helpers::{
    CLIPBOARD_READ_PREF, adapter_error, at, clipboard_text, code_of, deadline, forward_input,
    kind_of, opened_tab, pasted_text, point, pointer_tap, pump_for, raised, text,
};
use crate::adapter::CALL_GUARD;
use crate::clock;
use crate::firefox_case::{DEFAULT_PROBE, Driver, FixtureServer};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, Engine, EngineScope, HarnessConfig, Lane, LiveCaseSpec,
    LiveSuiteSpec, Platform, PlatformScope, PrefValue,
};
use crate::run::run_captured;

const PASTEBOARD_PROBE: &[&str] = &[
    "osascript",
    "-l",
    "JavaScript",
    "-e",
    "ObjC.import('AppKit'); $.NSPasteboard.generalPasteboard.changeCount",
];
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const BUSY_MS: u32 = 4000;
const SLOW_MS: u32 = 1000;
const PAGE_TEMPLATE: &str = r#"<!doctype html><meta charset="utf-8"><title>paste</title>
<style>
body{margin:0;height:100vh}
.field{position:absolute;left:20px;width:300px;height:40px;margin:0}
#text{top:20px}#password{top:80px}#area{top:140px;height:80px}
#editable{top:240px;border:1px solid}#refused{top:300px}
#keyless{top:360px}#busy{top:420px}#slow{top:480px}
</style>
<input id="text" class="field">
<input id="password" class="field" type="password">
<textarea id="area" class="field"></textarea>
<div id="editable" class="field" contenteditable="true"></div>
<input id="refused" class="field">
<input id="keyless" class="field">
<input id="busy" class="field" data-busy="BUSY_MS">
<input id="slow" class="field" data-busy="SLOW_MS">
<script>
let sequence = 0;
const post = body => fetch("/report",
  {method: "POST", body: JSON.stringify({sequence: sequence++, ...body})});
const valueOf = target =>
  target && "value" in target ? target.value : target ? target.innerText : null;
const report = event => {
  const target = event.composedPath()[0];
  post({
    page: location.pathname,
    kind: event.type,
    target: target.id || target.localName,
    trusted: event.isTrusted,
    key: event.key ?? null,
    meta: event.metaKey ?? null,
    ctrl: event.ctrlKey ?? null,
    inputType: event.inputType ?? null,
    pasted: event.clipboardData ? event.clipboardData.getData("text/plain") : null,
    flavors: event.clipboardData ? [...event.clipboardData.types] : null,
    value: event.type === "input" ? valueOf(target) : null,
  });
};
for (const type of ["keydown", "keypress", "keyup", "paste", "beforeinput", "input",
  "focusin", "mousedown"]) {
  addEventListener(type, report, true);
}
document.getElementById("refused").addEventListener("paste",
  event => event.preventDefault());
document.getElementById("keyless").addEventListener("keydown", event => {
  if (event.key === "v") {
    event.preventDefault();
  }
});
addEventListener("keydown", event => {
  if (event.key === "v" && event.target.dataset.busy) {
    const until = performance.now() + Number(event.target.dataset.busy);
    while (performance.now() < until) {}
  }
});
addEventListener("load", () => post({page: location.pathname, kind: "loaded"}));
</script>"#;
const WAIT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(20);
const PASTED_WITHIN: Duration = Duration::from_millis(500);
const FOCUS_SETTLE: Duration = Duration::from_millis(200);
const QUIET: Duration = Duration::from_millis(300);
const NOTHING_WATCH: Duration = Duration::from_millis(500);
const BLANK: (f64, f64) = (600.0, 500.0);
const KEY_EVENTS: &[&str] = &["keydown", "keypress", "keyup"];
const CHORD_EVENTS: &[&str] = &[
    "keydown",
    "keypress",
    "keyup",
    "paste",
    "beforeinput",
    "input",
];
const PASTE_PAGE: &str = "/paste";
const OTHER_PAGE: &str = "/other";
const KEYLESS: (f64, f64) = (170.0, 380.0);
const BUSY: (f64, f64) = (170.0, 440.0);
const SLOW: (f64, f64) = (170.0, 500.0);
const REFUSED: (f64, f64) = (170.0, 320.0);
const WEDGED_BUDGET_MS: i64 = 2800;
const CANCEL_AFTER: Duration = Duration::from_millis(500);
const CROSSINGS: usize = 3;
const INVALID_TARGET: &str = "invalid_target";
const DEADLINE_EXPIRED: &str = "deadline_expired";
const CANCELLED: &str = "cancelled";

fn page() -> String {
    PAGE_TEMPLATE
        .replace("BUSY_MS", &BUSY_MS.to_string())
        .replace("SLOW_MS", &SLOW_MS.to_string())
}

struct Field {
    name: &'static str,
    point: (f64, f64),
    text: &'static str,
    value: &'static str,
}

const FIELDS: &[Field] = &[
    Field {
        name: "text",
        point: (170.0, 40.0),
        text: "one-time 4821",
        value: "one-time 4821",
    },
    Field {
        name: "password",
        point: (170.0, 100.0),
        text: "c0rrect\thorse é",
        value: "c0rrect\thorse é",
    },
    Field {
        name: "area",
        point: (170.0, 180.0),
        text: "first line\nsecond\tline\nthird",
        value: "first line\nsecond\tline\nthird",
    },
    Field {
        name: "editable",
        point: (170.0, 260.0),
        text: "pasted words",
        value: "pasted words",
    },
];
const FIRST: &Field = &FIELDS[0];

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_paste",
    "FirefoxPasteTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: "crates/betake-firefox-adapter/src/handoff/tests.rs",
    },
    Lane::Serial {
        reason: "probes system pasteboard changeCount",
    },
    &[
        LiveCaseSpec::new(
            "test_a_paste_reaches_each_kind_of_field_as_one_trusted_paste",
            a_paste_reaches_each_kind_of_field_as_one_trusted_paste,
        ),
        LiveCaseSpec::new(
            "test_a_paste_the_page_cancels_inserts_nothing",
            a_paste_the_page_cancels_inserts_nothing,
        ),
        LiveCaseSpec::new(
            "test_a_paste_with_no_field_focused_fires_nothing_and_says_so",
            a_paste_with_no_field_focused_fires_nothing_and_says_so,
        ),
        LiveCaseSpec::new(
            "test_a_paste_while_meta_is_held_lands_with_meta_released",
            a_paste_while_meta_is_held_lands_with_meta_released,
        ),
        LiveCaseSpec::new(
            "test_a_tap_a_paste_and_enter_act_in_that_order",
            a_tap_a_paste_and_enter_act_in_that_order,
        ),
        LiveCaseSpec::new(
            "test_the_paste_chord_from_a_mac_view_is_command_v_as_fill_presses_it",
            the_paste_chord_from_a_mac_view_is_command_v_as_fill_presses_it,
        ),
        LiveCaseSpec::new(
            "test_the_paste_chord_from_a_control_keyboard_lifts_control_for_command_v",
            the_paste_chord_from_a_control_keyboard_lifts_control_for_command_v,
        ),
        LiveCaseSpec::new(
            "test_a_page_that_cancels_the_paste_key_press_gets_no_paste",
            a_page_that_cancels_the_paste_key_press_gets_no_paste,
        ),
        LiveCaseSpec::new(
            "test_a_paste_chord_nothing_took_says_so_and_empties_the_clipboard",
            a_paste_chord_nothing_took_says_so_and_empties_the_clipboard,
        ),
        LiveCaseSpec::new(
            "test_a_paste_the_page_holds_past_the_deadline_empties_the_clipboard",
            a_paste_the_page_holds_past_the_deadline_empties_the_clipboard,
        ),
        LiveCaseSpec::new(
            "test_a_paste_whose_forward_is_cancelled_empties_the_clipboard",
            a_paste_whose_forward_is_cancelled_empties_the_clipboard,
        ),
        LiveCaseSpec::new(
            "test_a_viewer_paste_and_a_fill_on_another_tab_keep_their_own_text",
            a_viewer_paste_and_a_fill_on_another_tab_keep_their_own_text,
        ),
    ],
)
.platform_specific(PlatformScope {
    platforms: &[Platform::Darwin],
    needs: "osascript",
})
.clipboard()
.shared_driver()
.harness(HarnessConfig {
    firefox_prefs: &[(CLIPBOARD_READ_PREF, PrefValue::Bool(true))],
    ..HarnessConfig::DEFAULT
});

fn key_press(key: &str, pressed: bool) -> ForwardedInput {
    ForwardedInput::KeyPress(types::KeyPress {
        key: key.to_owned(),
        pressed,
    })
}

fn key_stroke(key: &str) -> ForwardedInput {
    ForwardedInput::KeyStroke(types::KeyStroke {
        key: key.to_owned(),
        count: 1,
    })
}

fn tap(at: (f64, f64)) -> CaseOutcome<ForwardedInput> {
    Ok(pointer_tap(point(at.0, at.1)?))
}

fn pasteboard_change_count() -> CaseOutcome<i64> {
    let mut command = Command::new(PASTEBOARD_PROBE.first().copied().unwrap_or_default());
    command.args(PASTEBOARD_PROBE.get(1..).unwrap_or_default());
    let completed = run_captured(command, PROBE_TIMEOUT)?;
    if completed.status != Some(0) {
        return Err(CaseError::error(
            "CalledProcessError",
            format!(
                "osascript exited {:?}: {}",
                completed.status, completed.stderr
            ),
        ));
    }
    completed
        .stdout
        .trim()
        .parse()
        .map_err(|error| CaseError::error("ValueError", error))
}

fn chord_sequence(seen: &[Value]) -> Vec<Value> {
    seen.iter()
        .filter(|report| CHORD_EVENTS.contains(&text(&report["kind"]).as_str()))
        .map(|report| {
            json!([
                report["kind"],
                report["key"],
                report["meta"],
                report["ctrl"],
                report["inputType"],
                report["pasted"],
            ])
        })
        .collect()
}

fn key(kind: &str, name: &str, meta: bool, ctrl: bool) -> Value {
    json!([kind, name, meta, ctrl, null, null])
}

fn pasted(text: &str) -> Vec<Value> {
    vec![
        json!(["paste", null, null, null, null, text]),
        json!(["beforeinput", null, null, null, "insertFromPaste", null]),
        json!(["input", null, null, null, "insertFromPaste", null]),
    ]
}

fn first_pasted(text: &str) -> Value {
    json!(["paste", null, null, null, null, text])
}

fn command_v(text: &str) -> Vec<Value> {
    let mut sequence = vec![
        key("keydown", "Meta", true, false),
        key("keydown", "v", true, false),
    ];
    sequence.extend(pasted(text));
    sequence.push(key("keyup", "v", true, false));
    sequence.push(key("keyup", "Meta", false, false));
    sequence
}

fn kinds(seen: &[Value]) -> Vec<String> {
    seen.iter().map(|report| text(&report["kind"])).collect()
}

fn first_of<'a>(seen: &'a [Value], kind: &str) -> CaseOutcome<&'a Value> {
    seen.iter()
        .find(|report| report["kind"] == kind)
        .ok_or_else(|| CaseError::error("StopIteration", format!("no {kind} report")))
}

fn count_of(seen: &[Value], kind: &str) -> usize {
    seen.iter().filter(|report| report["kind"] == kind).count()
}

struct Paste {
    server: FixtureServer,
    driver: Driver,
    tab: TabId,
    other: Option<TabId>,
    pasteboard: i64,
}

impl Drop for Paste {
    fn drop(&mut self) {
        self.server.close();
    }
}

impl Paste {
    fn set_up(ctx: &mut CaseContext<'_>) -> CaseOutcome<Self> {
        let page = page();
        let server = FixtureServer::new(
            DEFAULT_PROBE,
            &[(PASTE_PAGE, page.as_str()), (OTHER_PAGE, page.as_str())],
        )?;
        let driver = ctx.started(None)?;
        let mut paste = Self {
            server,
            driver,
            tab: TabId::new(""),
            other: None,
            pasteboard: 0,
        };
        paste.tab = paste.loaded(PASTE_PAGE)?;
        paste.pasteboard = pasteboard_change_count()?;
        Ok(paste)
    }

    fn tear_down(&self, ctx: &CaseContext<'_>) -> CaseOutcome {
        ctx.assert_eq_msg(
            self.pasteboard,
            pasteboard_change_count()?,
            "the system clipboard is left untouched",
        )
    }

    fn seen(&self, start: i64, page: &str) -> Vec<Value> {
        let mut reports: Vec<Value> = self
            .server
            .reports()
            .into_iter()
            .filter(|report| {
                report.is_object()
                    && report.get("page").and_then(Value::as_str) == Some(page)
                    && report["sequence"]
                        .as_i64()
                        .is_some_and(|sequence| sequence >= start)
            })
            .collect();
        reports.sort_by_key(|report| report["sequence"].as_i64());
        reports
    }

    fn reported(&self, page: &str) -> i64 {
        1 + self
            .seen(i64::MIN, page)
            .iter()
            .filter_map(|report| report["sequence"].as_i64())
            .max()
            .unwrap_or(-1)
    }

    fn until(
        &mut self,
        done: impl Fn(&[Value]) -> bool,
        start: i64,
        page: &str,
    ) -> CaseOutcome<Vec<Value>> {
        let deadline = clock::now() + WAIT;
        while !done(&self.seen(start, page)) {
            if clock::now() > deadline {
                return Err(CaseError::Failed(format!(
                    "the page did not report in time: {}",
                    Value::Array(self.seen(start, page))
                )));
            }
            pump_for(&mut self.driver, POLL)?;
        }
        Ok(self.seen(start, page))
    }

    fn loaded(&mut self, page: &str) -> CaseOutcome<TabId> {
        let url = format!("{}{}", self.server.url(), page.trim_start_matches('/'));
        let tab = opened_tab(&mut self.driver, &url)?;
        self.until(
            |seen| seen.iter().any(|report| report["kind"] == "loaded"),
            0,
            page,
        )?;
        Ok(tab)
    }

    fn clipboard(&mut self) -> CaseOutcome<Value> {
        let other = match &self.other {
            Some(other) => other.clone(),
            None => {
                let other = self.loaded(OTHER_PAGE)?;
                self.other = Some(other.clone());
                other
            }
        };
        clipboard_text(&mut self.driver, &other)
    }

    fn forward(&mut self, event: ForwardedInput) -> Result<(), crate::adapter::LiveAdapterError> {
        let tab = self.tab.clone();
        forward_input(&mut self.driver, &tab, event)
    }

    fn focused(&mut self, ctx: &CaseContext<'_>, at: (f64, f64), name: &str) -> CaseOutcome<i64> {
        let start = self.reported(PASTE_PAGE);
        self.forward(tap(at)?)?;
        self.until(
            |seen| seen.iter().any(|report| report["kind"] == "mousedown"),
            start,
            PASTE_PAGE,
        )?;
        pump_for(&mut self.driver, FOCUS_SETTLE)?;
        let focus: Vec<Value> = self
            .seen(start, PASTE_PAGE)
            .into_iter()
            .filter(|report| report["kind"] == "focusin")
            .collect();
        if name != "body" {
            let Some(last) = focus.last() else {
                return Err(CaseError::error("IndexError", "no focusin report"));
            };
            ctx.assert_eq(name, &last["target"])?;
        }
        Ok(self.reported(PASTE_PAGE))
    }

    fn chord_paste(&mut self, modifier: &str, text: &str) -> CaseOutcome {
        for event in [
            key_press(modifier, true),
            pasted_text(text, true),
            key_press(modifier, false),
        ] {
            self.forward(event)?;
        }
        Ok(())
    }

    fn keyups(&mut self, count: usize, start: i64) -> CaseOutcome<Vec<Value>> {
        self.until(|seen| count_of(seen, "keyup") >= count, start, PASTE_PAGE)
    }
}

fn with_paste(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&mut CaseContext<'_>, &mut Paste) -> CaseOutcome,
) -> CaseOutcome {
    let mut paste = Paste::set_up(ctx)?;
    let result = body(ctx, &mut paste);
    let torn = paste.tear_down(ctx);
    result.and(torn)
}

fn refused_without(
    ctx: &CaseContext<'_>,
    raised: &(AdapterError, String),
    hidden: &str,
) -> CaseOutcome {
    ctx.assert_eq(Some(INVALID_TARGET), code_of(&raised.0))?;
    ctx.assert_not_contains(hidden, &raised.1)
}

fn a_paste_reaches_each_kind_of_field_as_one_trusted_paste(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_paste(ctx, |ctx, paste| {
        for field in FIELDS {
            ctx.subtest(field.name, |ctx| {
                let start = paste.focused(ctx, field.point, field.name)?;
                let begun = clock::now();
                paste.forward(pasted_text(field.text, false))?;
                let took = clock::now().saturating_duration_since(begun);
                paste.until(
                    |seen| seen.iter().any(|report| report["kind"] == "input"),
                    start,
                    PASTE_PAGE,
                )?;
                pump_for(&mut paste.driver, FOCUS_SETTLE)?;
                let seen = paste.seen(start, PASTE_PAGE);
                ctx.assert_true(took < PASTED_WITHIN, &format!("{took:?}"))?;
                ctx.assert_eq(
                    Vec::<Value>::new(),
                    seen.iter()
                        .filter(|report| KEY_EVENTS.contains(&text(&report["kind"]).as_str()))
                        .collect::<Vec<_>>(),
                )?;
                ctx.assert_eq(["paste", "beforeinput", "input"], kinds(&seen))?;
                let [paste_event, before, entered] = seen.as_slice() else {
                    return ctx.fail("the paste did not fire three events");
                };
                ctx.assert_eq(
                    json!([true, field.text, ["text/plain"]]),
                    json!([
                        paste_event["trusted"],
                        paste_event["pasted"],
                        paste_event["flavors"]
                    ]),
                )?;
                for event in [before, entered] {
                    ctx.assert_eq(
                        json!([true, "insertFromPaste"]),
                        json!([event["trusted"], event["inputType"]]),
                    )?;
                }
                ctx.assert_eq(field.value, &entered["value"])
            });
        }
        Ok(())
    })
}

fn a_paste_the_page_cancels_inserts_nothing(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_paste(ctx, |ctx, paste| {
        let start = paste.focused(ctx, REFUSED, "refused")?;
        paste.forward(pasted_text("refused text", false))?;
        paste.until(
            |seen| seen.iter().any(|report| report["kind"] == "paste"),
            start,
            PASTE_PAGE,
        )?;
        pump_for(&mut paste.driver, QUIET)?;
        let seen = paste.seen(start, PASTE_PAGE);
        ctx.assert_eq(["paste"], kinds(&seen))?;
        let first = seen.first().cloned().unwrap_or_default();
        ctx.assert_eq(
            json!([true, "refused text"]),
            json!([first["trusted"], first["pasted"]]),
        )
    })
}

fn a_paste_with_no_field_focused_fires_nothing_and_says_so(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_paste(ctx, |ctx, paste| {
        let start = paste.focused(ctx, BLANK, "body")?;
        let refused = raised(paste.forward(pasted_text("nowhere", false)))?;
        refused_without(ctx, &refused, "nowhere")?;
        pump_for(&mut paste.driver, NOTHING_WATCH)?;
        ctx.assert_eq(Vec::<Value>::new(), paste.seen(start, PASTE_PAGE))
    })
}

fn a_paste_while_meta_is_held_lands_with_meta_released(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_paste(ctx, |ctx, paste| {
        let start = paste.focused(ctx, FIRST.point, FIRST.name)?;
        for event in [
            key_press("Meta", true),
            pasted_text("4821", false),
            key_press("Meta", false),
        ] {
            paste.forward(event)?;
        }
        let seen = paste.until(|seen| count_of(seen, "keyup") == 2, start, PASTE_PAGE)?;
        ctx.assert_eq(
            json!([
                ["keydown", "Meta"],
                ["keyup", "Meta"],
                ["paste", null],
                ["beforeinput", null],
                ["input", null],
                ["keydown", "Meta"],
                ["keyup", "Meta"],
            ]),
            seen.iter()
                .map(|report| json!([report["kind"], report["key"]]))
                .collect::<Vec<_>>(),
        )?;
        ctx.assert_eq("4821", &first_of(&seen, "input")?["value"])
    })
}

fn a_tap_a_paste_and_enter_act_in_that_order(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_paste(ctx, |ctx, paste| {
        let start = paste.reported(PASTE_PAGE);
        for event in [
            tap(FIRST.point)?,
            pasted_text("4821", false),
            key_stroke("Enter"),
        ] {
            paste.forward(event)?;
        }
        let seen = paste.until(
            |seen| seen.iter().any(|report| report["kind"] == "keyup"),
            start,
            PASTE_PAGE,
        )?;
        let order: Vec<String> = kinds(&seen)
            .into_iter()
            .filter(|kind| {
                ["mousedown", "focusin", "paste", "input", "keydown"].contains(&kind.as_str())
            })
            .collect();
        ctx.assert_eq_msg(
            ["mousedown", "focusin", "paste", "input", "keydown"],
            order,
            &Value::Array(seen.clone()).to_string(),
        )?;
        ctx.assert_eq(
            ["Enter"],
            seen.iter()
                .filter(|report| report["kind"] == "keydown")
                .map(|report| report["key"].clone())
                .collect::<Vec<_>>(),
        )?;
        ctx.assert_eq("4821", &first_of(&seen, "input")?["value"])
    })
}

fn the_paste_chord_from_a_mac_view_is_command_v_as_fill_presses_it(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_paste(ctx, |ctx, paste| {
        for field in FIELDS {
            ctx.subtest(field.name, |ctx| {
                let start = paste.focused(ctx, field.point, field.name)?;
                paste.chord_paste("Meta", field.text)?;
                let seen = paste.keyups(2, start)?;
                ctx.assert_eq(command_v(field.text), chord_sequence(&seen))?;
                ctx.assert_true(
                    seen.iter()
                        .all(|report| report["trusted"].as_bool() == Some(true)),
                    "",
                )?;
                ctx.assert_eq(["text/plain"], &first_of(&seen, "paste")?["flavors"])?;
                ctx.assert_eq(field.value, &first_of(&seen, "input")?["value"])
            });
        }
        let start = paste.reported(PASTE_PAGE);
        let tab = paste.tab.clone();
        let target = at(&mut paste.driver, &tab, "#text")?;
        paste.driver.call(
            ops::Fill {
                tab_id: tab,
                text: FIRST.text.to_owned(),
                target,
            },
            None,
        )?;
        let filled = chord_sequence(&paste.keyups(4, start)?);
        ctx.assert_eq(
            vec![
                key("keydown", "Meta", true, false),
                key("keydown", "a", true, false),
                key("keyup", "a", true, false),
                key("keyup", "Meta", false, false),
            ],
            filled.get(..4).unwrap_or_default(),
        )?;
        ctx.assert_eq(command_v(FIRST.text), filled.get(4..).unwrap_or_default())?;
        ctx.assert_eq("", paste.clipboard()?)
    })
}

fn the_paste_chord_from_a_control_keyboard_lifts_control_for_command_v(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_paste(ctx, |ctx, paste| {
        let start = paste.focused(ctx, FIRST.point, FIRST.name)?;
        paste.chord_paste("Control", "4821")?;
        let seen = paste.keyups(4, start)?;
        let mut expected = vec![
            key("keydown", "Control", false, true),
            key("keyup", "Control", false, false),
        ];
        expected.extend(command_v("4821"));
        expected.push(key("keydown", "Control", false, true));
        expected.push(key("keyup", "Control", false, false));
        ctx.assert_eq(expected, chord_sequence(&seen))?;
        ctx.assert_eq("4821", &first_of(&seen, "input")?["value"])?;
        ctx.assert_eq("", paste.clipboard()?)
    })
}

fn a_page_that_cancels_the_paste_key_press_gets_no_paste(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_paste(ctx, |ctx, paste| {
        let start = paste.focused(ctx, KEYLESS, "keyless")?;
        paste.chord_paste("Meta", "refused 4821")?;
        paste.keyups(2, start)?;
        pump_for(&mut paste.driver, QUIET)?;
        ctx.assert_eq(
            vec![
                key("keydown", "Meta", true, false),
                key("keydown", "v", true, false),
                key("keyup", "v", true, false),
                key("keyup", "Meta", false, false),
            ],
            chord_sequence(&paste.seen(start, PASTE_PAGE)),
        )?;
        ctx.assert_eq("", paste.clipboard()?)
    })
}

fn a_paste_chord_nothing_took_says_so_and_empties_the_clipboard(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_paste(ctx, |ctx, paste| {
        let start = paste.focused(ctx, BLANK, "body")?;
        paste.forward(key_press("Meta", true))?;
        let refused = raised(paste.forward(pasted_text("nowhere 4821", true)));
        paste.forward(key_press("Meta", false))?;
        refused_without(ctx, &refused?, "nowhere")?;
        paste.keyups(2, start)?;
        pump_for(&mut paste.driver, QUIET)?;
        ctx.assert_eq(
            vec![
                key("keydown", "Meta", true, false),
                key("keydown", "v", true, false),
                first_pasted("nowhere 4821"),
                key("keyup", "v", true, false),
                key("keyup", "Meta", false, false),
            ],
            chord_sequence(&paste.seen(start, PASTE_PAGE)),
        )?;
        ctx.assert_eq(
            "body",
            &first_of(&paste.seen(start, PASTE_PAGE), "paste")?["target"],
        )?;
        ctx.assert_eq("", paste.clipboard()?)
    })
}

fn a_paste_the_page_holds_past_the_deadline_empties_the_clipboard(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_paste(ctx, |ctx, paste| {
        let start = paste.focused(ctx, BUSY, "busy")?;
        let tab = paste.tab.clone();
        let refused = adapter_error(paste.driver.call(
            ops::ForwardInput {
                tab_id: tab,
                event: pasted_text("held 4821", true),
            },
            Some(deadline(WEDGED_BUDGET_MS)?),
        ))?;
        ctx.assert_eq(DEADLINE_EXPIRED, kind_of(&refused))?;
        ctx.assert_eq("", paste.clipboard()?)?;
        let seen = paste.until(
            |seen| seen.iter().any(|report| report["kind"] == "paste"),
            start,
            PASTE_PAGE,
        )?;
        ctx.assert_eq(
            vec![key("keydown", "v", true, false), first_pasted("")],
            chord_sequence(&seen).get(1..3).unwrap_or_default(),
        )
    })
}

fn a_paste_whose_forward_is_cancelled_empties_the_clipboard(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_paste(ctx, |ctx, paste| {
        let start = paste.focused(ctx, SLOW, "slow")?;
        let ticket = paste.driver.send(
            ops::ForwardInput {
                tab_id: paste.tab.clone(),
                event: pasted_text("cancelled 4821", true),
            },
            None,
        )?;
        pump_for(&mut paste.driver, CANCEL_AFTER)?;
        paste.driver.cancel(&ticket)?;
        let outcome = paste.driver.await_ticket(ticket, CALL_GUARD);
        if outcome.is_ok() {
            return ctx.fail("the cancelled forward finished");
        }
        let cancelled = adapter_error(outcome)?;
        ctx.assert_eq(CANCELLED, kind_of(&cancelled))?;
        ctx.assert_eq(
            command_v("cancelled 4821"),
            chord_sequence(&paste.keyups(2, start)?),
        )?;
        paste.forward(ForwardedInput::PointerMove(types::PointerMove {
            point: point(BLANK.0, BLANK.1)?,
        }))?;
        ctx.assert_eq("", paste.clipboard()?)
    })
}

fn a_viewer_paste_and_a_fill_on_another_tab_keep_their_own_text(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_paste(ctx, |ctx, paste| {
        let other = paste.loaded(OTHER_PAGE)?;
        paste.other = Some(other.clone());
        let fill_target = at(&mut paste.driver, &other, "#text")?;
        let start = paste.focused(ctx, FIRST.point, FIRST.name)?;
        let other_start = paste.reported(OTHER_PAGE);
        for crossing in 0..CROSSINGS {
            let forwarded = paste.driver.send(
                ops::ForwardInput {
                    tab_id: paste.tab.clone(),
                    event: pasted_text(&format!("viewer {crossing}"), true),
                },
                None,
            )?;
            let filled = paste.driver.send(
                ops::Fill {
                    tab_id: other.clone(),
                    text: format!("fill {crossing}"),
                    target: fill_target.clone(),
                },
                None,
            )?;
            let forwarded = paste.driver.await_ticket(forwarded, CALL_GUARD);
            let filled = paste.driver.await_ticket(filled, CALL_GUARD);
            forwarded?;
            filled?;
        }
        pump_for(&mut paste.driver, QUIET)?;
        for (page, begun, label) in [
            (PASTE_PAGE, start, "viewer"),
            (OTHER_PAGE, other_start, "fill"),
        ] {
            ctx.subtest(page, |ctx| {
                let seen = paste.seen(begun, page);
                ctx.assert_eq(
                    (0..CROSSINGS)
                        .map(|crossing| format!("{label} {crossing}"))
                        .collect::<Vec<_>>(),
                    seen.iter()
                        .filter(|report| report["kind"] == "paste")
                        .map(|report| report["pasted"].clone())
                        .collect::<Vec<_>>(),
                )
            });
        }
        let inputs: Vec<Value> = paste
            .seen(start, PASTE_PAGE)
            .into_iter()
            .filter(|report| report["kind"] == "input")
            .collect();
        ctx.assert_eq(
            "viewer 0viewer 1viewer 2",
            inputs
                .last()
                .map_or(Value::Null, |report| report["value"].clone()),
        )?;
        ctx.assert_eq("", paste.clipboard()?)
    })
}
