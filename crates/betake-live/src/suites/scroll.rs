use std::time::Duration;

use serde_json::{Value, json};

use super::slice2_helpers::{Checks, items, number, text, write_fixture};
use super::slice2_records::{PostRecord, distinct, wheel_record};
use crate::registry::{
    CaseContext, CaseOutcome, EngineScope, HarnessConfig, Lane, LiveCaseSpec, LiveSuiteSpec,
    Platform, PrefValue, Quarantine,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_scroll",
    "LiveScrollTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_long_scroll_moves_its_whole_distance_and_stops_at_the_top",
            a_long_scroll_moves_its_whole_distance_and_stops_at_the_top,
        )
        .quarantined(SCROLL_QUARANTINE),
        LiveCaseSpec::new(
            "test_a_dialog_scroll_moves_the_inner_area_that_holds_its_content",
            a_dialog_scroll_moves_the_inner_area_that_holds_its_content,
        )
        .quarantined(SCROLL_QUARANTINE),
        LiveCaseSpec::new(
            "test_a_scroll_where_nothing_can_scroll_says_so",
            a_scroll_where_nothing_can_scroll_says_so,
        ),
    ],
)
.shared_broker()
.weight(19.0);

pub const SCROLL_QUARANTINE: &[Quarantine] = &[Quarantine {
    issue: 572,
    platforms: &[Platform::Linux],
}];
pub const FIXED_OUT_OF_VIEW_DETAIL: &str =
    "the ref is fixed outside the viewport, so no scroll can bring it into view";
const TWO_DEVICE_PIXELS: &[(&str, PrefValue)] =
    &[("layout.css.devPixelsPerPx", PrefValue::text("2"))];
pub const RECORDED_WHEELS: HarnessConfig = HarnessConfig {
    firefox_prefs: TWO_DEVICE_PIXELS,
    ..HarnessConfig::DEFAULT
};
pub const PIXEL_DELTAS: i64 = 0;
pub const REFUSAL_SECONDS: f64 = 10.0;
const QUIET: Duration = Duration::from_millis(500);

const LONG: &str = r###"<html><head><title>Long</title><style>body{margin:0;height:9000px;font-family:sans-serif}#editor{position:fixed;left:80px;top:80px;width:520px;height:420px;background:#fff;border:1px solid #333}#editor h2{height:60px;margin:0}#inner{height:340px;overflow:auto}#inner div{height:1400px}#status{position:fixed;right:10px;bottom:10px}</style></head><body><div id="editor" role="dialog" aria-label="Editor"><h2>Editor</h2><div id="inner"><div>inner content</div></div></div><p id="status">long ready</p><script>const inner=document.getElementById('inner');inner.addEventListener('scroll',()=>{document.getElementById('status').textContent='inner '+inner.scrollTop;});</script></body></html>"###;
const SHORT: &str = r###"<html><head><title>Short</title><style>body{margin:0}#locked{width:200px;height:100px;overflow:hidden}#locked div{height:600px}</style></head><body><div id="locked" role="region" aria-label="Locked"><div>locked</div></div><p id="status">long ready</p></body></html>"###;
pub const WHEELED: &str = r###"<!doctype html><html><head><title>Wheeled</title><style>body{margin:0;height:9000px;font-family:sans-serif}#pane{position:fixed;left:40px;top:60px;width:300px;height:160px;overflow:auto;background:#eef}#pane div{height:4000px}</style></head><body><div id="pane" role="region" aria-label="Pane"><div>pane ready</div></div><script>(()=>{let sequence=0,pending=[];setInterval(()=>{if(!pending.length)return;const batch=pending;pending=[];fetch('/events',{method:'POST',body:JSON.stringify(batch)});},50);const pane=document.getElementById('pane');const at=()=>({page:scrollY,pane:pane.scrollTop});window.addEventListener('wheel',event=>pending.push({sequence:sequence++,type:'wheel',mode:event.deltaMode,dx:event.deltaX,dy:event.deltaY,inPane:pane.contains(event.target),ratio:devicePixelRatio,...at()}),{capture:true,passive:true});window.addEventListener('scroll',()=>pending.push({sequence:sequence++,type:'scroll',...at()}),{capture:true,passive:true});})();</script></body></html>"###;
pub const CUT_OFF: &str = r###"<!doctype html><html><head><title>Cut off</title><style>body{margin:0;height:9000px;font-family:sans-serif}.pane{width:240px;height:200px;overflow:auto;background:#eef}.pane div{height:4000px}#partly{position:fixed;left:20px;bottom:-60px}#flowing{position:absolute;left:300px;top:calc(100vh - 80px)}#below{position:fixed;left:300px;top:calc(100vh + 40px)}</style></head><body><div id="partly" class="pane" role="region" aria-label="Partly"><div>partly ready</div></div><div id="flowing" class="pane" role="region" aria-label="Flowing"><div>flowing ready</div></div><div id="below" class="pane" role="region" aria-label="Below"><div>below ready</div></div><script>(()=>{let sequence=0,pending=[];setInterval(()=>{if(!pending.length)return;const batch=pending;pending=[];fetch('/events',{method:'POST',body:JSON.stringify(batch)});},50);const panes=[...document.querySelectorAll('.pane')];const at=()=>({page:scrollY,panes:Object.fromEntries(panes.map(pane=>[pane.id,pane.scrollTop]))});window.addEventListener('wheel',event=>pending.push({sequence:sequence++,type:'wheel',dy:event.deltaY,pane:(panes.find(pane=>pane.contains(event.target))||{id:null}).id,...at()}),{capture:true,passive:true});window.addEventListener('scroll',()=>pending.push({sequence:sequence++,type:'scroll',...at()}),{capture:true,passive:true});})();</script></body></html>"###;

