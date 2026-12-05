mod addons;
mod configuration;
mod failure;
mod identity;
mod json;
mod plan;
mod platform;
mod policies;
mod prefs;
mod release;
mod report;
mod ublock;

pub use addons::{
    AddonError, Addons, addon_id, addon_manifest, addon_policy_arguments, enabled_addons,
};
pub use configuration::{
    BROWSER_MODE, Browser, BrowserMode, LaunchConfiguration, launch_configuration,
};
pub use failure::{LaunchError, LaunchFailureCause, Refusal, classify_launch_failure};
pub use identity::{
    Area, Graphics, LANGUAGES_PREF, MACHINE_IDENTITY_VERSION, MachineIdentity, PIXEL_RATIO_PREF,
    Presentation, Size, TIME_ZONE_ENV, WINDOW_ENV, firefox_presentation, reported_graphics,
};
pub use plan::{
    Build, CHANNEL_ENV, EARLY_FRAMES_GATE, EXTENSION_ID, FRAME_CAPTURE_GATE, Launch, LaunchConfig,
    NONLOCAL_CONNECTIONS_ENV, NotAPatchGate, PATCH_GATE_PREFIX, PatchGates, PatchedBuild,
    SERIAL_BLOCKED_GATE, browser_home_beside, launch_environment, launch_install, launch_prefs,
    plan_launch, read_patch_manifest, serial_blocked, stream_source,
};
pub use platform::Platform;
pub use policies::{PolicyArgument, PolicyError, policies_document};
pub use prefs::{
    ACCEPTED_DATE_PREF, GPU_PROCESS_PREF, PrefValue, Prefs, STARTUP_SCAN_SCOPES_PREF, driver_prefs,
    pref_line,
};
pub use release::{Release, ReleaseLine, check_patched_build, read_release};
pub use report::check_startup_report;
pub use ublock::{
    MAX_POLICY_INDEX, PHISHING_FILTER_LIST, UBLOCK_ID, USER_FILTERS, selected_filter_lists,
    shipped_filter_lists, ublock_assets, ublock_policy_arguments,
};
