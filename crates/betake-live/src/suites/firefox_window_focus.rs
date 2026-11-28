use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde_json::Value;

use super::slice4_helpers::{create_tab, locked};
use crate::clock;
use crate::fixtures::{HttpServer, Response};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

const FIRST_WINDOW_PAGE: &str = "first-window.html";
const FIRST_WINDOW_REPORT: &str = "first-window";
const LAUNCHES: usize = 5;
const REPORT_TIMEOUT: Duration = Duration::from_secs(15);
const FIRST_WINDOW: &str = r#"<!doctype html>
<meta charset="utf-8">
<title>First window</title>
<script>
(async () => {
  const focused = document.hasFocus();
  const devices = (await navigator.mediaDevices.enumerateDevices()).length;
  await fetch("/report/first-window", { method: "POST", body: JSON.stringify({ focused, devices }) });
})();
</script>
"#;

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_window_focus",
    "FirstWindowFocusTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "checks initial window focus across launches",
    },
    &[LiveCaseSpec::new(
        "test_a_tab_opened_at_launch_loads_in_the_active_window",
        a_tab_opened_at_launch_loads_in_the_active_window,
    )],
);

#[derive(Default)]
struct Reports {
    first: Mutex<Option<Value>>,
    arrived: Condvar,
}

struct FirstWindowSite {
    server: HttpServer,
    reports: Arc<Reports>,
}

impl FirstWindowSite {
    fn start() -> CaseOutcome<Self> {
        let reports = Arc::new(Reports::default());
        let recorded = Arc::clone(&reports);
        let report_path = format!("/report/{FIRST_WINDOW_REPORT}");
        let page_path = format!("/{FIRST_WINDOW_PAGE}");
        let server = HttpServer::start(
            move |request| {
                if request.method == "POST" {
                    if request.path == report_path {
                        let report =
                            serde_json::from_slice::<Value>(&request.body).unwrap_or(Value::Null);
                        let mut first = locked(&recorded.first);
                        if first.is_none() {
                            *first = Some(report);
                        }
                        drop(first);
                        recorded.arrived.notify_all();
                    }
                    return Some(Response::bytes("text/plain", Vec::new()).with_status(204));
                }
                if request.path == page_path {
                    return Some(Response::html(FIRST_WINDOW));
                }
                Some(Response::text("not found").with_status(404))
            },
            None,
        )
        .map_err(|error| CaseError::error("OSError", error))?;
        Ok(Self { server, reports })
    }

    fn base_url(&self) -> String {
        self.server.base_url()
    }

    fn wait_for(&self, timeout: Duration) -> Option<Value> {
        let deadline = clock::now() + timeout;
        let mut first = locked(&self.reports.first);
        loop {
            if let Some(report) = first.as_ref() {
                return Some(report.clone());
            }
            let left = deadline.saturating_duration_since(clock::now());
            if left.is_zero() {
                return None;
            }
            first = self
                .reports
                .arrived
                .wait_timeout(first, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }
}

fn a_tab_opened_at_launch_loads_in_the_active_window(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut reports = Vec::new();
    for _ in 0..LAUNCHES {
        let mut driver = ctx.started(None)?;
        let mut site = FirstWindowSite::start()?;
        create_tab(
            &mut driver,
            Some(&format!("{}/{FIRST_WINDOW_PAGE}", site.base_url())),
        )?;
        let report = site.wait_for(REPORT_TIMEOUT);
        site.server.close();
        driver.stop()?;
        reports.push(report.map_or(Value::Null, |report| report["focused"].clone()));
    }

    ctx.assert_eq(vec![true; LAUNCHES], reports)
}
