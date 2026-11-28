use std::time::Duration;

use betake_adapter_protocol::TabId;
use betake_adapter_protocol::ops;
use betake_adapter_protocol::types::{self, ForwardedInput};
use serde_json::{Value, json};

use super::slice4_helpers::{
    forward_input, opened_tab, pasted_text, point, pointer_tap, pump_for, text,
};
use crate::clock;
use crate::firefox_case::{DEFAULT_PROBE, Driver, FixtureServer};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

const FIXTURE_HOST: &str = "127.0.0.1";
const TOP_HOST: &str = "www.site.localhost";
const SAME_SITE_HOST: &str = "accounts.site.localhost";
const CROSS_SITE_HOST: &str = FIXTURE_HOST;
const FRAME_LEFT: i64 = 320;
const CROSS_TOP: i64 = 10;
const SAME_TOP: i64 = 170;
const NESTED_TOP: i64 = 330;
const USERNAME_ROLE: &str = "username";
const CURRENT_PASSWORD: &str = "current-password";
const NEW_PASSWORD: &str = "new-password";
const ONE_TIME_CODE: &str = "one-time-code";
const NO_ROLE: &str = "none";
const REPORTER: &str = r#"<script>
const doc = window === top ? "top" : name;
let sequence = 0;
const post = body => fetch("/report",
  {method: "POST", body: JSON.stringify({doc, sequence: sequence++, ...body})});
const report = event => {
  const target = event.composedPath()[0];
  const valued = event.type === "input" || event.type === "change";
  post({
    kind: event.type,
    target: target.id || target.localName,
    trusted: event.isTrusted,
    cancelable: event.cancelable,
    key: event.key ?? null,
    inputType: event.inputType ?? null,
    value: valued ? target.value : null,
  });
  if (event.type === "input") {
    setTimeout(() => post({
      kind: "autofill", target: target.id, filled: target.matches(":autofill"),
    }));
  }
};
for (const type of ["keydown", "keypress", "keyup", "paste", "beforeinput", "input",
  "change", "focusin", "mousedown"]) {
  addEventListener(type, report, true);
}
for (const id of ["buser", "bpass"]) {
  document.getElementById(id)?.addEventListener("paste", event => event.preventDefault());
}
addEventListener("load", () => post({kind: "loaded"}));
</script>"#;
const STYLE: &str = r#"<style>
body{margin:0;height:100vh}
input{position:absolute;left:20px;width:260px;height:28px;margin:0;padding:0;border:1px solid}
iframe{position:absolute;width:300px;height:130px;border:0}
</style>"#;
const LOGIN_FORMS: &str = r#"
<form><input id="user" name="username" style="top:10px">
<input id="pass" name="password" type="password" style="top:50px"></form>
<form><input id="user2" name="login" value="typo" style="top:90px">
<input id="pass2" name="password" type="password" style="top:130px"></form>
<form><input id="user3" name="username" style="top:170px">
<input id="pass3" name="password" type="password" style="top:210px"></form>
<form><input id="mail" name="email" type="email" style="top:250px">
<input id="mailpass" name="password" type="password" style="top:290px"></form>
<form><input id="lone" name="password" type="password" style="top:330px"></form>
<form><input id="buser" name="username" style="top:370px">
<input id="bpass" name="password" type="password" style="top:410px"></form>
<form><input id="auser" name="username" style="top:450px">
<input id="apass" name="password" type="password" style="top:490px"></form>
<form><input id="nuser" name="username" autocomplete="username" style="top:530px">
<input id="npass" name="password" type="password" autocomplete="new-password"
 style="top:570px"></form>
