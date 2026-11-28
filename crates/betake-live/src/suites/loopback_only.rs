use std::collections::BTreeSet;
use std::time::Duration;

use crate::clock;
use crate::outside_requests::{OutsideRequestRecorder, outside_requests};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_loopback_only",
    "LoopbackOnlyTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_page_off_loopback_reaches_only_the_recording_proxy",
            a_page_off_loopback_reaches_only_the_recording_proxy,
        ),
        LiveCaseSpec::new(
            "test_background_services_stay_on_loopback_while_pages_load",
            background_services_stay_on_loopback_while_pages_load,
        ),
    ],
)
.weight(67.0);

const OUTSIDE_HOST: &str = "outside.test";
const IDLE_SECONDS: f64 = 45.0;
const IDLE_NAVIGATIONS: u32 = 5;

fn recorder() -> CaseOutcome<&'static OutsideRequestRecorder> {
    outside_requests().map_err(|error| CaseError::error("RuntimeError", error))
}

fn a_page_off_loopback_reaches_only_the_recording_proxy(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &ctx.pages.index_url()])?;
        recorder()?.take();

        for url in [
            format!("http://{OUTSIDE_HOST}/"),
            format!("https://{OUTSIDE_HOST}/"),
        ] {
            ctx.cli(Some(&session), &["open", &url, "--json"])?;
        }

        ctx.assert_eq(
            BTreeSet::from([
                ("GET".to_owned(), OUTSIDE_HOST.to_owned()),
                ("CONNECT".to_owned(), format!("{OUTSIDE_HOST}:443")),
            ]),
            recorder()?
                .take()
                .into_iter()
                .map(|request| (request.method, request.host))
                .collect::<BTreeSet<_>>(),
        )?;
        ctx.stop_broker()
    })
}

fn background_services_stay_on_loopback_while_pages_load(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let index_url = ctx.pages.index_url();
        ctx.session_result(&session, &["tab", "new", &index_url])?;
        for number in 0..IDLE_NAVIGATIONS {
            clock::pause(Duration::from_secs_f64(
                IDLE_SECONDS / f64::from(IDLE_NAVIGATIONS),
            ));
            ctx.session_result(&session, &["open", &format!("{index_url}?{number}")])?;
        }
        ctx.stop_broker()
    })?;

    ctx.assert_eq(
        Vec::<(String, String)>::new(),
        recorder()?
            .take()
            .into_iter()
            .map(|request| (request.method, request.host))
            .collect::<Vec<_>>(),
    )
}
