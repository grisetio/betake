use serde_json::{Value, json};

use super::slice2_helpers::{text, write_fixture};
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_page_scroll",
    "LivePageScrollTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_scroll_without_a_ref_moves_whatever_fills_the_view",
            a_scroll_without_a_ref_moves_whatever_fills_the_view,
        ),
        LiveCaseSpec::new(
            "test_a_scroll_while_the_page_replaces_itself_never_reports_a_crash",
            a_scroll_while_the_page_replaces_itself_never_reports_a_crash,
        ),
        LiveCaseSpec::new(
            "test_a_scroll_of_an_empty_tab_never_reports_a_crash",
            a_scroll_of_an_empty_tab_never_reports_a_crash,
        ),
    ],
)
.weight(90.0)
.shared_broker();

const RACED_SCROLLS: usize = 12;

struct Layout {
    name: &'static str,
    source: &'static str,
    moves_document: bool,
}

const LAYOUTS: &[Layout] = &[
    Layout {
        name: "pane",
        source: "<!doctype html><style>html,body{height:100%;margin:0}\
            #pane{height:100vh;overflow:auto}#tall{height:5000px}</style>\
            <div id=pane><div id=tall>laid out</div></div>",
        moves_document: false,
    },
    Layout {
        name: "pane-under-header",
        source: "<!doctype html><style>html,body{height:100%;margin:0}\
            body{display:flex;flex-direction:column}header{height:60px}\
            #pane{flex:1;overflow:auto}#tall{height:5000px}</style>\
            <header>laid out</header><div id=pane><div id=tall>body</div></div>",
        moves_document: false,
    },
    Layout {
        name: "larger-of-two-panes",
        source: "<!doctype html><style>html,body{height:100%;margin:0}body{display:flex}\
            div div{height:5000px}#side,#main{height:100vh;overflow:auto}#side{width:30%}\
            #main{width:70%}#side div{height:calc(100vh + 50px)}</style>\
            <div id=side><div>laid out</div></div><div id=main><div>main</div></div>",
        moves_document: false,
    },
    Layout {
        name: "overlay-over-document",
        source: "<!doctype html><style>body{margin:0;height:5000px}\
            #pane{position:fixed;inset:0;overflow:auto;background:#eee}\
            #tall{height:3000px}</style>\
            <div id=pane><div id=tall>laid out</div></div>",
        moves_document: false,
    },
    Layout {
        name: "shadow-pane",
        source: "<!doctype html><style>html,body{height:100%;margin:0}</style>\
            <div id=host>laid out</div><script>host.attachShadow({mode:'open'}).innerHTML=\
            '<style>#pane{height:100vh;overflow:auto}#tall{height:5000px}</style>\
            <div id=pane><div id=tall><slot></slot></div></div>'</script>",
        moves_document: false,
    },
    Layout {
        name: "quirks-body",
        source: "<style>html{overflow:hidden;height:100%}\
            body{margin:0;overflow:auto;height:100%}#tall{height:5000px}</style>\
            <div id=tall>laid out</div>",
        moves_document: false,
    },
    Layout {
        name: "nested-frames",
        source: "<!doctype html><style>html,body{height:100%;margin:0}\
            iframe{border:0;display:block;width:100%;height:100vh}</style>\
            <iframe srcdoc=\"<!doctype html><style>html,body{height:100%;margin:0}\
            iframe{border:0;display:block;width:100%;height:100vh}</style>\
            <iframe srcdoc='<!doctype html><style>body{margin:0;height:5000px}</style>\
            laid out'></iframe>\"></iframe>",
        moves_document: false,
    },
    Layout {
        name: "cross-origin-frame",
        source: "<!doctype html><style>html,body{height:100%;margin:0}\
            iframe{border:0;display:block;width:100%;height:100vh}</style>\
            <iframe id=other></iframe><script>\
            other.src=`http://localhost:${location.port}/page-scroll-framed.html`</script>",
        moves_document: false,
    },
    Layout {
        name: "still-frame-in-document",
        source: "<!doctype html><style>body{margin:0;height:5000px}\
            iframe{position:sticky;top:0;border:0;display:block;width:100%;height:100vh}</style>\
            <iframe srcdoc=\"<!doctype html>laid out\"></iframe>",
        moves_document: true,
    },
    Layout {
        name: "large-pane-in-document",
        source: "<!doctype html><style>body{margin:0;height:5000px}\
            #pane{height:70vh;overflow:auto}#tall{height:3000px}</style>\
            <div id=pane><div id=tall>laid out</div></div>",
        moves_document: true,
    },
    Layout {
        name: "body-hides-sideways-overflow",
        source: "<!doctype html><style>html,body{height:100%;margin:0}\
            body{overflow-x:hidden}#tall{height:5000px}</style>\
            <div id=tall>laid out</div>",
        moves_document: true,
    },
];

