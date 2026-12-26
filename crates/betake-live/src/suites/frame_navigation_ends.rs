use std::collections::BTreeMap;
use std::net::TcpListener;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use serde_json::Value;

use super::slice1_helpers::{fixture_url, marker_ref, seconds, text_of};
use super::slice3_helpers::{assert_below, bodiless};
use crate::clock;
use crate::fixtures::{HttpServer, Request, Response, percent_decode, quote};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_frame_changes",
    "LiveFrameNavigationEndTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "asserts settle replies finish within the change report settle time",
    },
    &[
        LiveCaseSpec::new(
            "test_a_navigation_the_frame_cancels_or_handles_itself_ends_the_wait",
            a_navigation_the_frame_cancels_or_handles_itself_ends_the_wait,
        ),
        LiveCaseSpec::new(
            "test_a_navigation_whose_response_keeps_the_document_ends_the_wait",
            a_navigation_whose_response_keeps_the_document_ends_the_wait,
        ),
        LiveCaseSpec::new(
            "test_a_stopped_or_superseded_navigation_ends_the_wait",
            a_stopped_or_superseded_navigation_ends_the_wait,
        ),
        LiveCaseSpec::new(
            "test_a_navigation_that_fails_into_an_error_page_ends_the_wait",
            a_navigation_that_fails_into_an_error_page_ends_the_wait,
        ),
    ],
)
.weight(40.0);

const HELD_RESPONSE: Duration = Duration::from_secs(10);
const SETTLE_CEILING_SECONDS: f64 = 2.0;
const PREVENT: &str = "navigation.addEventListener('navigate',event=>event.preventDefault());";
const INTERCEPT: &str = "navigation.addEventListener('navigate',event=>event.intercept({handler:()=>new Promise(done=>setTimeout(done,100))}));";

fn on_go(action: &str) -> String {
    format!("document.getElementById('go').addEventListener('click',()=>{{{action}}});")
}

fn go_link(href: &str, script: &str) -> (String, String) {
    (
        format!("<a id=go href=\"{href}\">Go</a>"),
        script.to_owned(),
    )
}

fn go_button(action: &str) -> (String, String) {
    (
        "<button type=button id=go>Go</button>".to_owned(),
        on_go(action),
    )
}

type Frames = Mutex<BTreeMap<String, (String, String)>>;

#[derive(Default)]
struct Release {
    released: Mutex<bool>,
    arrived: Condvar,
}

impl Release {
    fn wait(&self) {
        let released = self.released.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = self
            .arrived
            .wait_timeout_while(released, HELD_RESPONSE, |released| !*released);
    }

    fn release(&self) {
        *self.released.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.arrived.notify_all();
    }
}

struct EndingNavigations {
    frames: Arc<Frames>,
    release: Arc<Release>,
    refused_port: u16,
    server: HttpServer,
}

fn os_error(error: std::io::Error) -> CaseError {
    CaseError::error("OSError", error)
}

fn html(body: &str) -> Response {
    Response::html(body.to_owned())
}

fn answer(frames: &Frames, release: &Release, request: &Request) -> Response {
    if let Some(label) = request.path.strip_prefix("/frame/") {
        let label = percent_decode(label, false);
        let known = frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&label)
            .cloned();
        let Some((control, script)) = known else {
            return bodiless(404);
        };
        return html(&format!(
            "<html><body><p>Frame {label} ready</p>{control}<script>{script}</script></body></html>"
        ));
    }
    match request.path.as_str() {
        "/next" => html("<html><body>Next page</body></html>"),
        "/status/204" => bodiless(204),
        "/status/205" => bodiless(205),
        "/attachment" => Response::text("attachment body")
            .with_header("Content-Disposition", "attachment; filename=\"ending.txt\""),
        "/held" => {
            release.wait();
            html("<html><body>Held page</body></html>")
        }
        "/x-frame-options" => {
            html("<html><body>Denied</body></html>").with_header("X-Frame-Options", "DENY")
        }
        "/frame-ancestors" => html("<html><body>Denied</body></html>")
            .with_header("Content-Security-Policy", "frame-ancestors 'none'"),
        _ => bodiless(404),
    }
}

impl EndingNavigations {
    fn start() -> CaseOutcome<Self> {
        let closed = TcpListener::bind(("127.0.0.1", 0)).map_err(os_error)?;
        let refused_port = closed.local_addr().map_err(os_error)?.port();
        drop(closed);
        let frames = Arc::new(Frames::default());
        let release = Arc::new(Release::default());
        let server = {
            let frames = Arc::clone(&frames);
            let release = Arc::clone(&release);
            HttpServer::start(
                move |request| Some(answer(&frames, &release, request)),
                None,
            )
            .map_err(os_error)?
        };
        Ok(Self {
            frames,
            release,
            refused_port,
            server,
        })
    }