<input id="otc" name="otp" autocomplete="one-time-code" style="top:610px">
<form><input id="search" name="q" type="search" style="top:650px"></form>
<form><input id="shown" name="password" type="password" style="top:490px;left:340px">
</form>
<script>document.getElementById("shown").type = "text";</script>
"#;
const FRAME_FORMS: &str = r#"
<form><input id="fuser" name="username" style="top:10px">
<input id="fpass" name="password" type="password" style="top:50px"></form>
<input id="fotc" name="otp" autocomplete="one-time-code" style="top:90px">
"#;
const BLANK: (f64, f64) = (700.0, 500.0);
const WAIT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(20);
const SETTLE: Duration = Duration::from_millis(300);
const DROPPED_WATCH: Duration = Duration::from_millis(500);
const FILLED_WITHIN: Duration = Duration::from_millis(500);
const KEY_EVENTS: &[&str] = &["keydown", "keypress", "keyup", "paste"];
const FILL_EVENTS: &[&str] = &["beforeinput", "input", "change"];
const USERNAME: &str = "ada@example.com";
const PASSWORD: &str = "c0rrect horse é";
const CODE: &str = "482913";
const TYPED: &str = "typed";
const PASTED: &str = " pasted";
const DOCS: &[&str] = &["top", "cross", "same", "nested"];

fn framed(name: &str, host: &str, path: &str, top: i64, left: i64) -> String {
    format!(
        "<iframe name=\"{name}\" style=\"left:{left}px;top:{top}px\"></iframe><script>document.getElementsByName(\"{name}\")[0].src = `http://{host}:${{location.port}}/{path}`;</script>"
    )
}

fn page() -> String {
    format!(
        "<!doctype html><meta charset=\"utf-8\"><title>login</title>{STYLE}{LOGIN_FORMS}{}{}{}{REPORTER}",
        framed("cross", CROSS_SITE_HOST, "frame", CROSS_TOP, FRAME_LEFT),
        framed("same", SAME_SITE_HOST, "frame", SAME_TOP, FRAME_LEFT),
        framed("outer", CROSS_SITE_HOST, "outer", NESTED_TOP, FRAME_LEFT),
    )
}

fn outer() -> String {
    format!(
        "<!doctype html><meta charset=\"utf-8\"><title>outer</title>{STYLE}{}",
        framed("nested", SAME_SITE_HOST, "frame", 0, 0)
    )
}

fn frame() -> String {
    format!(
        "<!doctype html><meta charset=\"utf-8\"><title>frame</title>{STYLE}{FRAME_FORMS}{REPORTER}"
    )
}

const fn at(top: i64, left: i64) -> (f64, f64) {
    ((left + 150) as f64, (top + 14) as f64)
}

const fn in_frame(frame_top: i64, top: i64) -> (f64, f64) {
    at(frame_top + top, FRAME_LEFT)
}

#[derive(Debug, Clone, Copy)]
struct Login {
    username: Option<&'static str>,
    password: Option<&'static str>,
    code: Option<&'static str>,
}

const BOTH: Login = Login {
    username: Some(USERNAME),
    password: Some(PASSWORD),
    code: None,
};
const ONLY_PASSWORD: Login = Login {
    username: None,
    password: Some(PASSWORD),
    code: None,
};
const ONLY_CODE: Login = Login {
    username: None,
    password: None,
    code: Some(CODE),
};

fn filled_login(login: Login) -> ForwardedInput {
    ForwardedInput::FilledLogin(types::FilledLogin {
        username: login.username.map(str::to_owned),
        password: login.password.map(str::to_owned),
        code: login.code.map(str::to_owned),
    })
}

fn text_entry(text: &str) -> ForwardedInput {
    ForwardedInput::TextEntry(types::TextEntry {
        text: text.to_owned(),
    })
}

struct Fill {
    name: &'static str,
    doc: &'static str,
    focus: (f64, f64),
    focused: &'static str,
    login: Login,
    events: &'static [(&'static str, &'static str)],
    values: &'static [(&'static str, &'static str)],
}