const FRAMED: &str = "<!doctype html><style>body{margin:0;height:5000px}</style><p>laid out</p>";
const RELOADING: &str = "<!doctype html><style>body{margin:0;height:5000px}</style>laid out\
    <script>setTimeout(() => location.reload(), 120)</script>";

fn moved(layout: &Layout, direction: &str, pixels: i64) -> Value {
    let scroll = json!({"direction": direction, "moved": pixels});
    if layout.moves_document {
        let along = if direction == "up" { -pixels } else { pixels };
        json!({"changed": true, "scrolled": [0, along], "scroll": scroll})
    } else {
        json!({"changed": true, "scroll": scroll})
    }
}

fn a_scroll_without_a_ref_moves_whatever_fills_the_view(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        write_fixture(ctx, "page-scroll-framed.html", FRAMED)?;
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new"])?;
        for layout in LAYOUTS {
            ctx.subtest(&format!("layout={}", layout.name), |ctx| {
                let page = format!("page-scroll-{}.html", layout.name);
                let url = write_fixture(ctx, &page, layout.source)?;
                ctx.session_result(&session, &["open", &url])?;
                ctx.session_result(&session, &["wait", "--text", "laid out"])?;
                for (direction, pixels) in [("down", 300), ("up", 200)] {
                    ctx.assert_eq(
                        moved(layout, direction, pixels),
                        ctx.session_result(&session, &["scroll", direction, &pixels.to_string()])?,
                    )?;
                }
                Ok(())
            });
        }
        ctx.stop_broker()
    })
}

fn a_scroll_while_the_page_replaces_itself_never_reports_a_crash(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let url = write_fixture(ctx, "page-scroll-reloading.html", RELOADING)?;
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &url])?;
        for _ in 0..RACED_SCROLLS {
            let done = ctx.cli(Some(&session), &["scroll", "down", "300", "--json"])?;
            let reply: Value = serde_json::from_str(&done.stdout).unwrap_or_default();
            let code = text(&reply["error"]["code"]);
            ctx.assert_true(
                reply["status"] == "succeeded"
                    || ["observation_failed", "unknown_outcome"].contains(&code.as_str()),
                &format!("{}{}", done.stdout, done.stderr),
            )?;
        }
        let still = write_fixture(ctx, "page-scroll-framed.html", FRAMED)?;
        ctx.session_result(&session, &["open", &still])?;
        let scrolled = ctx.session_result(&session, &["scroll", "down", "300"])?;
        ctx.assert_eq(
            json!({"direction": "down", "moved": 300}),
            &scrolled["scroll"],
        )?;
        ctx.stop_broker()
    })
}

fn a_scroll_of_an_empty_tab_never_reports_a_crash(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new"])?;
        let refused = ctx.session_error(&session, &["scroll", "down", "300"])?;
        ctx.assert_eq("observation_failed", &refused["code"])?;
        ctx.assert_eq(
            "no input was sent because the page could not be read; try again, and reload if it fails again",
            &refused["detail"],
        )?;
        ctx.stop_broker()
    })
}
