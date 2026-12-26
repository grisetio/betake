use betake_protocol::{Integer, JsonString, Object, Value};
use betake_registry::Operation;

use super::{
    Invalid, Rendered, integers, mappings, non_empty, pixel_box, quoted, render_downloads,
    render_modals, visual,
};
use crate::number::{Int, general, two_places};
use crate::python::{
    boolean, equals_text, get, get_or, integer, is_false, is_hashable, is_none, is_true, list,
    mapping, number, optional_string, string, truthy,
};
use crate::streams::{Streams, To};
use crate::text::{Text, text};

const RELEASE_WATCH_SECONDS: f64 = 1.5;
const SCROLL_EDGES: [(&str, &str); 4] = [
    ("up", "top"),
    ("down", "bottom"),
    ("left", "left edge"),
    ("right", "right edge"),
];

fn integer_pair(value: &Value) -> Result<(Int, Int), Invalid> {
    let [first, second] = integers::<2>(value).ok_or(Invalid::Action)?;
    Ok((first, second))
}

fn optional_text(value: &Value) -> Result<Option<&JsonString>, Invalid> {
    optional_string(value).ok_or(Invalid::Action)
}

fn more(result: &Object, key: &str) -> Result<Option<Int>, Invalid> {
    let value = get(result, &format!("more_{key}"));
    if is_none(value) {
        Ok(None)
    } else {
        integer(value).map(Some).ok_or(Invalid::Action)
    }
}

fn render_element_changes(
    result: &Object,
    key: &str,
    marker: &str,
    untold: &str,
    streams: &mut Streams,
) -> Rendered {
    let one = Value::Integer(Integer::from(1_u64));
    for row in mappings(result, key)? {
        let (Some(role), Some(public_ref), Some(name), Some(among)) = (
            string(get(row, "role")),
            optional_string(get(row, "ref")),
            optional_string(get(row, "name")),
            integer(get_or(row, "among", &one)),
        ) else {
            return Err(Invalid::Action);
        };
        let prefix = public_ref
            .and_then(non_empty)
            .map_or_else(Text::new, |public_ref| text!(public_ref, " "));
        let unclear = if among > Int::of(1) {
            text!(" (cannot tell which of ", among, " is ", untold, ")")
        } else {
            Text::new()
        };
        streams.out(&text!(
            marker,
            " ",
            prefix,
            role,
            quoted(name),
            unclear,
            "\n"
        ));
    }
    if let Some(count) = more(result, key)? {
        streams.out(&text!(marker, " ", count, " more ", key, "\n"));
    }
    Ok(())
}

fn scroll_steps(value: &Value) -> Result<String, Invalid> {
    let (dx, dy) = integer_pair(value)?;
    let steps: Vec<String> = [
        (&dy, if dy.is_positive() { "down" } else { "up" }),
        (&dx, if dx.is_positive() { "right" } else { "left" }),
    ]
    .into_iter()
    .filter(|(distance, _)| !distance.is_zero())
    .map(|(distance, direction)| format!("{direction} {} px", distance.abs()))
    .collect();
    Ok(steps.join(" and "))
}

fn scroll_outcome(scroll: &Value, reported: bool) -> Result<Option<Text>, Invalid> {
    let scroll = mapping(scroll).ok_or(Invalid::Action)?;
    let stop = get(scroll, "stop");
    let asked = integer(get(scroll, "asked"));
    let direction = string(get(scroll, "direction"))
        .and_then(|direction| {
            SCROLL_EDGES
                .into_iter()
                .find(|(name, _)| Text::from(direction).is(name))
        })
        .ok_or(Invalid::Action)?;
    let moved = integer(get(scroll, "moved")).ok_or(Invalid::Action)?;
    let (direction, edge) = direction;
    if is_none(stop) {
        return Ok((!reported).then(|| text!("scrolled ", direction, " ", moved, " px")));
    }
    let asked = asked.ok_or(Invalid::Action)?;
    let reason = if equals_text(stop, "unscrollable") {
        "nothing there can scroll".to_owned()
    } else if equals_text(stop, "edge") {
        let reached = if moved.is_zero() {
            "already at"
        } else {
            "reached"
        };
        format!("{reached} the {edge}")
    } else if equals_text(stop, "stalled") {
        if moved.is_zero() {
            "the wheel moved nothing".to_owned()
        } else {
            "it stopped scrolling".to_owned()
        }
    } else {
        return Err(Invalid::Action);
    };
    Ok(Some(if moved.is_zero() {
        text!("did not scroll ", direction, ": ", reason)
    } else {
        text!(
            "scrolled ",
            direction,
            " ",
            moved,
            " of ",
            asked,
            " px: ",
            reason
        )
    }))
}