pub fn wheels(page: &str) -> CaseOutcome<PostRecord> {
    wheel_record(page.to_owned(), QUIET)
}

pub fn wheeled_url(record: &PostRecord) -> String {
    record.url("wheeled.html")
}

pub struct Turned {
    pub report: Value,
    pub wheels: Vec<Value>,
    pub page: f64,
    pub pane: f64,
}

impl Turned {
    pub fn wheeled(&self) -> CaseOutcome<f64> {
        self.wheels.iter().map(|wheel| number(&wheel["dy"])).sum()
    }

    pub fn modes(&self) -> Vec<Value> {
        distinct(self.wheels.iter().map(|wheel| wheel["mode"].clone()))
    }

    pub fn ratios(&self) -> Vec<Value> {
        distinct(self.wheels.iter().map(|wheel| wheel["ratio"].clone()))
    }
}

pub fn turned(
    ctx: &CaseContext<'_>,
    record: &PostRecord,
    session: &str,
    command: &[&str],
) -> CaseOutcome<Turned> {
    let start = record.settled().len();
    let report = ctx.session_result(session, command)?;
    let events = record.settled();
    let last = events
        .last()
        .cloned()
        .unwrap_or_else(|| json!({"page": 0, "pane": 0}));
    Ok(Turned {
        report,
        wheels: events
            .into_iter()
            .skip(start)
            .filter(|event| event["type"] == "wheel")
            .collect(),
        page: number(&last["page"])?,
        pane: number(&last["pane"])?,
    })
}

fn opened(ctx: &mut CaseContext<'_>, name: &str, source: &str) -> CaseOutcome<String> {
    let url = write_fixture(ctx, name, source)?;
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", &url])?;
    ctx.session_result(&session, &["wait", "--text", "long ready"])?;
    Ok(session)
}

fn ref_of(ctx: &CaseContext<'_>, session: &str, role: &str, name: &str) -> CaseOutcome<String> {
    let found = ctx.session_result(session, &["find", "role", role, "--name", name])?;
    let matches = items(&found["matches"]);
    ctx.assert_eq_shown(1, matches.len(), &found["matches"])?;
    Ok(matches
        .first()
        .map(|found| text(&found["ref"]))
        .unwrap_or_default())
}

fn a_long_scroll_moves_its_whole_distance_and_stops_at_the_top(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (down, up, plain) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "long.html", LONG)?;

        let down = ctx.session_result(&session, &["scroll", "down", "3000"])?;
        let up = ctx.session_result(&session, &["scroll", "up", "4000"])?;
        let plain = ctx.cli(Some(&session), &["scroll", "up", "500"])?;
        Ok((down, up, plain))
    })?;

    ctx.assert_eq(json!([0, 3000]), &down["scrolled"])?;
    ctx.assert_eq(json!({"direction": "down", "moved": 3000}), &down["scroll"])?;
    ctx.assert_eq(json!([0, -3000]), &up["scrolled"])?;
    ctx.assert_eq(
        json!({"direction": "up", "moved": 3000, "asked": 4000, "stop": "edge"}),
        &up["scroll"],
    )?;
    ctx.assert_eq_msg(0, plain.status, &plain.stderr)?;
    ctx.assert_eq(
        "did not scroll up: already at the top\nno interactive changes\n",
        plain.stdout,
    )
}

fn a_dialog_scroll_moves_the_inner_area_that_holds_its_content(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (inner, past_end) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "long.html", LONG)?;
        let editor = ref_of(ctx, &session, "dialog", "Editor")?;

        let inner = ctx.session_result(&session, &["scroll", &editor, "down", "400"])?;
        ctx.session_result(&session, &["wait", "--text", "inner 400"])?;
        let past_end = ctx.session_result(&session, &["scroll", &editor, "down", "2000"])?;
        Ok((inner, past_end))
    })?;

    ctx.assert_no_key("scrolled", &inner)?;
    ctx.assert_eq(json!({"direction": "down", "moved": 400}), &inner["scroll"])?;
    ctx.assert_no_key("scrolled", &past_end)?;
    ctx.assert_eq(
        json!({"direction": "down", "moved": 660, "asked": 2000, "stop": "edge"}),
        &past_end["scroll"],
    )
}

fn a_scroll_where_nothing_can_scroll_says_so(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let refused = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "short.html", SHORT)?;
        let locked = ref_of(ctx, &session, "region", "Locked")?;

        ctx.session_result(&session, &["scroll", &locked, "down", "200"])
    })?;

    ctx.assert_eq(
        json!({
            "changed": false,
            "scroll": {
                "direction": "down",
                "moved": 0,
                "asked": 200,
                "stop": "unscrollable",
            },
        }),
        refused,
    )
}
