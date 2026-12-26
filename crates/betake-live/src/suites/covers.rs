use serde_json::Value;

use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::suites::slice3_helpers::{at_ref, fixture_page, text};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_covers",
    "LiveCoverTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_bar_that_stays_put_names_the_scroll_that_clears_it",
            a_bar_that_stays_put_names_the_scroll_that_clears_it,
        ),
        LiveCaseSpec::new(
            "test_an_open_popup_names_the_control_that_closes_it",
            an_open_popup_names_the_control_that_closes_it,
        ),
        LiveCaseSpec::new(
            "test_a_mask_with_nothing_to_press_says_to_wait",
            a_mask_with_nothing_to_press_says_to_wait,
        ),
        LiveCaseSpec::new(
            "test_a_click_that_misses_the_ref_never_blames_nothing",
            a_click_that_misses_the_ref_never_blames_nothing,
        ),
        LiveCaseSpec::new(
            "test_cover_detection_skips_unusable_and_unrelated_controls",
            cover_detection_skips_unusable_and_unrelated_controls,
        ),
    ],
);

struct Covered {
    page: &'static str,
    body: &'static str,
    target: &'static str,
    cover: &'static str,
    remedy: Remedy,
    after: &'static str,
}

enum Remedy {
    Scroll(&'static str),
    ScrollRef(&'static str),
    Click(&'static str, &'static str),
}

const STICKY_BAR: Covered = Covered {
    page: "sticky-bar.html",
    body: include_str!("../../../../fixtures/covers/sticky-bar.html"),
    target: "button \"Subscribe\"",
    cover: "banner \"Acme Docs Pricing\"",
    remedy: Remedy::Scroll("up 62"),
    after: "subscribed",
};
const STICKY_CELLS: Covered = Covered {
    page: "sticky-cells.html",
    body: include_str!("../../../../fixtures/covers/sticky-cells.html"),
    target: "button \"Pay 10\"",
    cover: "columnheader \"Amount\"",
    remedy: Remedy::ScrollRef("up 40"),
    after: "paid 10",
};
const FRAMED_FORM: Covered = Covered {
    page: "framed-form.html",
    body: include_str!("../../../../fixtures/covers/framed-form.html"),
    target: "button \"Pay now\"",
    cover: "banner \"Acme Checkout\"",
    remedy: Remedy::Scroll("up 62"),
    after: "paid",
};
const OPEN_MENU: Covered = Covered {
    page: "open-menu.html",
    body: include_str!("../../../../fixtures/covers/open-menu.html"),
    target: "button \"Checkout\"",
    cover: "menu \"Product menu\"",
    remedy: Remedy::Click("close it with", "Products"),
    after: "checked out",
};
const CHAT_PANEL: Covered = Covered {
    page: "chat-panel.html",
    body: include_str!("../../../../fixtures/covers/chat-panel.html"),
    target: "button \"Checkout\"",
    cover: "dialog \"Ask us\"",
    remedy: Remedy::Click("close it with", "Close chat"),
    after: "checked out",
};
const CONSENT_BAR: Covered = Covered {
    page: "consent-bar.html",
    body: include_str!("../../../../fixtures/covers/consent-bar.html"),
    target: "button \"Checkout\"",
    cover: "div \"We use cookies to improve this shop. Accept all Reject all\"",
    remedy: Remedy::Click("refuse consent with", "Reject all"),
    after: "checked out",
};
const PAY_FORM: &str = include_str!("../../../../fixtures/covers/pay-form.html");
const LOADING_MASK: &str = include_str!("../../../../fixtures/covers/loading-mask.html");
const MISSES: &str = include_str!("../../../../fixtures/covers/misses.html");

fn known_ref(snapshot: &str, element: &str) -> String {
    at_ref(snapshot, element).map_or_else(|_| String::new(), |shown| format!(" ({shown})"))
}

fn open(ctx: &mut CaseContext<'_>, page: &str, body: &str) -> CaseOutcome<(String, String)> {
    let url = fixture_page(ctx, page, body.as_bytes())?;
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", &url])?;
    ctx.session_result(&session, &["wait", "--text", "ready"])?;
    let snapshot = text(&ctx.session_result(&session, &["snapshot"])?["content"]);
    Ok((session, snapshot))
}

fn refused(ctx: &CaseContext<'_>, session: &str, target: &str) -> CaseOutcome<String> {
    let refused = ctx.session_error(session, &["click", target])?;
    if refused["code"] != "invalid_target" {
        return Err(CaseError::Failed(format!("click {target}: {refused}")));
    }
    Ok(text(&refused["detail"]))
}

fn follow(ctx: &CaseContext<'_>, session: &str, detail: &str) -> CaseOutcome<Value> {
    let command = detail
        .rsplit_once("betake ")
        .map(|(_, command)| command)
        .ok_or_else(|| CaseError::Failed(format!("{detail} names no command")))?;
    let arguments: Vec<&str> = command.split(' ').collect();
    ctx.session_result(session, &arguments)
}

fn clears(ctx: &mut CaseContext<'_>, covered: &Covered) -> CaseOutcome {
    let (session, snapshot) = open(ctx, covered.page, covered.body)?;
    let target = at_ref(&snapshot, covered.target)?;
    let detail = refused(ctx, &session, &target)?;
    let remedy = match covered.remedy {
        Remedy::Scroll(way) => format!("scroll {target} clear with: betake scroll {way}"),
        Remedy::ScrollRef(way) => {
            format!("scroll {target} clear with: betake scroll {target} {way}")
        }
        Remedy::Click(act, name) => {
            let control = at_ref(&snapshot, &format!("button \"{name}\""))?;
            format!("{act} \"{name}\": betake click {control}")
        }
    };
    let cover = known_ref(&snapshot, covered.cover);
    ctx.assert_eq(
        format!("{target} is covered by {}{cover}; {remedy}", covered.cover),
        &detail,
    )?;
    follow(ctx, &session, &detail)?;
    ctx.session_result(&session, &["click", &target])?;
    ctx.session_result(&session, &["wait", "--text", covered.after])?;
    Ok(())
}

fn a_bar_that_stays_put_names_the_scroll_that_clears_it(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    fixture_page(ctx, "pay-form.html", PAY_FORM.as_bytes())?;
    ctx.with_broker(true, |ctx| {
        for covered in [&STICKY_BAR, &STICKY_CELLS, &FRAMED_FORM] {
            clears(ctx, covered)?;
        }
        ctx.stop_broker()
    })
}

fn an_open_popup_names_the_control_that_closes_it(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        for covered in [&OPEN_MENU, &CHAT_PANEL, &CONSENT_BAR] {
            clears(ctx, covered)?;
        }
        ctx.stop_broker()
    })
}