fn out_of_step_lines(result: &Object, unit: &str) -> Result<Vec<(String, Vec<Text>)>, Invalid> {
    let mut lines: Vec<(String, Vec<Text>)> = Vec::new();
    for row in mappings(result, "out_of_step")? {
        let (Some(moved_ref), Some(times)) = (
            string(get(row, "ref")),
            number(get(row, "times")).and_then(|times| times.to_float()),
        ) else {
            return Err(Invalid::Action);
        };
        let (dx, dy) = integer_pair(get(row, "by"))?;
        let (px, py) = integer_pair(get(row, "pointer"))?;
        let (cx, cy) = integer_pair(get(row, "correct_by"))?;
        let line = format!(
            "moved {},{} {unit}, {} times the pointer's {},{}; drag --by {},{} --hold to make that {},{}",
            dx.signed(),
            dy.signed(),
            two_places(times),
            px.signed(),
            py.signed(),
            cx.signed(),
            cy.signed(),
            px.signed(),
            py.signed(),
        );
        let moved_ref = Text::from(moved_ref);
        match lines.iter_mut().find(|(known, _)| *known == line) {
            Some((_, refs)) => refs.push(moved_ref),
            None => lines.push((line, vec![moved_ref])),
        }
    }
    Ok(lines)
}

fn joined(refs: &[Text]) -> Text {
    let mut line = Text::new();
    for (index, moved_ref) in refs.iter().enumerate() {
        if index > 0 {
            line.push(" ");
        }
        line.push(moved_ref);
    }
    line
}

fn render_geometry_changes(result: &Object, streams: &mut Streams) -> Rendered {
    let scrolled = get(result, "scrolled");
    if !is_none(scrolled) {
        streams.out(&text!("page scrolled ", scroll_steps(scrolled)?, "\n"));
    }
    let areas = mappings(result, "scrolled_within")?;
    for row in &areas {
        let area_ref = string(get(row, "ref")).ok_or(Invalid::Action)?;
        streams.out(&text!(
            "scroll area holding ",
            area_ref,
            " scrolled ",
            scroll_steps(get(row, "by"))?,
            "\n"
        ));
    }
    let scroll = get(result, "scroll");
    if !is_none(scroll)
        && let Some(outcome) = scroll_outcome(scroll, !is_none(scrolled) || !areas.is_empty())?
    {
        streams.out(&text!(outcome, "\n"));
    }
    if !is_none(scrolled)
        || !areas.is_empty()
        || mapping(scroll).is_some_and(|scroll| truthy(get(scroll, "moved")))
    {
        streams.out(&Text::from(
            "points from the previous page image no longer apply\n",
        ));
    }
    let zoom = get(result, "zoom");
    if !is_none(zoom) && number(zoom).is_none() {
        return Err(Invalid::Action);
    }
    let unit = if is_none(zoom) { "px" } else { "image px" };
    let out_of_step = out_of_step_lines(result, unit)?;
    let mut shifts: Vec<((Int, Int), Vec<Text>)> = Vec::new();
    for row in mappings(result, "moved")? {
        let moved_ref = string(get(row, "ref")).ok_or(Invalid::Action)?;
        let by = integer_pair(get(row, "by"))?;
        let onto = get(row, "onto");
        let moved_ref = Text::from(moved_ref);
        if out_of_step
            .iter()
            .any(|(_, refs)| refs.contains(&moved_ref))
        {
            continue;
        }
        if is_none(onto) {
            match shifts.iter_mut().find(|(known, _)| *known == by) {
                Some((_, refs)) => refs.push(moved_ref),
                None => shifts.push((by, vec![moved_ref])),
            }
            continue;
        }
        let (Some(onto), Some(role), Some(name)) = (
            string(onto),
            string(get(row, "role")),
            optional_string(get(row, "name")),
        ) else {
            return Err(Invalid::Action);
        };
        streams.out(&text!(
            moved_ref,
            " ",
            role,
            quoted(name),
            " moved onto ",
            onto,
            "\n"
        ));
    }
    for ((dx, dy), refs) in &shifts {
        streams.out(&text!(
            joined(refs),
            " moved by ",
            dx.signed(),
            ",",
            dy.signed(),
            " ",
            unit,
            "\n"
        ));
    }
    for (line, refs) in &out_of_step {
        streams.out(&text!(joined(refs), " ", line, "\n"));
    }
    if let Some(count) = more(result, "moved")? {
        streams.out(&text!(count, " more moved\n"));
    }
    for row in mappings(result, "resized")? {
        let resized_ref = string(get(row, "ref")).ok_or(Invalid::Action)?;
        let (width, height) = integer_pair(get(row, "from"))?;
        let (new_width, new_height) = integer_pair(get(row, "to"))?;
        streams.out(&text!(
            resized_ref,
            " resized from ",
            width,
            "x",
            height,
            " to ",
            new_width,
            "x",
            new_height,
            " ",
            unit,
            "\n"
        ));
    }
    if let Some(count) = more(result, "resized")? {
        streams.out(&text!(count, " more resized\n"));
    }
    Ok(())
}

