use betake_protocol::{JsonString, Object, Value};
use betake_registry::Operation;

use super::{
    Invalid, Rendered, integers, json_text, line_terminated, mappings, non_empty, page_text_notice,
    quoted, render_downloads, render_modals,
};
use crate::command::ParsedCommand;
use crate::number::Int;
use crate::python::{
    boolean, get, get_or, has, integer, integer_or_bool, is_none, is_true, list, mapping,
    optional_string, str_of, string,
};
use crate::streams::{Streams, To};
use crate::text::{Text, text};

pub(super) fn render_search_results(result: &Object, streams: &mut Streams) -> Rendered {
    let skipped = mappings(result, "skipped")?;
    let results = mappings(result, "results")?;
    let engine = string(get(result, "engine")).ok_or(Invalid::Search)?;
    let mut note = Text::new();
    for (index, item) in skipped.iter().enumerate() {
        let (Some(name), Some(reason)) = (string(get(item, "engine")), string(get(item, "reason")))
        else {
            return Err(Invalid::Search);
        };
        note.push(if index == 0 { " (skipped: " } else { ", " });
        note.push(text!(name, " ", reason));
    }
    if !note.is_empty() {
        note.push(")");
    }
    streams.out(&text!("engine: ", engine, note, "\n"));
    if results.is_empty() {
        streams.out(&Text::from("no results\n"));
        if let Some(next) = result.get("next") {
            let next = string(next).ok_or(Invalid::Search)?;
            streams.out(&text!("next: ", next, "\n"));
        }
    }
    for (index, item) in results.iter().enumerate() {
        let (Some(title), Some(url), Some(snippet)) = (
            string(get(item, "title")),
            string(get(item, "url")),
            string(get(item, "snippet")),
        ) else {
            return Err(Invalid::Search);
        };
        streams.out(&text!(index + 1, ". ", title, "\n   ", url, "\n"));
        if !snippet.is_empty() {
            streams.out(&text!("   ", snippet, "\n"));
        }
    }
    Ok(())
}

fn optional_integer(value: &Value) -> Result<Option<Int>, Invalid> {
    if is_none(value) {
        Ok(None)
    } else {
        integer(value).map(Some).ok_or(Invalid::Fetch)
    }
}

fn render_page_line(
    page: &Object,
    url: &JsonString,
    notes: Vec<Text>,
    streams: &mut Streams,
) -> Rendered {
    let (Some(final_url), Some(title)) =
        (string(get(page, "final_url")), string(get(page, "title")))
    else {
        return Err(Invalid::Fetch);
    };
    let age = optional_integer(get(page, "loaded_seconds_ago"))?
        .map(|seconds| text!("loaded ", seconds, " s ago"));
    let mut summary = Text::new();
    for (index, note) in age.into_iter().chain(notes).enumerate() {
        summary.push(if index == 0 { " (" } else { "; " });
        summary.push(note);
    }
    if !summary.is_empty() {
        summary.push(")");
    }
    let redirect = if final_url == url {
        Text::new()
    } else {
        text!(" => ", final_url)
    };
    streams.out(&text!(
        "== ",
        url,
        redirect,
        quoted(non_empty(title)),
        summary,
        "\n"
    ));
    Ok(())
}

fn render_missed_page(page: &Object, url: &JsonString, streams: &mut Streams) -> Rendered {
    let total_shown = get(page, "total_bytes");
    if integer_or_bool(total_shown).is_none() {
        return Err(Invalid::Fetch);
    }
    let notes = vec![
        Text::from("no line matches"),
        text!("the page has ", str_of(total_shown), " bytes"),
    ];
    render_page_line(page, url, notes, streams)?;
    if has(page, "headings") {
        let (Some(headings), Some(total)) = (
            list(get(page, "headings")),
            integer(get(page, "total_headings")),
        ) else {
            return Err(Invalid::Fetch);
        };
        let listed = headings.len();
        let whole = i64::try_from(listed).is_ok_and(|listed| total.equals(listed));
        streams.out(&if whole {
            Text::from("headings:\n")
        } else {
            text!("top ", listed, " of ", total, " headings:\n")
        });
        for heading in headings {
            let heading = string(heading).ok_or(Invalid::Fetch)?;
            streams.out(&text!(heading, "\n"));
        }
    }
    if let Some(notice) = page_text_notice(page)? {
        streams.out(&text!(notice, "\n"));
    }
    if has(page, "continue") {
        let whole_page = string(get(page, "continue")).ok_or(Invalid::Fetch)?;
        streams.out(&text!(
            "try broader terms, or read the page: ",
            whole_page,
            "\n"
        ));
    }
    render_downloads(page, streams)
}

