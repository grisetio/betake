use crate::registry::LiveSuiteSpec;

mod acceptance;
mod action_changes;
mod actions;
mod broker_clock;
mod capture;
mod challenges;
mod choices;
mod crafted_addresses;
mod date_input;
mod detection;
mod dialogs_uploads;
mod downloads;
mod find_misses;
mod firefox_addon_lifecycle;
mod firefox_addons;
mod firefox_browser_pages;
mod firefox_driver;
mod firefox_eme;
mod firefox_eme_off;
mod firefox_encoded_stream;
mod firefox_fonts;
mod firefox_input;
mod firefox_login_fill;
mod firefox_network_fingerprint;
mod firefox_outside_requests;
mod firefox_outside_writes;
mod firefox_paste;
mod firefox_phishing_list;
mod firefox_popups;
mod firefox_private;
mod firefox_private_media;
mod firefox_private_openh264;
mod firefox_safe_mode_key;
mod firefox_signals;
mod firefox_typed_navigation;
mod firefox_ublock_startup;
mod firefox_web_serial;
mod firefox_webgpu;
mod firefox_window_fit;
mod firefox_window_focus;
mod frame_changes;
mod frame_navigation_ends;
mod juggler_probe;
mod kept_refs;
mod lab_observation;
mod late_downloads;
mod late_reads;
mod look;
mod loopback_only;
mod machine_identity;
mod modals;
mod native_windows;
mod navigating_settle;
mod observations;
mod page_data;
mod pdf_viewer;
mod pointer;
mod pointer_region;
mod popup_loads;
mod popup_windows;
mod private_pdf_viewer;
mod private_tabs;
mod public_search;
mod quiet_reads;
mod read_refs;
mod real_input;
mod recovery;
mod repeated_names;
mod save;
mod scroll;
mod scroll_cut_off;
mod scroll_wheel_distance;
mod search_fetch;
mod security_warning;
mod sessions;
mod shared_harness;
mod shown_documents;
mod site_records;
mod slice1_helpers;
mod slice2_helpers;
mod slice2_records;
mod slice3_helpers;
mod slice4_helpers;
mod slice5_helpers;
pub mod slice6a_firefox_build;
pub mod slice6a_firefox_launch;
pub mod slice6a_network_fingerprint;
mod smoke;
mod swapped_input;
mod swapped_input_refusals;
mod tab_list;
mod titles;
mod unready_targets;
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
    &challenges::SUITE,
    &challenges::TURNSTILE_SUITE,
    &choices::SUITE,
    &crafted_addresses::SUITE,
    &date_input::SUITE,
    &detection::SUITE,
    &detection::PRIVATE_SUITE,
    &dialogs_uploads::SUITE,
    &downloads::SUITE,
    &find_misses::SUITE,
    &firefox_addon_lifecycle::SUITE,
    &firefox_addons::SUITE,
    &firefox_browser_pages::SUITE,
    &firefox_driver::CHANNEL_SUITE,
    &firefox_driver::EXPERIMENT_REFUSAL_SUITE,
    &firefox_driver::FRESH_TAB_SUITE,
    &firefox_driver::SUPERVISION_SUITE,
    &firefox_eme::SUITE,
    &firefox_eme_off::SUITE,
    &firefox_encoded_stream::MOZILLA_BUILD_SUITE,
    &firefox_encoded_stream::SUITE,
    &firefox_fonts::SUITE,
    &firefox_input::SUITE,
    &firefox_input::WINDOW_SUITE,
    &firefox_input::DRAG_SUITE,
    &firefox_login_fill::SUITE,
    &firefox_network_fingerprint::SUITE,
    &firefox_outside_requests::SUITE,
    &firefox_outside_writes::SUITE,
    &firefox_paste::SUITE,
    &firefox_phishing_list::SUITE,
    &firefox_popups::DRIVER_SUITE,
    &firefox_popups::SESSION_SUITE,
    &firefox_popups::SIZED_SUITE,
    &firefox_private::SUITE,
    &firefox_private_media::SUITE,
    &firefox_private_openh264::SUITE,
    &firefox_safe_mode_key::SUITE,
    &firefox_signals::SUITE,
    &firefox_typed_navigation::SUITE,
    &firefox_ublock_startup::SUITE,
    &firefox_web_serial::SUITE,
    &firefox_webgpu::SUITE,
    &firefox_window_fit::SUITE,
    &firefox_window_focus::SUITE,
    &frame_changes::SUITE,
    &frame_navigation_ends::SUITE,
    &juggler_probe::SUITE,
    &kept_refs::SUITE,
    &lab_observation::SUITE,
    &late_downloads::SUITE,
    &late_downloads::LOST_SUITE,
    &late_reads::SUITE,
    &look::SUITE,
    &loopback_only::SUITE,
    &machine_identity::SUITE,
    &modals::SUITE,
    &native_windows::SUITE,
    &navigating_settle::SUITE,
    &navigating_settle::CACHED_HISTORY_SUITE,
    &observations::SUITE,
    &page_data::SUITE,
    &pdf_viewer::SUITE,
    &pointer::SUITE,
    &pointer_region::SUITE,
    &popup_loads::SUITE,
    &popup_windows::SUITE,
    &private_pdf_viewer::SUITE,
    &private_tabs::SUITE,
    &public_search::SUITE,
    &quiet_reads::SUITE,
    &read_refs::SUITE,
    &real_input::SUITE,
    &recovery::SUITE,
    &repeated_names::SUITE,
    &save::SUITE,
    &scroll::SUITE,
    &scroll_cut_off::SUITE,
    &scroll_wheel_distance::SUITE,
    &search_fetch::SUITE,
    &security_warning::SUITE,
    &sessions::SUITE,
    &shared_harness::REUSE_SUITE,
    &shared_harness::SESSION_END_SUITE,
    &shared_harness::PROBE_SUITE,
    &shared_harness::COOLDOWN_SUITE,
    &shown_documents::SUITE,
    &shown_documents::PRIVATE_SUITE,
    &swapped_input::SUITE,
    &swapped_input_refusals::SUITE,
    &tab_list::SUITE,
    &unready_targets::SUITE,
    &wait_text::SUITE,
    &wheel_points::SUITE,
];
