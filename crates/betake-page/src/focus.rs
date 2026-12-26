use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusReach {
    Control,
    ControlOrEnclosing,
}

impl FocusReach {
    #[must_use]
    pub const fn around(self) -> bool {
        match self {
            Self::Control => false,
            Self::ControlOrEnclosing => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FocusBlock {
    #[error(
        "the control is disabled, so it takes no keyboard focus; it works once the page enables it"
    )]
    Disabled,
    #[error(
        "the control is not displayed, so it takes no keyboard focus; act on the visible part the page draws for it: betake snapshot -i lists what works now"
    )]
    Hidden,
    #[error(
        "an open dialog keeps the keyboard focus from everything behind it; act in the dialog or close it first: betake snapshot -i lists its controls"
    )]
    Dialog,
    #[error(
        "the page made this part inert, so it takes no keys and no mouse; betake snapshot -i lists what works now"
    )]
    Inert,
    #[error(
        "the page moved the keyboard focus from the control to its {by}, so no keys were sent; betake press KEY without a ref sends keys to that {by}"
    )]
    Taken { by: String },
    #[error(
        "the element takes no keyboard focus; betake click @REF presses it, and betake press KEY without a ref sends the key to the page"
    )]
    Unfocusable,
    #[error(
        "the browser gives the control no keyboard focus, and pressing it needs that focus; betake look shows what the page offers in its place"
    )]
    Unpressable,
}

impl FocusBlock {
    #[must_use]
    pub fn named(kind: &str, by: Option<&str>, reach: FocusReach) -> Option<Self> {
        match kind {
            "disabled" => Some(Self::Disabled),
            "hidden" => Some(Self::Hidden),
            "dialog" => Some(Self::Dialog),
            "inert" => Some(Self::Inert),
            "taken" => by.map(|by| Self::Taken { by: by.to_owned() }),
            "unfocusable" => Some(match reach {
                FocusReach::Control => Self::Unpressable,
                FocusReach::ControlOrEnclosing => Self::Unfocusable,
            }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCRIPT: &str = include_str!("../../../src/betake/firefox_experiment/focus.js");

    fn reported() -> Vec<&'static str> {
        SCRIPT
            .split("blocked: \"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .collect()
    }

    #[test]
    fn every_block_the_page_script_reports_has_a_message() {
        let kinds = reported();
        assert_eq!(kinds.len(), 6, "{kinds:?}");
        for reach in [FocusReach::Control, FocusReach::ControlOrEnclosing] {
            for kind in &kinds {
                let block = FocusBlock::named(kind, Some("button"), reach).unwrap();
                assert!(block.to_string().contains("; "), "{block}");
            }
            assert_eq!(FocusBlock::named("moved", Some("button"), reach), None);
            assert_eq!(FocusBlock::named("taken", None, reach), None);
        }
    }

    #[test]
    fn a_control_whose_click_needs_the_focus_is_never_sent_to_a_click() {
        for kind in reported() {
            let block = FocusBlock::named(kind, Some("button"), FocusReach::Control).unwrap();
            assert!(!block.to_string().contains("click"), "{block}");
        }
    }
}
