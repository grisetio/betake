use std::time::Duration;

use crate::clock;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    PlatformScope, Quarantine,
};
use crate::suites::slice5_helpers::{
    Browse as _, LAUNCH_TIMEOUT, LaunchSite, WEBGPU_PAGE, WEBGPU_REPORT, gpu_processes,
    sandbox_state, stock_windowed_adapter,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_webgpu",
    "HeadlessWebGpuTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "probes host GPU adapter and GPU process sandbox",
    },
    &[
        LiveCaseSpec::new(
            "test_headless_webgpu_answers_as_stock_windowed_firefox",
            headless_webgpu_answers_as_stock_windowed_firefox,
        )
        .quarantined(&[Quarantine {
            issue: 577,
            platforms: &[Platform::Linux],
        }]),
        LiveCaseSpec::new(
            "test_the_gpu_process_runs_sandboxed",
            the_gpu_process_runs_sandboxed,
        )
        .platform_specific(PlatformScope {
            platforms: &[Platform::Darwin],
            needs: LIBSYSTEM,
        }),
    ],
);

const GPU_PROCESS_WAIT: Duration = Duration::from_secs(10);
const GPU_PROCESS_POLL: Duration = Duration::from_millis(200);
const SANDBOXED: i32 = 1;
const UNSANDBOXED: i32 = 0;
const LIBSYSTEM: &str = "/usr/lib/libSystem.B.dylib";

fn headless_webgpu_answers_as_stock_windowed_firefox(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut driver = ctx.started(None)?;
    let mut site = LaunchSite::start(&[])?;
    let report = (|| -> CaseOutcome<_> {
        driver.create_tab(Some(&format!("{}/{WEBGPU_PAGE}", site.base_url())), None)?;
        site.wait_for(WEBGPU_REPORT, LAUNCH_TIMEOUT)
    })();
    site.close();
    ctx.assert_eq(stock_windowed_adapter(), report?)
}

fn gpu_process(ctx: &CaseContext<'_>, browser_pid: i32) -> CaseOutcome<i32> {
    let deadline = clock::now() + GPU_PROCESS_WAIT;
    while clock::now() < deadline {
        let found = gpu_processes(browser_pid)?;
        if let Some(first) = found.first() {
            ctx.assert_eq(1, found.len())?;
            return Ok(*first);
        }
        clock::pause(GPU_PROCESS_POLL);
    }
    Err(CaseError::Failed(
        "the browser started no GPU process".into(),
    ))
}

fn the_gpu_process_runs_sandboxed(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let driver = ctx.started(None)?;
    let browser_pid = driver
        .browser_pid()
        .ok_or_else(|| CaseError::Failed("the browser has no pid".into()))?;
    let gpu = gpu_process(ctx, browser_pid)?;
    ctx.assert_eq(UNSANDBOXED, sandbox_state(browser_pid)?)?;
    ctx.assert_eq(SANDBOXED, sandbox_state(gpu)?)
}