const FILLS: &[Fill] = &[
    Fill {
        name: "both fields with focus on the password",
        doc: "top",
        focus: at(50, 0),
        focused: "pass",
        login: BOTH,
        events: &[
            ("beforeinput", "user"),
            ("input", "user"),
            ("change", "user"),
            ("beforeinput", "pass"),
            ("input", "pass"),
        ],
        values: &[("user", USERNAME), ("pass", PASSWORD)],
    },
    Fill {
        name: "both fields with focus on the username, replacing its text",
        doc: "top",
        focus: at(90, 0),
        focused: "user2",
        login: BOTH,
        events: &[
            ("beforeinput", "user2"),
            ("input", "user2"),
            ("beforeinput", "pass2"),
            ("input", "pass2"),
            ("change", "pass2"),
        ],
        values: &[("user2", USERNAME), ("pass2", PASSWORD)],
    },
    Fill {
        name: "only the password",
        doc: "top",
        focus: at(210, 0),
        focused: "pass3",
        login: ONLY_PASSWORD,
        events: &[("beforeinput", "pass3"), ("input", "pass3")],
        values: &[("pass3", PASSWORD)],
    },
    Fill {
        name: "an email username",
        doc: "top",
        focus: at(290, 0),
        focused: "mailpass",
        login: BOTH,
        events: &[
            ("beforeinput", "mail"),
            ("input", "mail"),
            ("change", "mail"),
            ("beforeinput", "mailpass"),
            ("input", "mailpass"),
        ],
        values: &[("mail", USERNAME), ("mailpass", PASSWORD)],
    },
    Fill {
        name: "a password with no username field",
        doc: "top",
        focus: at(330, 0),
        focused: "lone",
        login: BOTH,
        events: &[("beforeinput", "lone"), ("input", "lone")],
        values: &[("lone", PASSWORD)],
    },
    Fill {
        name: "a form that blocks paste",
        doc: "top",
        focus: at(410, 0),
        focused: "bpass",
        login: BOTH,
        events: &[
            ("beforeinput", "buser"),
            ("input", "buser"),
            ("change", "buser"),
            ("beforeinput", "bpass"),
            ("input", "bpass"),
        ],
        values: &[("buser", USERNAME), ("bpass", PASSWORD)],
    },
    Fill {
        name: "a form in a same-site cross-origin frame",
        doc: "same",
        focus: in_frame(SAME_TOP, 50),
        focused: "fpass",
        login: BOTH,
        events: &[
            ("beforeinput", "fuser"),
            ("input", "fuser"),
            ("change", "fuser"),
            ("beforeinput", "fpass"),
            ("input", "fpass"),
        ],
        values: &[("fuser", USERNAME), ("fpass", PASSWORD)],
    },
    Fill {
        name: "a one-time code in a same-site cross-origin frame",
        doc: "same",
        focus: in_frame(SAME_TOP, 90),
        focused: "fotc",
        login: ONLY_CODE,
        events: &[("beforeinput", "fotc"), ("input", "fotc")],
        values: &[("fotc", CODE)],
    },
    Fill {
        name: "a form in a same-site frame inside a cross-site frame",
        doc: "nested",
        focus: in_frame(NESTED_TOP, 10),
        focused: "fuser",
        login: BOTH,
        events: &[
            ("beforeinput", "fuser"),
            ("input", "fuser"),
            ("beforeinput", "fpass"),
            ("input", "fpass"),
            ("change", "fpass"),
        ],
        values: &[("fuser", USERNAME), ("fpass", PASSWORD)],
    },
];

