use std::time::Duration;

use serde_json::{Value, json};

use super::slice2_helpers::{Checks, at_ref, content, text};
use super::slice2_records::{PostRecord, json_body, page_response};
use crate::fixtures::Response;
use crate::harness::looked_refs;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_real_input",
    "LiveRealInputTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_pages_receive_each_command_as_real_user_input",
            pages_receive_each_command_as_real_user_input,
        ),
        LiveCaseSpec::new(
            "test_a_session_of_observation_and_actions_adds_nothing_the_page_can_see",
            a_session_of_observation_and_actions_adds_nothing_the_page_can_see,
        ),
    ],
)
.weight(56.0);

const RECORDING_PAGE: &str = r###"<html><head><title>Input Record</title><style>body{margin:0;height:3000px;font-family:sans-serif}#spot{position:absolute;left:0;top:0;width:240px;height:140px;background:#cde}#controls{position:absolute;left:280px;top:20px;width:320px}#controls>*,#choices>*{display:block;margin:6px 0}#choices{position:absolute;left:640px;top:20px;width:240px}#handle{position:absolute;left:40px;top:220px;width:120px;height:80px;background:#9ad;cursor:grab;user-select:none;touch-action:none}#pane{position:absolute;left:280px;top:330px;width:240px;height:160px;overflow:auto}#pane-content{height:1200px}</style></head><body><div id="spot"></div><div id="controls"><button id="click-target" type="button">Click target</button><button id="hover-target" type="button">Hover target</button><label for="type-field">Type field</label><input id="type-field" value="ab"><label for="fill-field">Fill field</label><input id="fill-field" value="seed"><label for="press-field">Press field</label><input id="press-field"></div><div id="choices"><label><input id="check-target" type="checkbox">Check target</label><button id="upload-target" type="button">Upload target</button><input id="upload-file" type="file" hidden></div><div id="handle"></div><div id="pane" role="region" aria-label="Scroll pane" tabindex="0"><div id="pane-content">pane content</div></div><script>(()=>{document.getElementById('upload-target').addEventListener('click',()=>document.getElementById('upload-file').showPicker());const load=new URLSearchParams(location.search).get('load');const name=node=>node===window?'window':node&&node.id?node.id:node&&node.nodeName?node.nodeName.toLowerCase():String(node);const mutations=[];new MutationObserver(records=>{for(const record of records){mutations.push({type:record.type,target:name(record.target),attribute:record.attributeName,added:[...record.addedNodes].map(name),removed:[...record.removedNodes].map(name)});}}).observe(document,{subtree:true,childList:true,attributes:true,characterData:true});const state=at=>JSON.stringify({at,globals:Object.getOwnPropertyNames(window).sort(),documentProperties:Object.getOwnPropertyNames(document).sort(),expandos:[...document.querySelectorAll('*')].flatMap(element=>Object.getOwnPropertyNames(element).map(key=>name(element)+'.'+key)),markup:document.documentElement.outerHTML,styleSheets:document.styleSheets.length,adoptedStyleSheets:document.adoptedStyleSheets.length,mutations});const report=at=>navigator.sendBeacon('/report?load='+encodeURIComponent(load),state(at));let sequence=0,pending=[],timer=null;const flush=()=>{timer=null;const batch=pending;pending=[];fetch('/events?load='+encodeURIComponent(load),{method:'POST',body:JSON.stringify(batch),keepalive:true});};const placed=event=>event.screenX===undefined||event.clientX===undefined?null:Math.abs(event.screenX-event.clientX-window.mozInnerScreenX)<=1&&Math.abs(event.screenY-event.clientY-window.mozInnerScreenY)<=1;const record=event=>{pending.push({sequence:sequence++,type:event.type,target:name(event.target),trusted:event.isTrusted,activated:navigator.userActivation.isActive,placed:placed(event),pointer:event.pointerType===undefined?null:event.pointerType,key:event.key===undefined?null:event.key,code:event.code===undefined?null:event.code,editing:event instanceof InputEvent,inputType:event.inputType===undefined?null:event.inputType});if(timer===null)timer=setTimeout(flush,20);};for(const type of ["pointerover", "pointerenter", "pointerdown", "pointermove", "pointerup", "pointerout", "pointerleave", "pointercancel", "gotpointercapture", "lostpointercapture", "mouseover", "mouseenter", "mousedown", "mousemove", "mouseup", "mouseout", "mouseleave", "click", "dblclick", "auxclick", "contextmenu", "keydown", "keypress", "keyup", "beforeinput", "input", "change", "select", "compositionstart", "compositionupdate", "compositionend", "focus", "blur", "focusin", "focusout", "wheel", "scroll", "scrollend", "dragstart", "drag", "dragenter", "dragover", "dragleave", "drop", "dragend", "touchstart", "touchmove", "touchend", "touchcancel"])window.addEventListener(type,record,{capture:true,passive:true});window.addEventListener('load',()=>report('load'));window.addEventListener('pagehide',()=>{if(timer!==null){clearTimeout(timer);flush();}report('leave');});})();</script></body></html>"###;
const LEFT_PAGE: &str =
    r###"<html><head><title>Left</title></head><body><p>left</p></body></html>"###;

