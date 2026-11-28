use crate::registry::LiveSuiteSpec;

mod acceptance;
mod action_changes;
mod actions;
mod capture;
mod choices;
mod date_input;
mod find_misses;
mod firefox_addon_lifecycle;
mod firefox_addons;
mod firefox_eme;
mod firefox_eme_off;
mod firefox_fonts;
mod firefox_network_fingerprint;
mod firefox_outside_requests;
mod firefox_outside_writes;
mod firefox_phishing_list;
mod firefox_private;
mod firefox_private_media;
mod firefox_private_openh264;
mod firefox_safe_mode_key;
mod firefox_signals;
mod firefox_ublock_startup;
mod firefox_web_serial;
mod firefox_webgpu;
mod frame_changes;
mod juggler_probe;
mod kept_refs;
mod lab_observation;
mod late_reads;
mod loopback_only;
mod machine_identity;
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
mod slice5_helpers;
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
    &firefox_addon_lifecycle::SUITE,
    &firefox_addons::SUITE,
    &firefox_eme::SUITE,
    &firefox_eme_off::SUITE,
    &firefox_fonts::SUITE,
    &firefox_network_fingerprint::SUITE,
    &firefox_outside_requests::SUITE,
    &firefox_outside_writes::SUITE,
    &firefox_phishing_list::SUITE,
    &firefox_private::SUITE,
    &firefox_private_media::SUITE,
    &firefox_private_openh264::SUITE,
    &firefox_safe_mode_key::SUITE,
    &firefox_signals::SUITE,
    &firefox_ublock_startup::SUITE,
    &firefox_web_serial::SUITE,
    &firefox_webgpu::SUITE,
    &frame_changes::SUITE,
    &juggler_probe::SUITE,
    &kept_refs::SUITE,
    &lab_observation::SUITE,
    &late_reads::SUITE,
    &loopback_only::SUITE,
    &machine_identity::SUITE,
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
