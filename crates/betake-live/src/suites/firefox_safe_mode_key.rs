use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::adapter::{LiveAdapter, adapter_program};
use crate::engine::{BrowsingSettings, adapter_config_path, process_environ};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
    Platform, PlatformScope,
};
use crate::run::run_captured;
use crate::suites::slice5_helpers::{
    Browse as _, HOST_COMMAND_TIMEOUT, firefox_fixtures, os_error,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_safe_mode_key",
    "HeldOptionKeyLaunchTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: LAUNCH_PLAN_TESTS,
    },
    Lane::Serial {
        reason: "injects DYLD_INSERT_LIBRARIES to simulate held Option key",
    },
    &[LiveCaseSpec::new(
        "test_a_launch_while_option_is_held_still_connects_its_driver",
        a_launch_while_option_is_held_still_connects_its_driver,
    )],
)
.platform_specific(PlatformScope {
    platforms: &[Platform::Darwin],
    needs: INSERT_LIBRARIES,
});

const LAUNCH_PLAN_TESTS: &str = "crates/betake-firefox/tests/launch_vectors.rs";
const INSERT_LIBRARIES: &str = "DYLD_INSERT_LIBRARIES";

fn option_held_library(directory: &Path) -> CaseOutcome<PathBuf> {
    let library = directory.join("option-held.dylib");
    let mut command = Command::new("cc");
    command
        .args(["-dynamiclib", "-framework", "Carbon", "-o"])
        .arg(&library)
        .arg(firefox_fixtures().join("option-held.c"))
        .stdin(Stdio::null());
    let compiled = match run_captured(command, HOST_COMMAND_TIMEOUT) {
        Ok(compiled) => compiled,
        Err(error) if error.not_found() => {
            return Err(CaseError::error(
                "LiveEngineSetupError",
                "the held-Option launch needs a C compiler",
            ));
        }
        Err(error) => return Err(error.into()),
    };
    if compiled.status != Some(0) {
        return Err(CaseError::error(
            "CalledProcessError",
            format!(
                "cc exited {:?}: {}",
                compiled.status,
                compiled.stderr.trim()
            ),
        ));
    }
    Ok(library)
}

fn shell_quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

fn inserting_program(directory: &Path, library: &Path) -> CaseOutcome<PathBuf> {
    let program = adapter_program(&process_environ())?;
    let wrapper = directory.join("option-held-adapter");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\n{INSERT_LIBRARIES}={} exec {} \"$@\"\n",
            shell_quoted(library),
            shell_quoted(&program)
        ),
    )
    .map_err(os_error)?;
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).map_err(os_error)?;
    Ok(wrapper)
}

fn adapter_through(config: Value, program: PathBuf) -> CaseOutcome<LiveAdapter> {
    let profile = config
        .get("profile_dir")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_default();
    let authority = profile
        .parent()
        .map(|parent| parent.join("profile-authority.json"))
        .unwrap_or_default();
    let settings = BrowsingSettings::new(profile, authority);
    Ok(LiveAdapter::new(
        config,
        adapter_config_path(&settings),
        Some(program),
        None,
    )?)
}

fn a_launch_while_option_is_held_still_connects_its_driver(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let root = ctx.root.clone();
    let library = option_held_library(&root)?;
    let program = inserting_program(&root, &library)?;
    let config = ctx.config()?;
    let adapter = adapter_through(config, program)?;
    let mut driver = ctx.started(Some(adapter))?;
    driver.check_health()?;
    Ok(())
}