const QUIET: Duration = Duration::from_millis(400);
const PRESS: [&str; 5] = ["pointerdown", "mousedown", "pointerup", "mouseup", "click"];
const KEYSTROKE: [&str; 5] = ["keydown", "keypress", "beforeinput", "input", "keyup"];
const REPORTED_STATE: [&str; 7] = [
    "globals",
    "documentProperties",
    "expandos",
    "markup",
    "styleSheets",
    "adoptedStyleSheets",
    "mutations",
];

type Expected = (&'static str, Option<&'static str>);

fn focus_press(field: &'static str) -> Vec<Expected> {
    [
        "pointerdown",
        "mousedown",
        "focus",
        "pointerup",
        "mouseup",
        "click",
    ]
    .into_iter()
    .map(|kind| (kind, Some(field)))
    .collect()
}

fn delivered(expected: &[Expected], events: &[Value]) -> bool {
    let mut remaining = expected.iter().peekable();
    for event in events {
        let Some((kind, target)) = remaining.peek() else {
            break;
        };
        if event["type"] == *kind && target.is_none_or(|target| event["target"] == target) {
            remaining.next();
        }
    }
    remaining.peek().is_none()
}

fn activates(event: &Value) -> bool {
    let kind = event["type"].as_str().unwrap_or_default();
    kind == "pointerdown"
        || kind == "mousedown"
        || (kind == "keydown"
            && event["key"]
                .as_str()
                .is_some_and(|key| key.chars().count() == 1 || key == "Enter"))
}

fn missing_marks(event: &Value) -> Vec<&'static str> {
    let kind = event["type"].as_str().unwrap_or_default();
    let checks = [
        ("isTrusted", event["trusted"] == json!(true)),
        (
            "user activation",
            !activates(event) || event["activated"] == json!(true),
        ),
        (
            "screen position",
            event["placed"].is_null() || event["placed"] == json!(true),
        ),
        (
            "mouse pointer",
            !kind.starts_with("pointer") || event["pointer"] == "mouse",
        ),
        (
            "physical key",
            !["keydown", "keypress", "keyup"].contains(&kind) || truthy(&event["code"]),
        ),
        (
            "input type",
            !["beforeinput", "input"].contains(&kind)
                || (kind == "input" && event["editing"] == json!(false))
                || truthy(&event["inputType"]),
        ),
    ];
    checks
        .into_iter()
        .filter(|(_, present)| !present)
        .map(|(mark, _)| mark)
        .collect()
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
    }
}

fn count(events: &[Value], kind: &str) -> usize {
    events.iter().filter(|event| event["type"] == kind).count()
}

fn event_record() -> CaseOutcome<PostRecord> {
    PostRecord::start(QUIET, |state, request| match request.method.as_str() {
        "GET" => Some(match request.path.as_str() {
            "/record.html" => page_response(RECORDING_PAGE),
            "/left.html" => page_response(LEFT_PAGE),
            _ => Response::status(404),
        }),
        "POST" => {
            let loads = request.query_values("load");
            let payload = json_body(request);
            let (Some(payload), [load]) = (payload, loads.as_slice()) else {
                return Some(Response::status(400));
            };
            match request.path.as_str() {
                "/events" => {
                    state.add_events(load, payload.as_array().cloned().unwrap_or_default());
                }
                "/report" => state.add_report(load, payload),
                _ => return Some(Response::status(400)),
            }
            Some(Response::status(204))
        }
        _ => None,
    })
}

fn record_url(record: &PostRecord, page: &str, load: Option<&str>) -> String {
    let query = load.map_or_else(String::new, |load| format!("?load={load}"));
    record.url(&format!("{page}{query}"))
}

fn opened(
    ctx: &CaseContext<'_>,
    record: &PostRecord,
    session: &str,
    load: &str,
) -> CaseOutcome<Value> {
    ctx.session_result(
        session,
        &["tab", "new", &record_url(record, "record.html", Some(load))],
    )?;
    record.report(load, "load")
}

