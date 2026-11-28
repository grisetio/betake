use crate::clock;
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};
use crate::suites::slice3_helpers::{
    assert_at_least, assert_below, at_ref, fixture_page, interactive, text,
};

const NOT_ENABLED_DETAIL: &str = "the ref is disabled";
const UNREADY_GUIDANCE: &str = "it may still become ready: wait for the page to change, for example with betake wait --text TEXT, or with betake wait @REF while it is hidden, then try again";
const TARGET_READY_GRACE_MS: f64 = 3000.0;
const CLICK_TIMEOUT_SECONDS: f64 = 10.0;
const LATE_ENABLE_MS: u32 = 1_500;

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_unready_targets",
    "LiveUnreadyTargetTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_a_disabled_control_is_read_as_disabled_and_fails_fast_when_clicked",
        a_disabled_control_is_read_as_disabled_and_fails_fast_when_clicked,
    )],
);

fn form() -> String {
    format!(
        "<html><head><meta charset=\"utf-8\"><title>Form</title></head><body><button type=\"button\" id=\"save\" disabled>Enregistrer</button> <button type=\"button\" id=\"prepare\">Préparer</button> <button type=\"button\" id=\"send\" disabled>Envoyer</button><p id=\"status\">form ready</p><script>const send=document.getElementById('send');document.getElementById('prepare').addEventListener('click',()=>setTimeout(()=>{{send.disabled=false;}},{LATE_ENABLE_MS}));send.addEventListener('click',()=>{{document.getElementById('status').textContent='sent';}});</script></body></html>"
    )
}

fn a_disabled_control_is_read_as_disabled_and_fails_fast_when_clicked(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let url = fixture_page(ctx, "form.html", form().as_bytes())?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &url])?;
        ctx.session_result(&session, &["wait", "--text", "form ready"])?;
        let content = text(&ctx.session_result(&session, &["read"])?["content"]);
        let snapshot = interactive(ctx, &session, None)?;
        let save = at_ref(&snapshot, "button \"Enregistrer\"")?;
        let prepare = at_ref(&snapshot, "button \"Préparer\"")?;
        let send = at_ref(&snapshot, "button \"Envoyer\"")?;

        let started = clock::now();
        let refused = ctx.session_error(&session, &["click", &save])?;
        let elapsed = clock::seconds_since(started);
        ctx.session_result(&session, &["click", &prepare])?;
        ctx.session_result(&session, &["click", &send])?;
        ctx.session_result(&session, &["wait", "--text", "sent"])?;

        ctx.assert_contains(&format!("Enregistrer [{save} disabled]"), &content)?;
        ctx.assert_eq("invalid_target", &refused["code"])?;
        ctx.assert_eq(
            format!("{NOT_ENABLED_DETAIL}; {UNREADY_GUIDANCE}"),
            &refused["detail"],
        )?;
        assert_at_least(ctx, elapsed, TARGET_READY_GRACE_MS / 1000.0, "")?;
        assert_below(ctx, elapsed, CLICK_TIMEOUT_SECONDS, "")?;
        ctx.stop_broker()
    })
}