    fn frame_url(&self, label: &str, (control, script): &(String, String)) -> String {
        self.frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                label.to_owned(),
                (
                    control.replace("REFUSED_PORT", &self.refused_port.to_string()),
                    script.clone(),
                ),
            );
        format!(
            "http://localhost:{}/frame/{}",
            self.server.port(),
            quote(label, "/")
        )
    }

    fn close(&mut self) {
        self.release.release();
        self.server.close();
    }
}

impl Drop for EndingNavigations {
    fn drop(&mut self) {
        self.close();
    }
}

type Ending = (Value, String);

fn click_ending_navigations(
    ctx: &mut CaseContext<'_>,
    cases: &[(&str, (String, String))],
) -> CaseOutcome<BTreeMap<String, Ending>> {
    let mut navigations = EndingNavigations::start()?;
    let outcomes = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let mut outcomes = BTreeMap::new();
        let mut opening: &[&str] = &["tab", "new"];
        for (label, go) in cases {
            let frame_url = navigations.frame_url(label, go);
            let gate_url = fixture_url(
                ctx,
                "gate.html",
                format!(
                    "<html><body style='margin:0'><h1>Gate</h1><iframe width=\"480\" height=\"240\" src=\"{frame_url}\"></iframe></body></html>"
                ),
            )?;
            let mut arguments = opening.to_vec();
            arguments.push(&gate_url);
            ctx.session_result(&session, &arguments)?;
            opening = &["open"];
            ctx.session_result(&session, &["wait", "--text", &format!("Frame {label} ready")])?;
            let content = text_of(&ctx.session_result(&session, &["read"])?["content"]);

            let go = marker_ref(&content, "Go")?;
            let started = clock::now();
            let report = ctx.session_result(&session, &["click", &go])?;
            let spent = seconds(started);

            ctx.subtest(label, |ctx| {
                assert_below(
                    ctx,
                    spent,
                    SETTLE_CEILING_SECONDS,
                    "the click waited out the settle ceiling",
                )
            });
            let read = text_of(&ctx.session_result(&session, &["read"])?["content"]);
            outcomes.insert((*label).to_owned(), (report, read));
        }
        Ok(outcomes)
    });
    navigations.close();
    outcomes
}

fn assert_frames_stayed(ctx: &CaseContext<'_>, outcomes: &BTreeMap<String, Ending>) -> CaseOutcome {
    for (label, (_, read)) in outcomes {
        ctx.assert_contains(&format!("Frame {label} ready"), read)?;
    }
    Ok(())
}

fn a_navigation_the_frame_cancels_or_handles_itself_ends_the_wait(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let outcomes = click_ending_navigations(
        ctx,
        &[
            ("prevented first", go_link("/next", PREVENT)),
            ("prevented last", go_link("/next", &on_go(PREVENT))),
            ("intercepted first", go_link("/next", INTERCEPT)),
            ("intercepted last", go_link("/next", &on_go(INTERCEPT))),
        ],
    )?;

    assert_frames_stayed(ctx, &outcomes)
}

fn a_navigation_whose_response_keeps_the_document_ends_the_wait(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let outcomes = click_ending_navigations(
        ctx,
        &[
            ("no content", go_link("/status/204", "")),
            ("reset content", go_link("/status/205", "")),
            ("attachment", go_link("/attachment", "")),
        ],
    )?;

    assert_frames_stayed(ctx, &outcomes)?;
    let attachment = outcomes
        .get("attachment")
        .map_or(Value::Null, |(report, _)| report.clone());
    ctx.assert_true(
        attachment.get("downloads").is_some(),
        &format!("'downloads' not found in {attachment}"),
    )
}

fn a_stopped_or_superseded_navigation_ends_the_wait(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let outcomes = click_ending_navigations(
        ctx,
        &[
            (
                "stopped",
                go_button("location.href='/held';setTimeout(()=>window.stop(),100);"),
            ),
            (
                "superseded",
                go_button(
                    "location.href='/held';setTimeout(()=>{location.href='/status/204';},100);",
                ),
            ),
        ],
    )?;

    assert_frames_stayed(ctx, &outcomes)
}

fn a_navigation_that_fails_into_an_error_page_ends_the_wait(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let outcomes = click_ending_navigations(
        ctx,
        &[
            ("refused", go_link("http://127.0.0.1:REFUSED_PORT/", "")),
            ("x-frame-options", go_link("/x-frame-options", "")),
            ("frame-ancestors", go_link("/frame-ancestors", "")),
        ],
    )?;

    for (label, (_, read)) in &outcomes {
        ctx.assert_not_contains(&format!("Frame {label} ready"), read)?;
    }
    Ok(())
}