fn left(
    ctx: &CaseContext<'_>,
    record: &PostRecord,
    session: &str,
    load: &str,
) -> CaseOutcome<Value> {
    ctx.session_result(session, &["open", &record_url(record, "left.html", None)])?;
    record.report(load, "leave")
}

fn observe(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome {
    ctx.session_result(session, &["read"])?;
    ctx.session_result(session, &["snapshot"])?;
    ctx.session_result(session, &["look"])?;
    ctx.session_result(
        session,
        &["find", "role", "button", "--name", "Click target"],
    )?;
    ctx.session_result(session, &["find", "label", "Type field"])?;
    ctx.session_result(session, &["find", "text", "pane content"])?;
    Ok(())
}

struct Delivery {
    command: Vec<String>,
    expected: Vec<Expected>,
    presses: usize,
    received: Vec<Value>,
}

fn pressed(target: &'static str) -> Vec<Expected> {
    std::iter::once(("mousemove", Some(target)))
        .chain(PRESS.into_iter().map(|kind| (kind, Some(target))))
        .collect()
}

fn deliver(
    ctx: &CaseContext<'_>,
    record: &PostRecord,
    session: &str,
    load: &str,
) -> CaseOutcome<Vec<Delivery>> {
    let snapshot = content(&ctx.session_result(session, &["snapshot", "-i"])?);
    let reference = |needle: &str| at_ref(&snapshot, needle);
    let click = reference(r#"button "Click target""#)?;
    let hover = reference(r#"button "Hover target""#)?;
    let typed = reference(r#"textbox "Type field""#)?;
    let fill = reference(r#"textbox "Fill field""#)?;
    let press = reference(r#"textbox "Press field""#)?;
    let check = reference(r#"checkbox "Check target""#)?;
    let upload_target = reference(r#"button "Upload target""#)?;
    let pane = reference(r#"region "Scroll pane""#)?;
    let upload = ctx.root.join("uploads").join("note.txt");
    std::fs::create_dir_all(ctx.root.join("uploads"))
        .and_then(|()| std::fs::write(&upload, "note"))
        .map_err(|error| CaseError::error("OSError", error))?;
    let upload = upload.display().to_string();
    let handle = looked_refs(&ctx.session_result(session, &["look"])?)?
        .into_iter()
        .find(|listed| listed.role == "clickable")
        .map(|listed| listed.r#ref)
        .ok_or_else(|| CaseError::error("StopIteration", "no clickable ref in the look"))?;
    let keystrokes = |field: &'static str, typed: &str| -> Vec<Expected> {
        typed
            .chars()
            .flat_map(|_| KEYSTROKE.into_iter().map(move |kind| (kind, Some(field))))
            .collect()
    };
    let commands: Vec<(Vec<&str>, Vec<Expected>, usize)> = vec![
        (vec!["click", &click], pressed("click-target"), 1),
        (vec!["click", "--at", "20,20"], pressed("spot"), 1),
        (vec!["check", &check], pressed("check-target"), 1),
        (
            vec!["upload", &upload_target, &upload],
            pressed("upload-target"),
            1,
        ),
        (
            vec!["hover", &hover],
            vec![
                ("pointerover", Some("hover-target")),
                ("mouseover", Some("hover-target")),
                ("mousemove", Some("hover-target")),
            ],
            0,
        ),
        (
            vec!["type", &typed, "cd"],
            [focus_press("type-field"), keystrokes("type-field", "cd")].concat(),
            1,
        ),
        (
            vec!["fill", &fill, "filled"],
            [
                focus_press("fill-field"),
                vec![
                    ("beforeinput", Some("fill-field")),
                    ("input", Some("fill-field")),
                ],
            ]
            .concat(),
            1,
        ),
        (
            vec!["press", &press, "Enter"],
            [
                focus_press("press-field"),
                vec![
                    ("keydown", Some("press-field")),
                    ("keypress", Some("press-field")),
                    ("keyup", Some("press-field")),
                ],
            ]
            .concat(),
            1,
        ),
        (
            vec!["press", "Escape"],
            vec![
                ("keydown", Some("press-field")),
                ("keyup", Some("press-field")),
            ],
            0,
        ),
        (
            vec!["drag", &handle, "--by", "0,150"],
            vec![
                ("pointerdown", Some("handle")),
                ("mousedown", Some("handle")),
                ("pointermove", None),
                ("mousemove", None),
                ("pointerup", None),
                ("mouseup", None),
            ],
            1,
        ),
        (
            vec!["scroll", &pane, "down", "200"],
            vec![("wheel", Some("pane-content")), ("scroll", Some("pane"))],
            0,
        ),
        (
            vec!["scroll", "down", "400"],
            vec![("wheel", None), ("scroll", Some("#document"))],
            0,
        ),
    ];
    let mut deliveries = Vec::new();
    for (command, expected, presses) in commands {
        let start = record.count(load);
        ctx.session_result(session, &command)?;
        let received = record.events_after(load, start, |events| delivered(&expected, events));
        deliveries.push(Delivery {
            command: command.iter().map(|part| (*part).to_owned()).collect(),
            expected,
            presses,
            received,
        });
    }
    Ok(deliveries)
}

fn pages_receive_each_command_as_real_user_input(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let record = event_record()?;
    let deliveries = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        opened(ctx, &record, &session, "input")?;
        deliver(ctx, &record, &session, "input")
    })?;

    for delivery in &deliveries {
        let received = &delivery.received;
        ctx.subtest(&format!("command={}", json!(delivery.command)), |ctx| {
            let unmarked: Vec<Value> = received
                .iter()
                .filter_map(|event| {
                    let missing = missing_marks(event);
                    (!missing.is_empty()).then(|| json!([event["type"], event["target"], missing]))
                })
                .collect();
            ctx.assert_eq(Vec::<Value>::new(), unmarked)?;
            ctx.assert_true(
                delivered(&delivery.expected, received),
                &json!(received).to_string(),
            )?;
            let presses: Vec<Value> = received
                .iter()
                .filter(|event| PRESS.iter().any(|kind| event["type"] == *kind))
                .map(|event| json!([event["type"], event["target"]]))
                .collect();
            ctx.assert_eq_shown(
                [delivery.presses, delivery.presses],
                [count(received, "pointerdown"), count(received, "mousedown")],
                &presses,
            )?;
            ctx.assert_eq_shown(
                count(received, "pointerup"),
                count(received, "mouseup"),
                &presses,
            )
        });
    }
    Ok(())
}

fn a_session_of_observation_and_actions_adds_nothing_the_page_can_see(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let record = event_record()?;
    let (baseline_load, baseline_leave, session_load, session_leave) =
        ctx.with_broker(true, |ctx| {
            let baseline = ctx.session_name("baseline");
            let baseline_load = opened(ctx, &record, &baseline, "baseline")?;
            let baseline_leave = left(ctx, &record, &baseline, "baseline")?;

            let session = ctx.session_name("agent");
            let session_load = opened(ctx, &record, &session, "session")?;
            observe(ctx, &session)?;
            deliver(ctx, &record, &session, "session")?;
            observe(ctx, &session)?;
            let session_leave = left(ctx, &record, &session, "session")?;
            Ok((baseline_load, baseline_leave, session_load, session_leave))
        })?;

    let globals = baseline_leave["globals"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    ctx.assert_true(
        globals.iter().any(|name| name == "HTMLElement"),
        "'HTMLElement' not found in globals",
    )?;
    ctx.assert_contains("Click target", &text(&baseline_leave["markup"]))?;
    ctx.assert_eq(json!([]), &baseline_leave["mutations"])?;
    for key in REPORTED_STATE {
        ctx.subtest(&format!("state={key}"), |ctx| {
            ctx.assert_eq(&baseline_load[key], &session_load[key])?;
            ctx.assert_eq(&baseline_leave[key], &session_leave[key])
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{delivered, missing_marks};

    #[test]
    fn delivery_matches_the_expected_events_in_order_skipping_others() {
        let events = [
            json!({"type": "mousemove", "target": "x"}),
            json!({"type": "pointerdown", "target": "x"}),
            json!({"type": "click", "target": "y"}),
        ];
        assert!(delivered(
            &[("mousemove", Some("x")), ("click", None)],
            &events
        ));
        assert!(!delivered(&[("click", None), ("mousemove", None)], &events));
        assert!(!delivered(&[("click", Some("x"))], &events));
    }

    #[test]
    fn a_synthetic_event_misses_the_marks_of_real_input() {
        let real = json!({"type": "keydown", "trusted": true, "activated": true, "placed": null,
            "pointer": null, "key": "a", "code": "KeyA", "editing": false, "inputType": null});
        assert_eq!(Vec::<&str>::new(), missing_marks(&real));
        let synthetic = json!({"type": "keydown", "trusted": false, "activated": false,
            "placed": false, "pointer": null, "key": "a", "code": "", "editing": false,
            "inputType": null});
        assert_eq!(
            vec![
                "isTrusted",
                "user activation",
                "screen position",
                "physical key"
            ],
            missing_marks(&synthetic)
        );
    }
}
