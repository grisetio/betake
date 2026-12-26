use std::time::Duration;

pub(crate) const ARIA_ROLES: &[&str] = &[
    "alert",
    "alertdialog",
    "application",
    "article",
    "banner",
    "blockquote",
    "button",
    "caption",
    "cell",
    "checkbox",
    "code",
    "columnheader",
    "combobox",
    "complementary",
    "contentinfo",
    "definition",
    "deletion",
    "dialog",
    "directory",
    "document",
    "emphasis",
    "feed",
    "figure",
    "form",
    "generic",
    "grid",
    "gridcell",
    "group",
    "heading",
    "img",
    "insertion",
    "link",
    "list",
    "listbox",
    "listitem",
    "log",
    "main",
    "mark",
    "marquee",
    "math",
    "menu",
    "menubar",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "meter",
    "navigation",
    "none",
    "note",
    "option",
    "paragraph",
    "presentation",
    "progressbar",
    "radio",
    "radiogroup",
    "region",
    "row",
    "rowgroup",
    "rowheader",
    "scrollbar",
    "search",
    "searchbox",
    "separator",
    "slider",
    "spinbutton",
    "status",
    "strong",
    "subscript",
    "superscript",
    "switch",
    "tab",
    "table",
    "tablist",
    "tabpanel",
    "term",
    "textbox",
    "time",
    "timer",
    "toolbar",
    "tooltip",
    "tree",
    "treegrid",
    "treeitem",
    "video",
];
pub(crate) const DIALOG_ROLES: &[&str] = &["alertdialog", "dialog"];
pub(crate) const INTERACTIVE_ROLES: &[&str] = &[
    "button",
    "checkbox",
    "combobox",
    "link",
    "listbox",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "option",
    "radio",
    "scrollbar",
    "searchbox",
    "slider",
    "spinbutton",
    "switch",
    "tab",
    "textbox",
    "treeitem",
];
pub(crate) const LABEL_CONTROL_ROLES: &[&str] = &[
    "button",
    "checkbox",
    "combobox",
    "listbox",
    "meter",
    "progressbar",
    "radio",
    "searchbox",
    "slider",
    "spinbutton",
    "status",
    "switch",
    "textbox",
];
pub(crate) const NAMED_REF_ROLES: &[&str] = &[
    "article",
    "cell",
    "figure",
    "heading",
    "img",
    "listitem",
    "navigation",
    "region",
    "video",
];
pub(crate) const VALUE_CARRYING_ROLES: &[&str] = &[
    "combobox",
    "listbox",
    "searchbox",
    "slider",
    "spinbutton",
    "textbox",
];

pub(crate) const CLICKABLE_SCAN_BUDGET: u64 = 20000;
pub(crate) const DATA_EMBEDDED_MAX_SCRIPTS: i64 = 64;
pub(crate) const DATA_META_MAX_TAGS: i64 = 256;
pub(crate) const FRAME_READY_MS: u64 = 1000;
pub(crate) const MEDIA_WAIT_MS: u64 = 2000;
pub(crate) const PAGE_DATA_WAIT_MS: u64 = 1000;
pub(crate) const INERT_SCAN_LIMIT: i64 = 5000;
pub(crate) const LOOK_CLICKABLE_LIMIT: usize = 60;
pub(crate) const LOOK_FRAME_LIMIT: usize = 16;
pub(crate) const LOOK_QUIET_MS: u64 = 120;
pub(crate) const LOOK_SETTLE_MS: u64 = 1500;
pub(crate) const MIN_MARK_SIDE: f64 = 4.0;
pub(crate) const REPLACEMENT_POLL_MS: u64 = 20;
pub(crate) const ROW_TEXT_SCAN_CHARS: i64 = 120;
pub(crate) const SETTLE_REQUEST_HOLD_MS: u64 = 1500;
pub(crate) const WAIT_POLL_MS: u64 = 100;

pub(crate) const FRAME_READY: Duration = Duration::from_millis(FRAME_READY_MS);
pub(crate) const REPLACEMENT_POLL: Duration = Duration::from_millis(REPLACEMENT_POLL_MS);
pub(crate) const SETTLE_REQUEST_HOLD: Duration = Duration::from_millis(SETTLE_REQUEST_HOLD_MS);
pub(crate) const WAIT_POLL: Duration = Duration::from_millis(WAIT_POLL_MS);
pub(crate) const MEDIA_WAIT: Duration = Duration::from_millis(MEDIA_WAIT_MS);
pub(crate) const PAGE_DATA_WAIT: Duration = Duration::from_millis(PAGE_DATA_WAIT_MS);

pub(crate) fn is_interactive(role: &str) -> bool {
    INTERACTIVE_ROLES.contains(&role)
}

pub(crate) fn target_required(role: &str, name: Option<&str>, interactive: bool) -> bool {
    interactive
        || DIALOG_ROLES.contains(&role)
        || (name.is_some() && NAMED_REF_ROLES.contains(&role))
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::{Value, json};

    use super::*;

    pub(crate) fn python() -> Value {
        serde_json::from_str(include_str!("../../../fixtures/lab-adapter/values.json")).unwrap()
    }

    #[test]
    fn the_role_sets_and_limits_are_the_python_driver_s() {
        let python = python();
        for (name, ours) in [
            ("aria_roles", json!(ARIA_ROLES)),
            ("clickable_scan_budget", json!(CLICKABLE_SCAN_BUDGET)),
            ("dialog_roles", json!(DIALOG_ROLES)),
            ("interactive_roles", json!(INTERACTIVE_ROLES)),
            ("label_control_roles", json!(LABEL_CONTROL_ROLES)),
            ("look_clickable_limit", json!(LOOK_CLICKABLE_LIMIT)),
            ("look_frame_limit", json!(LOOK_FRAME_LIMIT)),
            ("look_quiet_ms", json!(LOOK_QUIET_MS)),
            ("look_settle_ms", json!(LOOK_SETTLE_MS)),
            ("min_mark_side", json!(MIN_MARK_SIDE)),
            ("named_ref_roles", json!(NAMED_REF_ROLES)),
            ("value_carrying_roles", json!(VALUE_CARRYING_ROLES)),
            (
                "data_embedded_max_scripts",
                json!(DATA_EMBEDDED_MAX_SCRIPTS),
            ),
            ("data_meta_max_tags", json!(DATA_META_MAX_TAGS)),
            ("frame_ready_ms", json!(FRAME_READY_MS)),
            ("media_wait_ms", json!(MEDIA_WAIT_MS)),
            ("page_data_wait_ms", json!(PAGE_DATA_WAIT_MS)),
            ("inert_scan_limit", json!(INERT_SCAN_LIMIT)),
            ("replacement_poll_ms", json!(REPLACEMENT_POLL_MS)),
            ("row_text_scan_chars", json!(ROW_TEXT_SCAN_CHARS)),
            ("settle_request_hold_ms", json!(SETTLE_REQUEST_HOLD_MS)),
            ("wait_poll_ms", json!(WAIT_POLL_MS)),
        ] {
            assert_eq!(python[name], ours, "{name}");
        }
    }

    #[test]
    fn a_named_video_needs_a_target_and_a_named_generic_does_not() {
        assert!(target_required(
            "video",
            Some("Harbor Atlas trailer"),
            false
        ));
        assert!(!target_required("video", None, false));
        assert!(!target_required(
            "generic",
            Some("Harbor Atlas trailer"),
            false
        ));
    }
}
