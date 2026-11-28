use crate::registry::LiveSuiteSpec;

mod acceptance;
mod capture;
mod find_misses;
mod frame_changes;
mod kept_refs;
mod loopback_only;
mod navigating_settle;
mod observations;
mod quiet_reads;
mod read_refs;
mod repeated_names;
mod slice1_helpers;
mod smoke;
mod titles;
mod wait_text;

pub const ALL: &[&LiveSuiteSpec] = &[
    &smoke::SUITE,
    &titles::SUITE,
    &acceptance::SUITE,
    &acceptance::DISABLED_ADDONS_SUITE,
    &capture::SUITE,
    &find_misses::SUITE,
    &frame_changes::SUITE,
    &kept_refs::SUITE,
    &loopback_only::SUITE,
    &navigating_settle::SUITE,
    &navigating_settle::CACHED_HISTORY_SUITE,
    &observations::SUITE,
    &quiet_reads::SUITE,
    &read_refs::SUITE,
    &repeated_names::SUITE,
    &wait_text::SUITE,
];