fn a_mask_with_nothing_to_press_says_to_wait(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, snapshot) = open(ctx, "loading-mask.html", LOADING_MASK)?;
        let checkout = at_ref(&snapshot, "button \"Checkout\"")?;
        let detail = refused(ctx, &session, &checkout)?;
        ctx.assert_contains(&format!("{checkout} is covered by div"), &detail)?;
        ctx.assert_contains("; wait for it to go, then try again", &detail)?;
        ctx.stop_broker()
    })
}

fn a_click_that_misses_the_ref_never_blames_nothing(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, snapshot) = open(ctx, "misses.html", MISSES)?;
        for (element, said) in [
            (
                "button \"Whole reel\"",
                "the click point is outside the viewport",
            ),
            (
                "button \"Next slides\"",
                "the click point misses the part of the ref that shows",
            ),
            (
                "link \"I am\"",
                "the click point misses the part of the ref that shows",
            ),
        ] {
            let target = at_ref(&snapshot, element)?;
            ctx.assert_contains(said, &refused(ctx, &session, &target)?)?;
        }

        let refresh = at_ref(&snapshot, "button \"Refresh quote\"")?;
        ctx.assert_eq(
            format!("{refresh} is covered by div; wait for it to go, then try again"),
            refused(ctx, &session, &refresh)?,
        )?;

        let save = at_ref(&snapshot, "button \"Save for later\"")?;
        let story = at_ref(&snapshot, "link \"Read the story\"")?;
        ctx.assert_eq(
            format!(
                "{save} is covered by link \"Read the story\" ({story}); use it instead with: betake click {story}"
            ),
            refused(ctx, &session, &save)?,
        )?;
        ctx.stop_broker()
    })
}