struct Role(&'static str, (f64, f64), &'static str, &'static str, bool);

const ROLES: &[Role] = &[
    Role("top", at(10, 0), "user", USERNAME_ROLE, true),
    Role("top", at(50, 0), "pass", CURRENT_PASSWORD, true),
    Role("top", at(250, 0), "mail", USERNAME_ROLE, true),
    Role("top", at(330, 0), "lone", CURRENT_PASSWORD, false),
    Role("top", at(530, 0), "nuser", USERNAME_ROLE, true),
    Role("top", at(570, 0), "npass", NEW_PASSWORD, true),
    Role("top", at(610, 0), "otc", ONE_TIME_CODE, false),
    Role("top", at(650, 0), "search", NO_ROLE, false),
    Role("top", at(490, FRAME_LEFT), "shown", CURRENT_PASSWORD, false),
    Role("cross", in_frame(CROSS_TOP, 10), "fuser", NO_ROLE, false),
    Role("cross", in_frame(CROSS_TOP, 50), "fpass", NO_ROLE, false),
    Role("cross", in_frame(CROSS_TOP, 90), "fotc", NO_ROLE, false),
    Role("same", in_frame(SAME_TOP, 10), "fuser", USERNAME_ROLE, true),
    Role(
        "same",
        in_frame(SAME_TOP, 50),
        "fpass",
        CURRENT_PASSWORD,
        true,
    ),
    Role("same", in_frame(SAME_TOP, 90), "fotc", ONE_TIME_CODE, false),
    Role(
        "nested",
        in_frame(NESTED_TOP, 10),
        "fuser",
        USERNAME_ROLE,
        true,
    ),
    Role(
        "nested",
        in_frame(NESTED_TOP, 50),
        "fpass",
        CURRENT_PASSWORD,
        true,
    ),
];

const REFUSED: &[(&str, (f64, f64), Login)] = &[
    ("fpass", in_frame(CROSS_TOP, 50), BOTH),
    ("fuser", in_frame(CROSS_TOP, 10), BOTH),
    ("fotc", in_frame(CROSS_TOP, 90), ONLY_CODE),
];

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_login_fill",
    "FirefoxLoginFillTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: "tests.test_live_input_units.LiveForwardedTextTests",
    },
    Lane::Serial {
        reason: "asserts login fill completes within 500 ms",
    },
    &[
        LiveCaseSpec::new(
            "test_a_fill_lands_in_the_focused_login_form_as_firefoxs_own_fill",
            a_fill_lands_in_the_focused_login_form_as_firefoxs_own_fill,
        ),
        LiveCaseSpec::new(
            "test_a_fill_after_focus_left_the_form_is_dropped_quietly",
            a_fill_after_focus_left_the_form_is_dropped_quietly,
        ),
        LiveCaseSpec::new(
            "test_the_focused_fields_login_role_comes_from_the_tabs_markup",
            the_focused_fields_login_role_comes_from_the_tabs_markup,
        ),
        LiveCaseSpec::new(
            "test_a_cross_site_frame_takes_no_fill_but_still_takes_typing_and_paste",
            a_cross_site_frame_takes_no_fill_but_still_takes_typing_and_paste,
        ),
    ],
)
.shared_driver();

struct LoginPage {
    server: FixtureServer,
    driver: Driver,
    tab: TabId,
}

impl Drop for LoginPage {
    fn drop(&mut self) {
        self.server.close();
    }
}

fn field(report: &Value, name: &str) -> String {
    text(&report[name])
}

impl LoginPage {
    fn set_up(ctx: &mut CaseContext<'_>) -> CaseOutcome<Self> {
        let (page, frame, outer) = (page(), frame(), outer());
        let server = FixtureServer::new(
            DEFAULT_PROBE,
            &[
                ("/login", page.as_str()),
                ("/frame", frame.as_str()),
                ("/outer", outer.as_str()),
            ],
        )?;
        let mut driver = ctx.started(None)?;
        let url = server.url().replace(FIXTURE_HOST, TOP_HOST);
        let tab = opened_tab(&mut driver, &format!("{url}login"))?;
        let mut login = Self {
            server,
            driver,
            tab,
        };
        login.until(
            |seen| {
                let loaded: Vec<String> = seen
                    .iter()
                    .filter(|report| report["kind"] == "loaded")
                    .map(|report| field(report, "doc"))
                    .collect();
                DOCS.iter().all(|doc| loaded.iter().any(|seen| seen == doc))
            },
            0,
        )?;
        Ok(login)
    }

