use betake_firefox::plan::Point;

pub(super) const INVALID_CHECK_DETAIL: &str =
    "check and uncheck require a checkbox or radio button";
pub(super) const INVALID_SELECT_DETAIL: &str = "select requires a native <select> element; for a control the page draws itself, betake click @REF opens it and betake click chooses the option it lists";
pub(super) const UNCHANGED_CHOICE_DETAIL: &str = "the choice did not change";
pub(super) const MISSING_OPTION_DETAIL: &str =
    "the select has no enabled option with this value or label";
pub(super) const RESET_CHOICE_DETAIL: &str = "the option was chosen, but the page then set the select to another one; read the page before choosing again, because it may have acted on the choice";
pub(super) const DROPDOWN_UNOPENED_DETAIL: &str = "the page kept the select's dropdown from opening, so nothing was chosen; betake look shows what the page drew instead";
pub(super) const DROPDOWN_RESTLESS_DETAIL: &str = "the page kept redrawing the select while its dropdown was open, so nothing was chosen; wait for the page to settle, then select again";
pub(super) const UNTYPABLE_TARGET_DETAIL: &str =
    "type and fill need a text field, text area, editable element, or date or time input";
pub(super) const FOCUS_MISSED_DETAIL: &str = "the click did not focus the field, so no keys were sent; run look again and click the field itself";
pub(super) const FOCUS_KEPT_DETAIL: &str = "the click left focus on a field that already had it, so no keys were sent; run look again and act on the focused field";
pub(super) const POINT_OUTSIDE_DETAIL: &str = "the point is outside the ref";
pub(super) const OUTSIDE_VIEW_DETAIL: &str = "the click point is outside the viewport even with the ref scrolled into view; choose a point in the part of the ref that fits on screen";
pub(super) const SCROLLED_SINCE_LOOK_DETAIL: &str = "the page scrolled since look; run look again";
pub(super) const OUTSIDE_LOOK_DETAIL: &str = "the point is outside the look image";
pub(super) const NOTHING_HELD_DETAIL: &str = "no drag holds the button; drag --hold starts one";
pub(super) const LEAVES_VIEW_DETAIL: &str = "the drag would leave the viewport";
pub(super) const CROWDED_LABEL_DETAIL: &str = "the control's label is covered by links or other controls inside it, so pressing the label would press one of them instead";
pub(super) const COVERED_REF_DETAIL: &str = "the ref is covered by another element";
pub(super) const UNREADY_GUIDANCE: &str = "it may still become ready: wait for the page to change, for example with betake wait --text TEXT, or with betake wait @REF while it is hidden, then try again";
pub(super) const UNROUTED_SCROLL_DETAIL: &str =
    "the wheel reaches no visible point of the ref's scroll area";
pub(super) const UNROUTED_PAGE_SCROLL_DETAIL: &str =
    "no visible point of the page takes the wheel; scroll a ref instead";
pub(super) const FIXED_OUT_OF_VIEW_DETAIL: &str =
    "the ref is fixed outside the viewport, so no scroll can bring it into view";
pub(super) const UNREVEALABLE_DETAIL: &str = "the element cannot be scrolled into view";
pub(super) const DRAG_ENDS_DETAIL: &str = "a drag needs a destination ref or an offset";
pub(super) const LAYOUT_DETAIL: &str =
    "the browser did not lay out the input's date and time fields";
pub(super) const RUNTIME_ERROR: &str = "RuntimeError";

pub(super) fn unready_detail(state: &str) -> Option<&'static str> {
    match state {
        "visible" => Some("the ref is hidden"),
        "enabled" => Some("the ref is disabled"),
        "editable" => Some("the ref is read-only"),
        "stable" => Some("the ref is still moving"),
        _ => None,
    }
}

pub(super) fn unready_target(reason: &str) -> String {
    format!("{reason}; {UNREADY_GUIDANCE}")
}

pub(super) fn refused_input(thrown: &str) -> String {
    format!("the page refused the input: {thrown}")
}

fn scroll_steps(before: Point, after: Point) -> String {
    let dx = (after.x - before.x).round_ties_even();
    let dy = (after.y - before.y).round_ties_even();
    let steps: Vec<String> = [
        (dy, if dy > 0.0 { "down" } else { "up" }),
        (dx, if dx > 0.0 { "right" } else { "left" }),
    ]
    .into_iter()
    .filter(|(distance, _)| *distance != 0.0)
    .map(|(distance, direction)| format!("{direction} {} px", distance.abs()))
    .collect();
    steps.join(" and ")
}

pub(super) fn drop_outside_after_scroll(before: Point, after: Point) -> String {
    let steps = scroll_steps(before, after);
    if steps.is_empty() {
        return "the drop point is outside the viewport; scroll so both ends are visible"
            .to_owned();
    }
    format!(
        "the drop point is outside the viewport after the page scrolled {steps} to bring the ref into view; points from the previous page image no longer apply; run look again and scroll so both ends are visible"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_outside_names_the_scroll_that_moved_the_page() {
        assert_eq!(
            drop_outside_after_scroll(Point::new(0.0, 0.0), Point::new(0.4, 0.0)),
            "the drop point is outside the viewport; scroll so both ends are visible"
        );
        assert_eq!(
            drop_outside_after_scroll(Point::new(10.0, 300.0), Point::new(0.0, 0.0)),
            "the drop point is outside the viewport after the page scrolled up 300 px and left 10 px to bring the ref into view; points from the previous page image no longer apply; run look again and scroll so both ends are visible"
        );
        assert_eq!(unready_detail("enabled"), Some("the ref is disabled"));
        assert_eq!(unready_detail("uncovered"), None);
    }
}
