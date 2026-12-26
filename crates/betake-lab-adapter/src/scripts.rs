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
pub(crate) const BOX: &str = script!("box");
pub(crate) const CAPTURE_CANDIDATES: &str =
    include_str!("../../../fixtures/firefox/scripts/CAPTURE_CANDIDATES_SCRIPT.js");
pub(crate) const CAPTURE_READ: &str =
    include_str!("../../../fixtures/firefox/scripts/CAPTURE_READ_SCRIPT.js");
pub(crate) const CLICKABLES: &str = script!("clickables");
pub(crate) const CONNECTED: &str = script!("connected");
pub(crate) const EMBEDDED_DATA: &str = script!("embedded_data");
pub(crate) const FIELD_CONTEXT: &str =
    include_str!("../../../fixtures/firefox/scripts/FIELD_CONTEXT_SCRIPT.js");
pub(crate) const GUARD_FORM: &str =
    include_str!("../../../fixtures/firefox/scripts/GUARD_FORM_SCRIPT.js");
pub(crate) const FRAME_BOXES: &str = script!("frame_boxes");
pub(crate) const FRAME_ORIGIN: &str = script!("frame_origin");
pub(crate) const GEOMETRY: &str = script!("geometry");
pub(crate) const INERTNESS: &str = script!("inertness");
pub(crate) const INPUT_TYPE: &str = script!("input_type");
pub(crate) const LINK_URL: &str = script!("link_url");
pub(crate) const LIVE: &str = script!("live");
pub(crate) const LOAD_MEDIA: &str = script!("load_media");
pub(crate) const LOOK_SETTLE: &str = script!("look_settle");
pub(crate) const MEDIA: &str = script!("media");
pub(crate) const NEAR_ANIMATIONS: &str = script!("near_animations");
pub(crate) const OBSERVE: &str = script!("observe");
pub(crate) const OTP_BOX: &str =
    include_str!("../../../fixtures/firefox/scripts/OTP_BOX_SCRIPT.js");
pub(crate) const OTP_GROUP: &str =
    include_str!("../../../fixtures/firefox/scripts/OTP_GROUP_SCRIPT.js");
pub(crate) const QUIET: &str = script!("quiet");
pub(crate) const RENDERED_BODY: &str = script!("rendered_body");
pub(crate) const RENDERED_ELEMENT: &str = script!("rendered_element");
pub(crate) const ROW_TEXT: &str = script!("row_text");
pub(crate) const SAME_ELEMENT: &str = script!("same_element");
pub(crate) const SAME_ELEMENTS: &str = script!("same_elements");
pub(crate) const SAVEABLE_MEDIA: &str = script!("saveable_media");
pub(crate) const SCALE: &str = script!("scale");
pub(crate) const SCROLL: &str = script!("scroll");
pub(crate) const SECRET_MATCH: &str =
    include_str!("../../../fixtures/firefox/scripts/SECRET_MATCH_SCRIPT.js");
pub(crate) const SETTLE: &str = script!("settle");
pub(crate) const UNCOVERED: &str = script!("uncovered");
pub(crate) const VALUE: &str = script!("value");
pub(crate) const VIEWPORT: &str = script!("viewport");
pub(crate) const VISIBILITY: &str = script!("visibility");
pub(crate) const CANVAS_PNG: &str = "(element) => {\n  if (!element.isConnected) throw new Error('detached');\n  const canvas = element.localName === 'canvas' ? element : element.querySelector('canvas');\n  if (!canvas) return null;\n  try {\n    return canvas.toDataURL('image/png');\n  } catch (error) {\n    if (error?.name === 'SecurityError') return { tainted: true };\n    throw error;\n  }\n}";
pub(crate) const CHOOSE: &str = "(element) => {\n  if (!element.isConnected) throw new Error('detached');\n  element.click();\n  return true;\n}";

pub(crate) const INPUT_VIEWPORT: &str = "() => betakeLabInput.viewport()";
pub(crate) const INPUT_ACTIONABLE: &str =
    "(element, arg) => betakeLabInput.actionable(element, arg)";