fn render_fetched_page(page: &Object, url: &JsonString, streams: &mut Streams) -> Rendered {
    let matches = optional_integer(get(page, "matches"))?;
    if matches.as_ref().is_some_and(Int::is_zero) {
        return render_missed_page(page, url, streams);
    }
    let (total_shown, start_shown) = (get(page, "total_bytes"), get(page, "from"));
    let (Some(content), Some(total), Some(start), Some(returned)) = (
        string(get(page, "content")),
        integer_or_bool(total_shown),
        integer_or_bool(start_shown),
        integer_or_bool(get(page, "returned_bytes")),
    ) else {
        return Err(Invalid::Fetch);
    };
    let end = start.plus(&returned);
    let mut notes: Vec<Text> = Vec::new();
    if let Some(count) = matches {
        let noun = if count.equals(1) {
            " match"
        } else {
            " matches"
        };
        notes.push(text!(count, noun));
    }
    if start.is_positive() || end < total {
        notes.push(text!(
            "bytes ",
            str_of(start_shown),
            "-",
            end,
            " of ",
            str_of(total_shown)
        ));
    }
    render_page_line(page, url, notes, streams)?;
    streams.out(&line_terminated(content));
    if let Some(notice) = page_text_notice(page)? {
        streams.out(&text!(notice, "\n"));
    } else if content.is_empty() {
        streams.out(&text!(
            "nothing at byte ",
            str_of(start_shown),
            "; the page has ",
            str_of(total_shown),
            " bytes\n"
        ));
    }
    if is_true(get(page, "truncated")) {
        let continuation = string(get(page, "continue")).ok_or(Invalid::Fetch)?;
        streams.out(&text!(
            "truncated at byte ",
            end,
            " of ",
            str_of(total_shown),
            "; continue: ",
            continuation,
            "\n"
        ));
    }
    render_downloads(page, streams)
}

pub(super) fn render_fetch_pages(result: &Object, streams: &mut Streams) -> Rendered {
    for page in mappings(result, "pages")? {
        let url = string(get(page, "url")).ok_or(Invalid::Fetch)?;
        let error = get(page, "error");
        if !is_none(error) {
            let error = mapping(error).ok_or(Invalid::Fetch)?;
            streams.out(&text!(
                "== ",
                url,
                " failed: ",
                str_of(get(error, "code")),
                ": ",
                str_of(get(error, "detail")),
                "\n"
            ));
        } else if !has(page, "final_url") && has(page, "downloads") {
            streams.out(&text!("== ", url, "\n"));
            render_downloads(page, streams)?;
        } else {
            render_fetched_page(page, url, streams)?;
        }
    }
    Ok(())
}

fn told_apart(found: &Object) -> Result<Text, Invalid> {
    let (within, bounds) = (get(found, "within"), get(found, "box"));
    if !is_none(within) {
        let within = string(within).ok_or(Invalid::MatchList)?;
        return Ok(text!("\tin ", json_text(within)));
    }
    if is_none(bounds) {
        return Ok(Text::new());
    }
    let [x, y, width, height] = integers::<4>(bounds).ok_or(Invalid::MatchList)?;
    Ok(text!("\tat ", x, ",", y, " size ", width, "x", height))
}

fn json_or_null(value: Option<&JsonString>) -> Text {
    value.map_or_else(|| Text::from("null"), json_text)
}

pub(super) fn render_match_list(
    command: &ParsedCommand,
    result: &Object,
    streams: &mut Streams,
) -> Rendered {
    let has_more = get_or(result, "has_more", &Value::Bool(false));
    let (Some(matches), Some(has_more)) = (list(get(result, "matches")), boolean(has_more)) else {
        return Err(Invalid::MatchList);
    };
    render_modals(result, To::Err, streams)?;
    let projected = if is_true(get(&command.arguments, "with_url")) {
        Some("url")
    } else if command.operation == Operation::PageFindText {
        Some("text")
    } else {
        None
    };
    for found in matches {
        let found = mapping(found).ok_or(Invalid::MatchList)?;
        let (Some(public_ref), Some(role), Some(name)) = (
            string(get(found, "ref")),
            string(get(found, "role")),
            optional_string(get(found, "name")),
        ) else {
            return Err(Invalid::MatchList);
        };
        let apart = told_apart(found)?;
        let Some(projected) = projected else {
            let suffix = name.map_or_else(Text::new, |name| text!("\t", json_text(name)));
            streams.out(&text!(public_ref, "\t", role, suffix, apart, "\n"));
            continue;
        };
        let value = found
            .get(projected)
            .and_then(optional_string)
            .ok_or(Invalid::MatchList)?;
        streams.out(&text!(
            public_ref,
            "\t",
            role,
            "\t",
            json_or_null(name),
            "\t",
            json_or_null(value),
            apart,
            "\n"
        ));
    }
    if has_more {
        streams.err(&Text::from("more matches available\n"));
    }
    Ok(())
}