fn render_open_dialog(result: &Object, streams: &mut Streams) -> Rendered {
    let dialog = get(result, "dialog");
    if is_none(dialog) {
        return Ok(());
    }
    let dialog = mapping(dialog).ok_or(Invalid::Action)?;
    let (Some(kind), Some(message), Some(default)) = (
        string(get(dialog, "kind")),
        string(get(dialog, "message")),
        optional_string(get(dialog, "default")),
    ) else {
        return Err(Invalid::Action);
    };
    let shown_default = default.map_or_else(Text::new, |default| {
        text!(" default", quoted(Some(default)))
    });
    streams.out(&text!(
        "dialog open: ",
        kind,
        quoted(Some(message)),
        shown_default,
        "\n"
    ));
    let accept = Operation::DialogAccept.command();
    let accept_usage = if default.is_some() {
        accept.syntax()
    } else {
        format!("betake {}", accept.path.join(" "))
    };
    streams.out(&text!(
        "answer with ",
        accept_usage,
        " or ",
        Operation::DialogDismiss.command().syntax(),
        "; wait --download leaves it open but other browser commands dismiss it\n"
    ));
    Ok(())
}

fn render_file_chooser(result: &Object, streams: &mut Streams) -> Rendered {
    let file_chooser = get(result, "file_chooser");
    if is_none(file_chooser) {
        return Ok(());
    }
    if !equals_text(file_chooser, "unanswered") {
        return Err(Invalid::Action);
    }
    streams.out(&text!(
        "file chooser opened with nothing chosen; give the control that opened it a file with ",
        Operation::PageUpload.command().syntax(),
        "\n"
    ));
    Ok(())
}

fn render_outside_requests(result: &Object, streams: &mut Streams) -> Rendered {
    for request in mappings(result, "external_apps")? {
        let scheme = string(get(request, "scheme"))
            .filter(|_| is_false(get(request, "opened")))
            .ok_or(Invalid::Action)?;
        streams.out(&text!(
            "the page asked another application to open a ",
            scheme,
            ": link; betake did not open it\n"
        ));
    }
    let printed = get(result, "print");
    if is_none(printed) {
        return Ok(());
    }
    if !equals_text(printed, "cancelled") {
        return Err(Invalid::Action);
    }
    streams.out(&Text::from(
        "the page asked to print; betake closed the print preview without printing\n",
    ));
    Ok(())
}

fn optional_flag(value: &Value) -> Result<Option<bool>, Invalid> {
    if is_none(value) {
        Ok(None)
    } else {
        boolean(value).map(Some).ok_or(Invalid::Action)
    }
}

fn render_matched(result: &Object, streams: &mut Streams) -> Rendered {
    let matched = get(result, "matched");
    if is_none(matched) {
        return Ok(());
    }
    let matched = mapping(matched).ok_or(Invalid::Action)?;
    let (Some(public_ref), Some(role), Some(name)) = (
        string(get(matched, "ref")),
        string(get(matched, "role")),
        optional_string(get(matched, "name")),
    ) else {
        return Err(Invalid::Action);
    };
    streams.out(&text!(
        "matched ",
        public_ref,
        " ",
        role,
        quoted(name),
        "\n"
    ));
    Ok(())
}