pub(crate) const INPUT_COVERING: &str = "(element, arg) => betakeLabInput.covering(element, arg)";
pub(crate) const INPUT_FRAME_COVERING: &str = "(arg) => betakeLabInput.frameCovering(arg)";
pub(crate) const INPUT_REVEAL: &str = "(element) => betakeLabInput.reveal(element)";
pub(crate) const INPUT_REVEAL_FRAME: &str = "(frame) => betakeLabInput.revealFrame(frame)";
pub(crate) const INPUT_CHOICE: &str = "(element) => betakeLabInput.choice(element)";
pub(crate) const INPUT_CHOICE_TARGETS: &str = "(element) => betakeLabInput.choiceTargets(element)";
pub(crate) const INPUT_CONTROL: &str = "(element) => betakeLabInput.control(element)";
pub(crate) const INPUT_TYPABLE: &str = "(element) => betakeLabInput.typable(element)";
pub(crate) const INPUT_EDITOR_FOCUSED: &str = "(element) => betakeLabInput.editor.focused(element)";
pub(crate) const INPUT_REPLACE_EDITOR: &str =
    "(element, text) => betakeLabInput.editor.replace(element, text)";
pub(crate) const INPUT_EDITOR_CLEARED: &str = "(element) => betakeLabInput.editor.cleared(element)";
pub(crate) const INPUT_FOCUSED_ELEMENT: &str = "() => betakeLabInput.focusedElement()";
pub(crate) const INPUT_TYPING_FOCUS: &str = "(arg) => betakeLabInput.typingFocus(arg)";
pub(crate) const INPUT_SEGMENTS: &str = "(element) => betakeLabInput.segments(element)";
pub(crate) const INPUT_OPTION: &str = "(element, arg) => betakeLabInput.option(element, arg)";
pub(crate) const INPUT_SELECT_OPTION: &str =
    "(element, arg) => betakeLabInput.selectOption(element, arg)";
pub(crate) const INPUT_TAKE_FOCUS: &str =
    "(element, arg) => betakeLabInput.takeFocus(element, arg)";
pub(crate) const INPUT_PAGE_SCROLL_POINT: &str = "(arg) => betakeLabInput.pageScrollPoint(arg)";
pub(crate) const INPUT_PAGE_SCROLL_STATE: &str = "(arg) => betakeLabInput.pageScrollState(arg)";
pub(crate) const INPUT_SCROLL_ROUTE: &str =
    "(element, arg) => betakeLabInput.scrollRoute(element, arg)";
pub(crate) const INPUT_SCROLLER_STATE: &str = "(arg) => betakeLabInput.scrollerState(arg)";
pub(crate) const INPUT_FORGET_SCROLLER: &str = "(arg) => betakeLabInput.forgetScroller(arg)";

const ARIA: &str = include_str!("../../../src/betake/firefox_experiment/aria.js");
const CLICKABLE: &str = include_str!("../../../src/betake/firefox_experiment/clickable.js");
const FOCUS: &str = include_str!("../../../src/betake/firefox_experiment/focus.js");
const EDITOR: &str = include_str!("../../../src/betake/firefox_experiment/editor.js");
const COVER: &str = include_str!("../../../src/betake/firefox_experiment/cover.js");
const PAGE: &str = include_str!("../../../src/betake/firefox_experiment/page.js");
const LAB: &str = include_str!("lab.js");
const INPUT: &str = include_str!("input.js");

const INSTALLED: &str = "  if (typeof globalThis.betakePage === \"object\" && typeof globalThis.betakeLab === \"object\" && typeof globalThis.betakeLabInput === \"object\") {\n    return { installed: true };\n  }";
const CALL_OPENING: &str = "(a, ...owners) => {\n  if (typeof betakePage !== \"object\" || typeof betakeLab !== \"object\" || typeof betakeLabInput !== \"object\") {\n    return { missing: true };\n  }\n  betakeLab.own(a.frames, owners);\n  return betakeLab.sent(betakePage.run((";
const CALL_CLOSING: &str = "), a.receiver, a.arg));\n}";

pub(crate) fn install() -> &'static str {
    static INSTALL: OnceLock<String> = OnceLock::new();
    INSTALL.get_or_init(|| {
        format!(
            "() => {{\n{INSTALLED}\n{ARIA}\n;\n{CLICKABLE}\n;\n{FOCUS}\n;\n{COVER}\n;\n{PAGE}\n;\n{LAB}\n;\n{EDITOR}\n;\n{INPUT}\n  return {{ installed: true }};\n}}"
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