    fn count(&self) -> usize {
        self.server.reports().len()
    }

    fn seen(&self, start: usize) -> Vec<Value> {
        let mut reports: Vec<Value> = self
            .server
            .reports()
            .into_iter()
            .skip(start)
            .filter(Value::is_object)
            .collect();
        reports.sort_by(|left, right| {
            (field(left, "doc"), left["sequence"].as_i64())
                .cmp(&(field(right, "doc"), right["sequence"].as_i64()))
        });
        reports
    }

    fn until(&mut self, done: impl Fn(&[Value]) -> bool, start: usize) -> CaseOutcome<Vec<Value>> {
        let deadline = clock::now() + WAIT;
        while !done(&self.seen(start)) {
            if clock::now() > deadline {
                return Err(CaseError::Failed(format!(
                    "the page did not report in time: {}",
                    Value::Array(self.seen(start))
                )));
            }
            pump_for(&mut self.driver, POLL)?;
        }
        Ok(self.seen(start))
    }

    fn forward(&mut self, event: ForwardedInput) -> CaseOutcome {
        let tab = self.tab.clone();
        Ok(forward_input(&mut self.driver, &tab, event)?)
    }

    fn focus(&mut self, at: (f64, f64), doc: &str, target: &str) -> CaseOutcome<usize> {
        let start = self.count();
        self.forward(pointer_tap(point(at.0, at.1)?))?;
        self.until(
            |seen| {
                seen.iter().any(|report| {
                    report["doc"] == doc
                        && report["kind"] == "focusin"
                        && report["target"] == target
                })
            },
            start,
        )?;
        pump_for(&mut self.driver, SETTLE)?;
        Ok(self.count())
    }
}

fn kinds_in<'a>(seen: &'a [Value], kinds: &[&str]) -> Vec<&'a Value> {
    seen.iter()
        .filter(|report| kinds.contains(&field(report, "kind").as_str()))
        .collect()
}

fn a_fill_lands_in_the_focused_login_form_as_firefoxs_own_fill(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut login = LoginPage::set_up(ctx)?;
    for fill in FILLS {
        ctx.subtest(fill.name, |ctx| {
            let start = login.focus(fill.focus, fill.doc, fill.focused)?;
            let begun = clock::now();
            login.forward(filled_login(fill.login))?;
            let took = clock::now().saturating_duration_since(begun);
            login.until(
                |seen| {
                    seen.iter()
                        .filter(|report| report["kind"] == "autofill")
                        .count()
                        >= fill.values.len()
                },
                start,
            )?;
            pump_for(&mut login.driver, SETTLE)?;
            let seen: Vec<Value> = login
                .seen(start)
                .into_iter()
                .filter(|report| report["doc"] == fill.doc)
                .collect();
            ctx.assert_true(took < FILLED_WITHIN, &format!("{took:?}"))?;
            ctx.assert_eq(json!([]), kinds_in(&seen, KEY_EVENTS))?;
            let fired = kinds_in(&seen, FILL_EVENTS);
            ctx.assert_eq(
                fill.events
                    .iter()
                    .map(|(kind, target)| [*kind, *target])
                    .collect::<Vec<_>>(),
                fired
                    .iter()
                    .map(|report| [field(report, "kind"), field(report, "target")])
                    .collect::<Vec<_>>(),
            )?;
            for event in &fired {
                ctx.assert_true(event["trusted"].as_bool() == Some(true), "")?;
                if event["kind"] != "change" {
                    ctx.assert_eq("insertReplacementText", &event["inputType"])?;
                }
            }
            let mut cancelable: Vec<Value> = Vec::new();
            for report in fired
                .iter()
                .filter(|report| report["kind"] == "beforeinput")
            {
                if !cancelable.contains(&report["cancelable"]) {
                    cancelable.push(report["cancelable"].clone());
                }
            }
            ctx.assert_eq(json!([false]), cancelable)?;
            let values: serde_json::Map<String, Value> = fired
                .iter()
                .filter(|report| report["kind"] == "input")
                .map(|report| (field(report, "target"), report["value"].clone()))
                .collect();
            ctx.assert_eq(
                fill.values
                    .iter()
                    .map(|(target, value)| ((*target).to_owned(), Value::from(*value)))
                    .collect::<serde_json::Map<String, Value>>(),
                values,
            )?;
            let filled: serde_json::Map<String, Value> = seen
                .iter()
                .filter(|report| report["kind"] == "autofill")
                .map(|report| (field(report, "target"), report["filled"].clone()))
                .collect();
            ctx.assert_eq(
                fill.values
                    .iter()
                    .map(|(target, _)| ((*target).to_owned(), Value::Bool(true)))
                    .collect::<serde_json::Map<String, Value>>(),
                filled,
            )
        });
    }
    Ok(())
}

