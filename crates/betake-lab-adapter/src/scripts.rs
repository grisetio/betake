use std::sync::OnceLock;

macro_rules! script {
    ($name:literal) => {
        include_str!(concat!(
            "../../../fixtures/lab-adapter/scripts/",
            $name,
            ".js"
        ))
    };
}

pub(crate) const ATTRIBUTE: &str = script!("attribute");
pub(crate) const BEHIND_DIALOG: &str = script!("behind_dialog");
pub(crate) const CONNECTED: &str = script!("connected");
pub(crate) const FRAME_ORIGIN: &str = script!("frame_origin");
pub(crate) const GEOMETRY: &str = script!("geometry");
pub(crate) const INERTNESS: &str = script!("inertness");
pub(crate) const INPUT_TYPE: &str = script!("input_type");
pub(crate) const LINK_URL: &str = script!("link_url");
pub(crate) const LIVE: &str = script!("live");
pub(crate) const NEAR_ANIMATIONS: &str = script!("near_animations");
pub(crate) const OBSERVE: &str = script!("observe");
pub(crate) const RENDERED_BODY: &str = script!("rendered_body");
pub(crate) const RENDERED_ELEMENT: &str = script!("rendered_element");
pub(crate) const ROW_TEXT: &str = script!("row_text");
pub(crate) const SAME_ELEMENTS: &str = script!("same_elements");
pub(crate) const SETTLE: &str = script!("settle");
pub(crate) const VALUE: &str = script!("value");
pub(crate) const VISIBILITY: &str = script!("visibility");

const ARIA: &str = include_str!("../../../src/betake/firefox_experiment/aria.js");
const PAGE: &str = include_str!("../../../src/betake/firefox_experiment/page.js");
const LAB: &str = include_str!("lab.js");

const INSTALLED: &str = "  if (typeof globalThis.betakePage === \"object\" && typeof globalThis.betakeLab === \"object\") {\n    return { installed: true };\n  }";
const CALL_OPENING: &str = "(a, ...owners) => {\n  if (typeof betakePage !== \"object\" || typeof betakeLab !== \"object\") {\n    return { missing: true };\n  }\n  betakeLab.own(a.frames, owners);\n  return betakeLab.sent(betakePage.run((";
const CALL_CLOSING: &str = "), a.receiver, a.arg));\n}";

pub(crate) fn install() -> &'static str {
    static INSTALL: OnceLock<String> = OnceLock::new();
    INSTALL.get_or_init(|| {
        format!(
            "() => {{\n{INSTALLED}\n{ARIA}\n;\n{PAGE}\n;\n{LAB}\n  return {{ installed: true }};\n}}"
        )
    })
}

pub(crate) fn call(source: &str) -> String {
    format!("{CALL_OPENING}{source}{CALL_CLOSING}")
}

pub(crate) fn called(function: &str) -> Option<&str> {
    function
        .strip_prefix(CALL_OPENING)?
        .strip_suffix(CALL_CLOSING)
}