pub(super) fn render(result: &Object, streams: &mut Streams) -> Rendered {
    let changed = boolean(get(result, "changed")).ok_or(Invalid::Action)?;
    render_modals(result, To::Out, streams)?;
    render_matched(result, streams)?;
    if let Some(value) = optional_text(get(result, "value"))? {
        streams.out(&text!("value: ", value, "\n"));
    }
    let typed_into = optional_text(get(result, "typed_into"))?;
    if is_true(get(result, "typed_into_replacement")) {
        streams.out(&match typed_into {
            None => Text::from(
                "typed into the field the page gave focus to in place of the ref; it has no ref, run look to find it\n",
            ),
            Some(typed_into) => text!(
                "typed into ",
                typed_into,
                ", the field the page gave focus to in place of the ref\n"
            ),
        });
    }
    let no_effect = is_true(get(result, "no_effect"));
    if no_effect {
        streams.out(&Text::from("the gesture had no effect: nothing moved\n"));
    }
    if let Some(partly) = optional_text(get(result, "partly_in_view"))? {
        streams.out(&text!(
            "it started on ",
            partly,
            ", which is only partly in view; drag ",
            partly,
            " to scroll it into view first\n"
        ));
    }
    let navigated = get(result, "navigated");
    if !is_none(navigated) {
        let navigated = mapping(navigated).ok_or(Invalid::Action)?;
        let (Some(url), Some(title)) = (
            string(get(navigated, "url")),
            string(get(navigated, "title")),
        ) else {
            return Err(Invalid::Action);
        };
        streams.out(&text!("navigated: ", url, quoted(non_empty(title)), "\n"));
    }
    let loading = get(result, "loading");
    if !is_none(loading) {
        let url = mapping(loading)
            .and_then(|loading| string(get(loading, "url")))
            .ok_or(Invalid::Action)?;
        streams.out(&text!(
            "loading: ",
            url,
            " (the page has not answered yet)\n"
        ));
    }
    for dialog in mappings(result, "dialogs")? {
        let (Some(kind), Some(message)) =
            (string(get(dialog, "kind")), string(get(dialog, "message")))
        else {
            return Err(Invalid::Action);
        };
        streams.out(&text!(
            "dialog: ",
            kind,
            quoted(Some(message)),
            " (dismissed)\n"
        ));
    }
    render_open_dialog(result, streams)?;
    render_file_chooser(result, streams)?;
    render_outside_requests(result, streams)?;
    render_downloads(result, streams)?;
    for tab in mappings(result, "new_tabs")? {
        let (Some(tab_id), Some(url), Some(title)) = (
            string(get(tab, "tab_id")),
            string(get(tab, "url")),
            string(get(tab, "title")),
        ) else {
            return Err(Invalid::Action);
        };
        streams.out(&text!(
            "new tab: ",
            tab_id,
            " ",
            url,
            quoted(non_empty(title)),
            "\n"
        ));
    }
    render_geometry_changes(result, streams)?;
    render_element_changes(result, "appeared", "+", "new", streams)?;
    render_element_changes(result, "disappeared", "-", "gone", streams)?;
    for row in mappings(result, "replaced")? {
        let (Some(frame), Some(count)) =
            (integer(get(row, "frame")), integer(get(row, "controls")))
        else {
            return Err(Invalid::Action);
        };
        let replacement = if count.equals(1) {
            Text::from("1 control with a new one of the same name")
        } else {
            text!(count, " controls with new ones of the same names")
        };
        streams.out(&text!("frame ", frame, " replaced ", replacement, "\n"));
    }
    let unobserved_near = optional_text(get(result, "unobserved_near"))?;
    if let Some(near) = unobserved_near {
        streams.out(&text!(
            "cannot tell what appeared over or beside ",
            near,
            "; look to see it\n"
        ));
    }
    let drawn = get(result, "drawn_at_point");
    let redrawn = get(result, "redrawn_on_release");
    if is_false(get(result, "observed")) {
        streams.out(&Text::from("page changes not observed\n"));
    } else if !changed
        && !no_effect
        && unobserved_near.is_none()
        && !is_true(drawn)
        && !is_true(redrawn)
    {
        streams.out(&Text::from("no interactive changes\n"));
    }
    if let Some(drawn) = optional_flag(drawn)? {
        streams.out(&Text::from(if drawn {
            "the page's pixels around the point changed\n"
        } else {
            "the page's pixels around the point did not change\n"
        }));
    }
    let measured = get(result, "measured");
    if !is_none(measured) {
        let measured = mapping(measured).ok_or(Invalid::Action)?;
        let [x, y, width, height] = pixel_box(get(measured, "box"))?;
        streams.out(&text!(
            "in pixels of the latest look, box at ",
            x,
            ",",
            y,
            " size ",
            width,
            "x",
            height,
            " ",
            visual::change_text(measured)?,
            "\n"
        ));
    }
    if let Some(redrawn) = optional_flag(redrawn)? {
        streams.out(&if redrawn {
            Text::from("let go; the page's pixels changed, so look to see what the drop did\n")
        } else {
            text!(
                "let go; the page's pixels did not change in the ",
                general(RELEASE_WATCH_SECONDS),
                " s after\n"
            )
        });
    }
    let released = get(result, "released_out_of_step");
    if !is_none(released) {
        let refs: Vec<Text> = list(released)
            .and_then(|refs| {
                refs.iter()
                    .map(|item| string(item).map(Text::from))
                    .collect()
            })
            .ok_or(Invalid::Action)?;
        streams.out(&text!(
            "let go with no look or correction since ",
            joined(&refs),
            " moved out of step with the pointer\n"
        ));
    }
    if is_true(get(result, "nudged")) {
        streams.out(&Text::from(
            "part of the offset was under one page pixel, the smallest step the pointer makes, so that part moved one page pixel\n",
        ));
    }
    if is_true(get(result, "holding")) {
        streams.out(&Text::from(
            "the button is still down; look, then drag --to X,Y or --by DX,DY to move on, or drag --release to let go\n",
        ));
    }
    debug_assert!(is_hashable(drawn) || !is_true(drawn));
    Ok(())
}