fn a_fill_after_focus_left_the_form_is_dropped_quietly(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut login = LoginPage::set_up(ctx)?;
    login.focus(at(490, 0), "top", "apass")?;
    let start = login.count();
    login.forward(pointer_tap(point(BLANK.0, BLANK.1)?))?;
    login.until(
        |seen| seen.iter().any(|report| report["kind"] == "mousedown"),
        start,
    )?;
    pump_for(&mut login.driver, SETTLE)?;
    let start = login.count();
    login.forward(filled_login(BOTH))?;
    pump_for(&mut login.driver, DROPPED_WATCH)?;
    ctx.assert_eq(Vec::<Value>::new(), login.seen(start))
}

fn the_focused_fields_login_role_comes_from_the_tabs_markup(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut login = LoginPage::set_up(ctx)?;
    for Role(doc, at, target, role, paired) in ROLES {
        ctx.subtest(&format!("doc={doc}, target={target}"), |ctx| {
            login.focus(*at, doc, target)?;
            let tab = login.tab.clone();
            let field = login.driver.call(ops::FocusedField { tab_id: tab }, None)?;
            ctx.assert_eq((*role, *paired), (field.login.as_str(), field.paired))
        });
    }
    Ok(())
}

fn a_cross_site_frame_takes_no_fill_but_still_takes_typing_and_paste(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut login = LoginPage::set_up(ctx)?;
    for (target, at, refused) in REFUSED {
        ctx.subtest(target, |ctx| {
            let start = login.focus(*at, "cross", target)?;
            login.forward(filled_login(*refused))?;
            pump_for(&mut login.driver, SETTLE)?;
            ctx.assert_eq(Vec::<Value>::new(), login.seen(start))?;
            login.forward(text_entry(TYPED))?;
            login.forward(pasted_text(PASTED, false))?;
            let expected = Value::from(format!("{TYPED}{PASTED}"));
            let seen = login.until(
                |seen| {
                    seen.iter()
                        .rfind(|report| report["kind"] == "input")
                        .is_some_and(|report| report["value"] == expected)
                },
                start,
            )?;
            let mut inputs: Vec<(String, String)> = seen
                .iter()
                .filter(|report| report["kind"] == "input")
                .map(|report| (field(report, "doc"), field(report, "target")))
                .collect();
            inputs.sort();
            inputs.dedup();
            ctx.assert_eq(vec![("cross".to_owned(), (*target).to_owned())], inputs)?;
            ctx.assert_eq(
                Vec::<Value>::new(),
                seen.iter()
                    .filter(|report| {
                        report["kind"] == "autofill"
                            && super::slice4_helpers::truthy(&report["filled"])
                    })
                    .collect::<Vec<_>>(),
            )
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{frame, outer, page};

    #[test]
    fn the_pages_keep_their_markup() {
        assert!(page().ends_with("</script>"));
        assert!(outer().contains("accounts.site.localhost"));
        assert!(frame().contains("id=\"fotc\""));
    }
}
