use crate::registry::LiveSuiteSpec;

mod acceptance;
mod capture;
mod find_misses;
mod frame_changes;
mod kept_refs;
mod late_reads;
mod loopback_only;
mod navigating_settle;
mod observations;
mod page_data;
mod quiet_reads;
mod read_refs;
mod repeated_names;
mod shown_documents;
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
    &late_reads::SUITE,
    &loopback_only::SUITE,
    &navigating_settle::SUITE,
    &navigating_settle::CACHED_HISTORY_SUITE,
    &observations::SUITE,
    &page_data::SUITE,
    &quiet_reads::SUITE,
    &read_refs::SUITE,
    &repeated_names::SUITE,
    &shown_documents::SUITE,
    &shown_documents::PRIVATE_SUITE,
    &wait_text::SUITE,
];
