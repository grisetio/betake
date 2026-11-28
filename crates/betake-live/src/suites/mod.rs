use crate::registry::LiveSuiteSpec;

mod acceptance;
mod action_changes;
mod actions;
mod capture;
mod choices;
mod date_input;
mod find_misses;
mod firefox_network_fingerprint;
mod frame_changes;
mod kept_refs;
mod late_reads;
mod loopback_only;
mod modals;
mod navigating_settle;
mod observations;
mod page_data;
mod pointer;
mod pointer_region;
mod quiet_reads;
mod read_refs;
mod real_input;
mod recovery;
mod repeated_names;
mod scroll;
mod scroll_cut_off;
mod scroll_wheel_distance;
mod shown_documents;
mod slice1_helpers;
mod slice2_helpers;
mod slice2_records;
pub mod slice6a_firefox_build;
pub mod slice6a_firefox_launch;
pub mod slice6a_network_fingerprint;
mod smoke;
mod swapped_input;
mod swapped_input_refusals;
mod titles;
mod wait_text;
mod wheel_points;

pub const ALL: &[&LiveSuiteSpec] = &[
    &smoke::SUITE,
    &titles::SUITE,
    &acceptance::SUITE,
    &acceptance::DISABLED_ADDONS_SUITE,
    &action_changes::SUITE,
    &actions::SUITE,
    &capture::SUITE,
    &choices::SUITE,
    &date_input::SUITE,
    &find_misses::SUITE,
    &firefox_network_fingerprint::SUITE,
    &frame_changes::SUITE,
    &kept_refs::SUITE,
    &late_reads::SUITE,
    &loopback_only::SUITE,
    &modals::SUITE,
    &navigating_settle::SUITE,
    &navigating_settle::CACHED_HISTORY_SUITE,
    &observations::SUITE,
    &page_data::SUITE,
    &pointer::SUITE,
    &pointer_region::SUITE,
    &quiet_reads::SUITE,
    &read_refs::SUITE,
    &real_input::SUITE,
    &recovery::SUITE,
    &repeated_names::SUITE,
    &scroll::SUITE,
    &scroll_cut_off::SUITE,
    &scroll_wheel_distance::SUITE,
    &shown_documents::SUITE,
    &shown_documents::PRIVATE_SUITE,
    &swapped_input::SUITE,
    &swapped_input_refusals::SUITE,
    &wait_text::SUITE,
    &wheel_points::SUITE,
];