const EDGE_CASES_HTML: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><style>
  body { margin: 0; font: 16px/20px sans-serif; }
  section { position: relative; height: 180px; margin-bottom: 12px; }
  .target { position: absolute; left: 20px; top: 60px; width: 120px; height: 36px; }
  .bar { position: fixed; left: 0; top: 0; width: 300px; height: 120px; background: #eee; z-index: 2; }
  .panel { position: absolute; left: 0; top: 40px; width: 260px; height: 100px; background: #ddd; z-index: 2; }
</style></head><body>
<p id="status">ready</p>
<div id="stage"></div>
<script>
const stage = document.getElementById("stage");
const mode = new URLSearchParams(location.search).get("mode");
if (mode === "accept-only") {
  stage.innerHTML = '<button class="target" type="button">Buy</button>'
    + '<div class="bar">We use cookies <button type="button" style="position:absolute;right:8px;top:8px">Accept all</button></div>';
} else if (mode === "details") {
  stage.innerHTML = '<section><details open><summary style="height:36px">Products</summary>'
    + '<div class="panel">Menu items</div></details>'
    + '<button class="target" type="button">Buy</button></section>';
} else if (mode === "unrelated-sibling") {
  stage.innerHTML = '<section><button type="button" aria-expanded="true" aria-controls="other">Unrelated</button>'
    + '<div id="other">Other</div>'
    + '<div role="menu" class="panel" aria-label="Options"><div role="menuitem">One</div></div>'
    + '<button class="target" type="button">Buy</button></section>';
} else if (mode === "disabled-close") {
  stage.innerHTML = '<button class="target" type="button">Buy</button>'
    + '<div class="bar" role="dialog" aria-label="Promo">'
    + '<div aria-disabled="true"><button type="button">Close</button></div>'
    + '<button type="button" disabled>Close</button>'
    + '<button type="button" style="pointer-events:none">Close</button>'
    + '<button type="button">Dismiss</button></div>';
}
</script></body></html>"#;

fn cover_detection_skips_unusable_and_unrelated_controls(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let base_url = fixture_page(ctx, "cover-edges.html", EDGE_CASES_HTML.as_bytes())?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let check = |ctx: &CaseContext<'_>, mode: &str| -> CaseOutcome<(String, String)> {
            let url = format!("{base_url}?mode={mode}");
            ctx.session_result(&session, &["tab", "new", &url])?;
            ctx.session_result(&session, &["wait", "--text", "ready"])?;
            let snapshot = text(&ctx.session_result(&session, &["snapshot"])?["content"]);
            let buy = at_ref(&snapshot, "button \"Buy\"")?;
            let detail = refused(ctx, &session, &buy)?;
            Ok((snapshot, detail))
        };

        let (_, accept_only) = check(ctx, "accept-only")?;
        ctx.assert_contains("is covered by div", &accept_only)?;
        if accept_only.contains("use it instead") {
            return Err(CaseError::Failed(format!(
                "accept-only banner offered substitute click: {accept_only}"
            )));
        }

        let (_, details_detail) = check(ctx, "details")?;
        ctx.assert_contains(
            "is covered by div \"Menu items\"; close it with \"Products\"",
            &details_detail,
        )?;

        let (_, unrelated) = check(ctx, "unrelated-sibling")?;
        ctx.assert_contains("is covered by menu \"Options\"", &unrelated)?;
        if unrelated.contains("Unrelated") {
            return Err(CaseError::Failed(format!(
                "unrelated sibling offered as opener: {unrelated}"
            )));
        }

        let (disabled_snap, disabled_detail) = check(ctx, "disabled-close")?;
        let dismiss = at_ref(&disabled_snap, "button \"Dismiss\"")?;
        ctx.assert_contains(
            &format!("close it with \"Dismiss\": betake click {dismiss}"),
            &disabled_detail,
        )?;

        ctx.stop_broker()
    })
}
