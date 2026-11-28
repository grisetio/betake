use std::collections::BTreeMap;

use betake_image::{RgbBuffer, encode_png_rgb};
use serde_json::{Value, json};

use super::slice1_helpers::{
    MoreChecks, Regex, first_ref, fixture_url, marker_ref, rows, single, text_of, wrote,
};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, shown,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_read_refs",
    "LiveReadRefTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_refs_from_read_act_on_the_marked_elements",
            refs_from_read_act_on_the_marked_elements,
        ),
        LiveCaseSpec::new(
            "test_a_snapshot_lists_a_read_ref_under_the_same_ref",
            a_snapshot_lists_a_read_ref_under_the_same_ref,
        ),
        LiveCaseSpec::new(
            "test_scoped_read_marks_only_the_refs_within_the_element",
            scoped_read_marks_only_the_refs_within_the_element,
        ),
        LiveCaseSpec::new(
            "test_inline_markers_use_visible_text_or_the_accessible_name",
            inline_markers_use_visible_text_or_the_accessible_name,
        ),
        LiveCaseSpec::new(
            "test_icon_only_controls_read_with_their_accessible_names",
            icon_only_controls_read_with_their_accessible_names,
        ),
        LiveCaseSpec::new(
            "test_text_labelled_controls_read_byte_for_byte_as_before",
            text_labelled_controls_read_byte_for_byte_as_before,
        ),
        LiveCaseSpec::new(
            "test_fields_read_with_their_current_values_not_placeholders",
            fields_read_with_their_current_values_not_placeholders,
        ),
        LiveCaseSpec::new(
            "test_text_without_interactive_elements_reads_as_before",
            text_without_interactive_elements_reads_as_before,
        ),
        LiveCaseSpec::new(
            "test_decorative_images_and_figures_without_media_read_as_before",
            decorative_images_and_figures_without_media_read_as_before,
        ),
        LiveCaseSpec::new(
            "test_media_inside_figures_and_beside_caption_links_are_marked_once",
            media_inside_figures_and_beside_caption_links_are_marked_once,
        ),
        LiveCaseSpec::new(
            "test_line_breaks_and_blocks_in_inline_elements_keep_their_lines",
            line_breaks_and_blocks_in_inline_elements_keep_their_lines,
        ),
        LiveCaseSpec::new(
            "test_text_after_an_inline_ref_is_separated_from_it",
            text_after_an_inline_ref_is_separated_from_it,
        ),
        LiveCaseSpec::new(
            "test_table_rows_read_in_one_shape_with_or_without_controls",
            table_rows_read_in_one_shape_with_or_without_controls,
        ),
        LiveCaseSpec::new(
            "test_side_by_side_columns_read_as_one_line_with_or_without_controls",
            side_by_side_columns_read_as_one_line_with_or_without_controls,
        ),
        LiveCaseSpec::new(
            "test_wrapped_columns_read_one_line_per_visual_row",
            wrapped_columns_read_one_line_per_visual_row,
        ),
        LiveCaseSpec::new(
            "test_repeated_and_unplaced_column_text_reads_exactly_once",
            repeated_and_unplaced_column_text_reads_exactly_once,
        ),
        LiveCaseSpec::new(
            "test_columns_of_short_numeric_values_join_once_and_in_place",
            columns_of_short_numeric_values_join_once_and_in_place,
        ),
        LiveCaseSpec::new(
            "test_rows_outside_the_column_rule_keep_their_reading",
            rows_outside_the_column_rule_keep_their_reading,
        ),
        LiveCaseSpec::new(
            "test_rows_of_lines_cells_and_cards_keep_their_reading",
            rows_of_lines_cells_and_cards_keep_their_reading,
        ),
        LiveCaseSpec::new(
            "test_find_text_lists_the_text_around_each_match",
            find_text_lists_the_text_around_each_match,
        ),
        LiveCaseSpec::new(
            "test_inline_refs_are_bounded_and_announce_the_rest_once",
            inline_refs_are_bounded_and_announce_the_rest_once,
        ),
        LiveCaseSpec::new(
            "test_refs_inside_frames_are_marked_and_act",
            refs_inside_frames_are_marked_and_act,
        ),
        LiveCaseSpec::new(
            "test_a_checkbox_in_a_cross_origin_frame_after_a_shadow_frame_is_marked",
            a_checkbox_in_a_cross_origin_frame_after_a_shadow_frame_is_marked,
        ),
    ],
)
.weight(60.0)
.shared_broker();

const READ_REF_LIMIT: usize = 100;
const AS_TEXT: &str = r"<(/?)(?:button|a)\b[^>]*>";
const MARKER: &str = r" \[@e\d+\]";
const FORMAT_NAMES: [&str; 16] = [
    "Strikethrough",
    "Underline",
    "Inline code",
    "Redo",
    "Link",
    "Italic",
    "Align left",
    "Bulleted list",
    "Quote",
    "Align right",
    "Undo",
    "Numbered list",
    "Bold",
    "Subscript",
    "Superscript",
    "Align centre",
];
const FORMAT_BAR_TARGET: &str = "f01";
const AGENDA_SLOTS: [&[&str]; 4] = [
    &[
        "07:40", "08:00", "08:20", "08:40", "09:00", "09:20", "09:40",
    ],
    &["07:40", "08:20", "09:00", "10:20", "11:00"],
    &["08:00", "08:40", "09:20", "14:00", "14:40"],
    &["07:40", "10:00", "15:20", "16:00"],
];
const WEEK_DAYS: [&[&str]; 6] = [
    &["16/11", "09:00", "10:00"],
    &["17/11", "11:00", "11:20"],
    &["18/11", "08:00", "09:00", "09:40"],
    &["19/11", "14:00", "15:00"],
    &["20/11", "16:20", "17:00"],
    &["21/11", "10:40", "11:20"],
];
const REPEATED_SLOT_COUNTS: [(&str, usize); 13] = [
    ("Next available", 1),
    ("Choose a slot", 1),
    ("18/11", 1),
    ("Between rows", 1),
    ("After the slots", 1),
    ("09:00", 4),
    ("09:40", 1),
    ("10:20", 1),
    ("08:00", 1),
    ("08:20", 1),
    ("12:00", 1),
    ("14:00", 1),
    ("14:20", 1),
];
const LAYOUT_CARDS: [(&str, &str); 5] = [
    ("Kettle", "29 €"),
    ("Toaster", "35 €"),
    ("Blender", "59 €"),
    ("Juicer", "79 €"),
    ("Grinder", "45 €"),
];

fn layout_reading(card_gap: &str) -> String {
    let cards: Vec<String> = LAYOUT_CARDS
        .iter()
        .map(|(name, price)| {
            format!(
                "{}{card_gap}Buy {name}",
                [
                    *name,
                    *price,
                    &format!("{name} keeps its promise for years of daily use.")
                ]
                .join(card_gap)
            )
        })
        .collect();
    format!("{LAYOUT_LINES}{}", cards.join("\n"))
}

fn png_image(width: u32, height: u32, rgb: [u8; 3]) -> CaseOutcome<Vec<u8>> {
    let pixels = usize::try_from(width * height).unwrap_or(0);
    let data: Vec<u8> = std::iter::repeat_n(rgb, pixels).flatten().collect();
    Ok(encode_png_rgb(&RgbBuffer::from_raw(width, height, data)?)?)
}

fn as_text(page: &str) -> CaseOutcome<String> {
    Ok(Regex::new(AS_TEXT)?.sub(r"<\1span>", page))
}

fn unmarked(content: &str) -> CaseOutcome<String> {
    Ok(Regex::new(MARKER)?.sub("", content))
}

fn read_content(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<String> {
    Ok(text_of(&ctx.session_result(session, &["read"])?["content"]))
}

fn fetched_content(ctx: &CaseContext<'_>, session: &str, url: &str) -> CaseOutcome<Value> {
    let result = ctx.session_result(session, &["fetch", url])?;
    Ok(single(&result["pages"])?["content"].clone())
}

fn opened(ctx: &mut CaseContext<'_>, url: &str) -> CaseOutcome<String> {
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", url])?;
    Ok(session)
}

fn refs_from_read_act_on_the_marked_elements(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let catalog_url = fixture_url(ctx, "catalog.html", CATALOG)?;
    fixture_url(ctx, "catalog-2.html", CATALOG_TWO)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &catalog_url)?;

        let content = read_content(ctx, &session)?;
        ctx.assert_contains("Name [@e", &content)?;
        ctx.assert_regex(&content, r"Name \[@e\d+ textbox empty\]")?;
        ctx.assert_regex(&content, r"Agree \[@e\d+ checkbox\]")?;
        let name_ref = marker_ref(&content, "Name")?;
        let agree_ref = marker_ref(&content, "Agree")?;
        let next_ref = marker_ref(&content, "Next page")?;
        let drop_ref = marker_ref(&content, "Drop obsolete")?;
        let obsolete_ref = marker_ref(&content, "Obsolete")?;

        ctx.session_result(&session, &["fill", &name_ref, "Ada"])?;
        ctx.assert_eq(
            json!({"value": "Ada"}),
            ctx.session_result(&session, &["get", "value", &name_ref])?,
        )?;
        ctx.session_result(&session, &["check", &agree_ref])?;
        ctx.session_result(&session, &["wait", "--text", "agreed"])?;

        ctx.session_result(&session, &["click", &drop_ref])?;
        let removed = ctx.session_error(&session, &["click", &obsolete_ref])?;
        ctx.assert_eq("stale_ref", &removed["code"])?;

        ctx.session_result(&session, &["click", &next_ref])?;
        ctx.session_result(&session, &["wait", "--text", "Showing page 2 of 2."])?;
        let navigated = ctx.session_error(&session, &["click", &next_ref])?;
        ctx.assert_eq("stale_ref", &navigated["code"])?;
        ctx.assert_eq(
            "stale_ref",
            &ctx.session_error(&session, &["fill", &name_ref, "Grace"])?["code"],
        )
    })
}

fn a_snapshot_lists_a_read_ref_under_the_same_ref(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let catalog_url = fixture_url(ctx, "catalog.html", CATALOG)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &catalog_url)?;

        let content = read_content(ctx, &session)?;
        let next_ref = marker_ref(&content, "Next page")?;
        ctx.assert_eq(
            json!({"content": "Next page"}),
            ctx.session_result(&session, &["get", "text", &next_ref])?,
        )?;
        let snapshot = text_of(&ctx.session_result(&session, &["snapshot"])?["content"]);
        ctx.assert_contains(
            &format!(
                "link \"Next page\" [ref={}]",
                next_ref.strip_prefix('@').unwrap_or(&next_ref)
            ),
            &snapshot,
        )?;
        ctx.assert_eq(
            json!({"content": "Next page"}),
            ctx.session_result(&session, &["get", "text", &next_ref])?,
        )
    })
}

fn scoped_read_marks_only_the_refs_within_the_element(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let catalog_url = fixture_url(ctx, "catalog.html", CATALOG)?;
    fixture_url(ctx, "catalog-2.html", CATALOG_TWO)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &catalog_url)?;

        let navigation = first_ref(
            &ctx.session_result(&session, &["find", "role", "navigation", "--name", "Pages"])?,
        );
        let scoped = text_of(&ctx.session_result(&session, &["read", &navigation])?["content"]);
        ctx.assert_regex(&scoped, r"^Next page \[@e\d+\]$")?;
        ctx.session_result(&session, &["click", &marker_ref(&scoped, "Next page")?])?;
        ctx.session_result(&session, &["wait", "--text", "Showing page 2 of 2."])?;
        Ok(())
    })
}

fn inline_markers_use_visible_text_or_the_accessible_name(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let inline_url = fixture_url(ctx, "inline.html", INLINE)?;
    fixture_url(ctx, "catalog-2.html", CATALOG_TWO)?;
    fixture_url(ctx, "plain.html", PLAIN)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &inline_url)?;

        let content = read_content(ctx, &session)?;
        ctx.assert_regex(
            &content,
            r"^Read the second page \[@e\d+\], then Plain \[@e\d+\] or Close dialog \[@e\d+\]\.$",
        )?;
        ctx.session_result(&session, &["click", &marker_ref(&content, "Plain")?])?;
        ctx.session_result(&session, &["wait", "--text", "second paragraph"])?;
        Ok(())
    })
}

fn icon_only_controls_read_with_their_accessible_names(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let format_url = fixture_url(ctx, "format-bar.html", FORMAT_BAR_PAGE)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &format_url)?;

        let content = read_content(ctx, &session)?;
        ctx.assert_regex(&content, r"^Note formatting\nFormat the selected note\.\n")?;
        ctx.assert_regex(&content, r"\nSave \[@e\d+\]$")?;
        for name in FORMAT_NAMES {
            ctx.assert_eq_msg(
                1,
                content.matches(&format!(" \"{name}\"]")).count(),
                &shown(&(name, &content)),
            )?;
        }
        let strike = Regex::new(r#"(?m)^S \[(@e\d+) "Strikethrough"\]$"#)?
            .search(&content)
            .and_then(|found| found.group(1).map(str::to_owned));
        let Some(strike) = strike else {
            return Err(CaseError::Failed(content));
        };
        ctx.assert_eq(
            json!({"value": FORMAT_BAR_TARGET}),
            ctx.session_result(&session, &["get", "attribute", &strike, "data-id"])?,
        )
    })
}

fn text_labelled_controls_read_byte_for_byte_as_before(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let buttons_url = fixture_url(ctx, "text-buttons.html", TEXT_BUTTONS)?;
    fixture_url(ctx, "plain.html", PLAIN)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &buttons_url)?;

        ctx.assert_eq(
            json!({
                "content": "Edit the note.\nBold [@e1] Italic [@e2] UNDERLINE [@e3] Save [@e4] Cancel [@e5]"
            }),
            ctx.session_result(&session, &["read"])?,
        )
    })
}

fn fields_read_with_their_current_values_not_placeholders(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let fields_url = fixture_url(ctx, "fields.html", FIELDS)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &fields_url)?;

        let content = read_content(ctx, &session)?;
        ctx.assert_regex(
            &content,
            concat!(
                r#"^Name \[@e\d+ textbox value "Ada Lovelace"\]\n"#,
                r"Nickname \[@e\d+ textbox empty\]\n",
                r"Age \[@e\d+ spinbutton empty\]\n",
                r#"Years \[@e\d+ spinbutton value "7"\]\n"#,
                r#"Introduction \[@e\d+ textbox value "Hello\\nthere"\]\n"#,
                r"Bio \[@e\d+ textbox empty\]\n",
                r#"\[@e\d+ textbox placeholder "Email" empty\]\n"#,
                r"Password \[@e\d+ textbox\]\n",
                r"\[@e\d+ radio checked\] Full \[@e\d+ radio\] Part-time\n",
                r"\[@e\d+ checkbox checked\] Remember me\n",
                r#"Country \[@e\d+ combobox value "Spain"\]\n"#,
                r"Notes \[@e\d+ textbox empty\]$",
            ),
        )?;
        for hidden in ["Raphael", "Raph", "21", "Hey", "Tell us", "Secret"] {
            ctx.assert_not_contains(hidden, &content)?;
        }
        ctx.assert_not_contains("hunter2", &content)?;

        ctx.session_result(
            &session,
            &["fill", &marker_ref(&content, "Nickname")?, "Ada"],
        )?;
        let radios: Vec<String> = Regex::new(r"\[(@e\d+) radio")?
            .find_all(&content)
            .iter()
            .filter_map(|found| found.group(1).map(str::to_owned))
            .collect();
        let Some(part_time) = radios.get(1) else {
            return Err(CaseError::error("IndexError", "list index out of range"));
        };
        ctx.session_result(&session, &["click", part_time])?;
        let refreshed = read_content(ctx, &session)?;
        ctx.assert_regex(&refreshed, r#"\nNickname \[@e\d+ textbox value "Ada"\]\n"#)?;
        ctx.assert_regex(
            &refreshed,
            r"\n\[@e\d+ radio\] Full \[@e\d+ radio checked\] Part-time\n",
        )
    })
}

fn text_without_interactive_elements_reads_as_before(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let plain_url = fixture_url(ctx, "plain.html", PLAIN)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &plain_url)?;
        let snapshot = text_of(&ctx.session_result(&session, &["snapshot"])?["content"]);
        let before = ctx.session_result(&session, &["find", "role", "heading"])?;
        let heading_ref = first_ref(&before);

        let content = ctx.session_result(&session, &["read"])?;

        ctx.assert_eq(
            json!({"content": "Plain\nfirst paragraph\nsecond paragraph\none\ntwo"}),
            &content,
        )?;
        ctx.assert_eq(
            json!({"content": "Plain"}),
            ctx.session_result(&session, &["get", "text", &heading_ref])?,
        )?;
        ctx.assert_contains("heading", &snapshot)
    })
}

fn decorative_images_and_figures_without_media_read_as_before(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    wrote(
        &ctx.root.join("fixture-pages").join("dot.png"),
        png_image(8, 8, [10, 20, 30])?,
    )?;
    let alone = fixture_url(
        ctx,
        "unsaved.html",
        format!("<html><body>{UNSAVED}</body></html>"),
    )?;
    let beside = fixture_url(
        ctx,
        "unsaved-link.html",
        format!("<html><body>{UNSAVED}<p><a href=\"plain.html\">Next</a></p></body></html>"),
    )?;
    let (first, second) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &alone)?;
        let first = ctx.session_result(&session, &["read"])?;
        ctx.session_result(&session, &["open", &beside])?;
        let second = ctx.session_result(&session, &["read"])?;
        Ok((first, second))
    })?;

    let text =
        "Decorative\nNo alt\nEmpty alt\nPresented\nHidden\n\u{1F44D} Liked\nprint(1)\nListing 1";
    ctx.assert_eq(json!({"content": text}), &first)?;
    ctx.assert_eq(json!({"content": format!("{text}\nNext [@e1]")}), &second)
}

fn media_inside_figures_and_beside_caption_links_are_marked_once(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    wrote(
        &ctx.root.join("fixture-pages").join("dot.png"),
        png_image(40, 40, [10, 20, 30])?,
    )?;
    let url = fixture_url(ctx, "figures.html", FIGURES)?;
    let (content, kinds) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &url)?;
        let content = ctx.session_result(&session, &["read"])?;
        let mut kinds = Vec::new();
        for reference in ["@e1", "@e4", "@e5"] {
            kinds.push(ctx.session_result(&session, &["save", reference])?["kind"].clone());
        }
        Ok((content, kinds))
    })?;

    ctx.assert_eq(
        json!({"content": "Dock [@e1]\nDock at noon [@e2]\nChart by Ada [@e3] [@e4]\nHome [@e5]"}),
        &content,
    )?;
    ctx.assert_eq(["image", "canvas", "image"], kinds)
}

fn line_breaks_and_blocks_in_inline_elements_keep_their_lines(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let breaks_url = fixture_url(ctx, "breaks.html", LINE_BREAKS)?;
    let held_url = fixture_url(ctx, "held.html", HELD_BLOCKS)?;
    fixture_url(ctx, "plain.html", PLAIN)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &breaks_url)?;

        let content = read_content(ctx, &session)?;
        ctx.assert_regex(
            &content,
            r"^12 Main St\nSpringfield map \[@e\d+\]\nPlain one\nPlain two\nBefore\nInside block\nAfter\nLast link \[@e\d+\]$",
        )?;
        ctx.session_result(&session, &["open", &held_url])?;
        ctx.assert_eq(
            json!({"content": "Top\nBefore\nInside block\nAfter"}),
            ctx.session_result(&session, &["read"])?,
        )
    })
}

fn text_after_an_inline_ref_is_separated_from_it(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let adjacent_url = fixture_url(ctx, "adjacent.html", ADJACENT_CONTROLS)?;
    fixture_url(ctx, "plain.html", PLAIN)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &adjacent_url)?;

        let content = read_content(ctx, &session)?;
        ctx.assert_regex(
            &content,
            r"^One \[@e\d+\] Two \[@e\d+\] Three \[@e\d+\] after$",
        )
    })
}

fn table_rows_read_in_one_shape_with_or_without_controls(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let table_url = fixture_url(ctx, "table.html", TABLE)?;
    let text_table = Regex::new(r"</?(?:button|a)\b[^>]*>")?.sub("", TABLE);
    let text_table_url = fixture_url(ctx, "text-table.html", text_table)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &table_url)?;

        let content = read_content(ctx, &session)?;
        ctx.assert_regex(
            &content,
            r"^Item\tPrice\tAction\nWidget\t\$5\tBuy \[@e\d+\]\nGadget\t\$7\tSold out\n\t\$9\tDetails \[@e\d+\]$",
        )?;
        ctx.session_result(&session, &["open", &text_table_url])?;
        ctx.assert_eq(
            json!({"content": unmarked(&content)?}),
            ctx.session_result(&session, &["read"])?,
        )
    })
}

fn side_by_side_columns_read_as_one_line_with_or_without_controls(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let agenda_url = fixture_url(ctx, "agenda.html", AGENDA)?;
    let text_agenda_url = fixture_url(ctx, "text-agenda.html", as_text(AGENDA)?)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &agenda_url)?;

        let content = read_content(ctx, &session)?;
        let columns = AGENDA_SLOTS
            .iter()
            .map(|column| {
                column
                    .iter()
                    .map(|slot| format!(r"{slot} \[@e\d+\]"))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join(r" \| ");
        ctx.assert_regex(
            &content,
            &format!(r"^Agenda\nDim\. 15/11\nLun\. 16/11\nMar\. 17/11\nMer\. 18/11\n{columns}\nOther dates$"),
        )?;
        let plain = unmarked(&content)?;
        ctx.session_result(&session, &["open", &text_agenda_url])?;
        ctx.assert_eq(json!({"content": plain}), ctx.session_result(&session, &["read"])?)?;
        ctx.assert_eq(&plain, fetched_content(ctx, &session, &text_agenda_url)?)
    })
}

fn wrapped_columns_read_one_line_per_visual_row(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let week_url = fixture_url(ctx, "week.html", WEEK)?;
    let row = |days: &[&[&str]]| {
        days.iter()
            .map(|day| day.join(" "))
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let expected = [
        "Week".to_owned(),
        row(&WEEK_DAYS[..3]),
        row(&WEEK_DAYS[3..]),
    ]
    .join("\n");
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &week_url)?;

        ctx.assert_eq(
            json!({"content": expected}),
            ctx.session_result(&session, &["read"])?,
        )?;
        ctx.assert_eq(&expected, fetched_content(ctx, &session, &week_url)?)
    })
}

fn repeated_and_unplaced_column_text_reads_exactly_once(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let slots_url = fixture_url(ctx, "repeated.html", REPEATED_SLOTS)?;
    let text_slots_url = fixture_url(ctx, "text-repeated.html", as_text(REPEATED_SLOTS)?)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &slots_url)?;
        let marked = unmarked(&read_content(ctx, &session)?)?;
        ctx.session_result(&session, &["open", &text_slots_url])?;
        let plain = read_content(ctx, &session)?;
        let fetched = text_of(&fetched_content(ctx, &session, &text_slots_url)?);
        for (label, content) in [
            ("marked", &marked),
            ("plain", &plain),
            ("fetched", &fetched),
        ] {
            ctx.subtest(&format!("content={label}"), |ctx| {
                let expected: BTreeMap<&str, usize> = REPEATED_SLOT_COUNTS.into_iter().collect();
                let counted: BTreeMap<&str, usize> = REPEATED_SLOT_COUNTS
                    .iter()
                    .map(|(value, _)| (*value, content.matches(value).count()))
                    .collect();
                ctx.assert_eq(expected, counted)?;
                ctx.assert_contains("09:00 | 09:00 09:40 | 18/11 09:00 10:20", content)?;
                ctx.assert_contains("08:00\n08:20\n12:00\n14:00\n14:20", content)
            });
        }
        Ok(())
    })
}

fn assert_column_readings(ctx: &mut CaseContext<'_>, cases: &[(&str, &str, &str)]) -> CaseOutcome {
    let plain_url = fixture_url(ctx, "plain.html", PLAIN)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &plain_url)?;
        for (name, page, expected) in cases {
            ctx.subtest(name, |ctx| {
                let page_url = fixture_url(ctx, &format!("{name}.html"), page)?;
                let text_url = fixture_url(ctx, &format!("text-{name}.html"), as_text(page)?)?;
                ctx.session_result(&session, &["open", &page_url])?;
                let marked = read_content(ctx, &session)?;
                let refs = Regex::new(r" \[@e(\d+)\]")?
                    .find_all(&marked)
                    .iter()
                    .map(|found| {
                        found
                            .group(1)
                            .unwrap_or_default()
                            .parse::<u64>()
                            .map_err(|error| CaseError::error("ValueError", error))
                    })
                    .collect::<CaseOutcome<Vec<_>>>()?;
                let mut ordered = refs.clone();
                ordered.sort_unstable();
                ordered.dedup();
                ctx.assert_eq(&ordered, &refs)?;
                ctx.assert_eq(
                    Regex::new(r"<(?:button|a)\b")?.find_all(page).len(),
                    refs.len(),
                )?;
                ctx.assert_eq(*expected, unmarked(&marked)?)?;
                ctx.session_result(&session, &["open", &text_url])?;
                ctx.assert_eq(
                    json!({"content": expected}),
                    ctx.session_result(&session, &["read"])?,
                )?;
                ctx.assert_eq(*expected, fetched_content(ctx, &session, &text_url)?)
            });
        }
        Ok(())
    })
}

fn columns_of_short_numeric_values_join_once_and_in_place(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    assert_column_readings(ctx, JOINED_COLUMNS)
}

fn rows_outside_the_column_rule_keep_their_reading(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    assert_column_readings(ctx, UNJOINED_COLUMNS)
}

fn rows_of_lines_cells_and_cards_keep_their_reading(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let layouts_url = fixture_url(ctx, "layouts.html", UNCHANGED_LAYOUTS)?;
    let text_layouts_url = fixture_url(ctx, "text-layouts.html", as_text(UNCHANGED_LAYOUTS)?)?;
    fixture_url(ctx, "plain.html", PLAIN)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &layouts_url)?;
        let content = read_content(ctx, &session)?;
        ctx.assert_eq(layout_reading("\n"), unmarked(&content)?)?;
        ctx.session_result(&session, &["open", &text_layouts_url])?;
        ctx.assert_eq(
            json!({"content": layout_reading("\n\n")}),
            ctx.session_result(&session, &["read"])?,
        )?;
        ctx.assert_eq(
            layout_reading("\n\n"),
            fetched_content(ctx, &session, &text_layouts_url)?,
        )
    })
}

fn find_text_lists_the_text_around_each_match(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let find_url = fixture_url(ctx, "find.html", FIND_TEXT)?;
    fixture_url(ctx, "plain.html", PLAIN)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &find_url)?;

        let delivery = ctx.session_result(&session, &["find", "text", "two days"])?;
        let refunds = ctx.session_result(&session, &["find", "text", "Refunds within"])?;

        ctx.assert_eq(
            [("listitem", None::<&str>, "Delivery in two days")],
            rows(&delivery["matches"])
                .iter()
                .map(|found| {
                    (
                        found["role"].clone(),
                        found["name"].clone(),
                        found["text"].clone(),
                    )
                })
                .collect::<Vec<_>>(),
        )?;
        let paragraph = single(&refunds["matches"])?;
        ctx.assert_eq("paragraph", &paragraph["role"])?;
        ctx.assert_regex(
            &text_of(&paragraph["text"]),
            r"^…lead2\d( lead2\d)* lead29 Refunds within 30 days of delivery\. tail0( tail\d)*…$",
        )?;
        let plain = ctx.cli(Some(&session), &["find", "text", "two days"])?;
        ctx.assert_eq_msg(0, plain.status, &plain.stderr)?;
        ctx.assert_regex(
            &plain.stdout,
            r#"^@e\d+\tlistitem\tnull\t"Delivery in two days"\n$"#,
        )
    })
}

fn inline_refs_are_bounded_and_announce_the_rest_once(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let links: String = (0..READ_REF_LIMIT + 12)
        .map(|index| format!("<p><a href=\"plain.html\">Link {index:03}</a></p>"))
        .collect();
    let many_url = fixture_url(
        ctx,
        "many.html",
        format!("<html><body><h1>Many</h1>{links}</body></html>"),
    )?;
    fixture_url(ctx, "plain.html", PLAIN)?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &many_url)?;

        let content = read_content(ctx, &session)?;

        ctx.assert_eq(
            READ_REF_LIMIT,
            Regex::new(r"\[@e\d+\]")?.find_all(&content).len(),
        )?;
        ctx.assert_eq(1, content.matches("12 more controls unmarked").count())?;
        ctx.assert_contains(&format!("Link {READ_REF_LIMIT:03}\n"), &content)?;
        ctx.assert_not_contains(&format!("Link {READ_REF_LIMIT:03} [@"), &content)?;
        let last_ref = marker_ref(&content, &format!("Link {:03}", READ_REF_LIMIT - 1))?;
        ctx.session_result(&session, &["click", &last_ref])?;
        ctx.session_result(&session, &["wait", "--text", "second paragraph"])?;
        Ok(())
    })
}

fn refs_inside_frames_are_marked_and_act(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &ctx.pages.rich_url())?;
        ctx.session_result(&session, &["wait", "--text", "frames ready"])?;

        let content = read_content(ctx, &session)?;
        let action_ref = marker_ref(&content, "Child action")?;
        ctx.assert_regex(&content, r"\[frame 1\]\nChild action \[@e\d+\]\n")?;
        ctx.session_result(&session, &["click", &action_ref])?;
        ctx.session_result(&session, &["wait", "--text", "child clicked"])?;
        Ok(())
    })
}

fn a_checkbox_in_a_cross_origin_frame_after_a_shadow_frame_is_marked(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let frame_url = fixture_url(ctx, "robot-box.html", CROSS_ORIGIN_BOX)?
        .replace("//127.0.0.1:", "//localhost:");
    let gate_url = fixture_url(
        ctx,
        "robot-gate.html",
        format!(
            "<html><head><title>Gate</title></head><body><p>Prove it.</p><div id=\"widget\"></div><iframe width=\"320\" height=\"120\" src=\"{frame_url}\"></iframe><script>document.getElementById('widget').attachShadow({{mode:'open'}}).innerHTML='<iframe srcdoc=\"<button>Shadow widget</button>\"></iframe>';</script></body></html>"
        ),
    )?;
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, &gate_url)?;
        ctx.session_result(&session, &["wait", "--text", "unchecked"])?;

        let content = read_content(ctx, &session)?;
        let found = Regex::new(r"\[(@e\d+) checkbox\] I am not a robot")?
            .search(&content)
            .and_then(|found| found.group(1).map(str::to_owned));
        let Some(found) = found else {
            return ctx.fail(content);
        };
        ctx.session_result(&session, &["click", &found])?;
        ctx.session_result(&session, &["wait", "--text", "robot checked"])?;
        Ok(())
    })
}

const FIGURES: &str = concat!(
    "<html><body>",
    r#"<figure aria-label="Dock photo">"#,
    r#"<img src="dot.png" alt="Dock" width="40" height="40">"#,
    r#"<figcaption>Dock at <a href="plain.html">noon</a></figcaption></figure>"#,
    r#"<figure aria-label="Chart by Ada"><canvas width="40" height="40"></canvas>"#,
    r#"<figcaption>Chart by <a href="plain.html">Ada</a></figcaption></figure>"#,
    r#"<p><a href="plain.html">"#,
    r#"<img src="dot.png" alt="Home" width="40" height="40"></a></p>"#,
    "</body></html>",
);

const CATALOG: &str = r#"<html><head><title>Catalog</title></head><body><h1>Catalog</h1><p>Showing page 1 of 2.</p><nav aria-label="Pages"><a href="catalog-2.html">Next page</a></nav><div><label for="name">Name</label><input id="name" type="text"></div><div><label for="agree">Agree</label><input id="agree" type="checkbox"></div><div><button id="drop" type="button">Drop obsolete</button><button id="obsolete" type="button">Obsolete</button></div><p id="status">idle</p><script>document.getElementById('drop').addEventListener('click',()=>{document.getElementById('obsolete').remove();});document.getElementById('agree').addEventListener('change',event=>{document.getElementById('status').textContent=event.target.checked?'agreed':'idle';});</script></body></html>"#;
const CATALOG_TWO: &str = r#"<html><head><title>Catalog two</title></head><body><h1>Catalog two</h1><p>Showing page 2 of 2.</p></body></html>"#;
const PLAIN: &str = r#"<html><head><title>Plain</title></head><body><h1>Plain</h1><p>first paragraph</p><p>second paragraph</p><ul><li>one</li><li>two</li></ul></body></html>"#;
const INLINE: &str = r#"<html><head><title>Inline</title></head><body><p>Read the <a href="catalog-2.html">second page</a>, then <a href="plain.html"><img alt="Plain" src="data:,"></a> or <button type="button" aria-label="Close dialog"></button>.</p></body></html>"#;
const LINE_BREAKS: &str = r#"<html><head><title>Line breaks</title></head><body><p>12 Main St<br>Springfield <a href="plain.html">map</a></p><p>Plain one<br>Plain two</p>Before<span><div>Inside block</div></span>After<p>Last <a href="plain.html">link</a></p></body></html>"#;
const HELD_BLOCKS: &str = r#"<html><head><title>Held blocks</title></head><body>Top<br>Before<span><div>Inside block</div></span>After</body></html>"#;
const ADJACENT_CONTROLS: &str = r#"<html><head><title>Adjacent controls</title></head><body><p><button type="button">One</button><button type="button">Two</button><a href="plain.html">Three</a>after</p></body></html>"#;
const TABLE: &str = r#"<html><head><title>Table</title></head><body><table><tr><th>Item</th><th>Price</th><th>Action</th></tr><tr><td>Widget</td><td>$5</td><td><button type="button">Buy</button></td></tr><tr><td>Gadget</td><td>$7</td><td>Sold out</td></tr><tr><td></td><td>$9</td><td><a href="plain.html">Details</a></td></tr></table></body></html>"#;
const AGENDA: &str = r#"<html><head><title>Agenda</title><style>body{font:16px sans-serif;width:640px}.days,.slots{display:flex;gap:8px}.days>div,.slots>div{width:120px}.slots>div{display:flex;flex-direction:column;gap:4px}</style></head><body><h1>Agenda</h1><div class="days"><div>Dim. 15/11</div><div>Lun. 16/11</div><div>Mar. 17/11</div><div>Mer. 18/11</div></div><div class="slots">
  <div>
    <button type="button">
      07:40
    </button>
    <button type="button">
      08:00
    </button>
    <button type="button">
      08:20
    </button>
    <button type="button">
      08:40
    </button>
    <button type="button">
      09:00
    </button>
    <button type="button">
      09:20
    </button>
    <button type="button">
      09:40
    </button>
  </div>
  <div>
    <button type="button">
      07:40
    </button>
    <button type="button">
      08:20
    </button>
    <button type="button">
      09:00
    </button>
    <button type="button">
      10:20
    </button>
    <button type="button">
      11:00
    </button>
  </div>
  <div>
    <button type="button">
      08:00
    </button>
    <button type="button">
      08:40
    </button>
    <button type="button">
      09:20
    </button>
    <button type="button">
      14:00
    </button>
    <button type="button">
      14:40
    </button>
  </div>
  <div>
    <button type="button">
      07:40
    </button>
    <button type="button">
      10:00
    </button>
    <button type="button">
      15:20
    </button>
    <button type="button">
      16:00
    </button>
  </div>
</div><div>Other dates</div></body></html>"#;
const WEEK: &str = r#"<html><head><title>Week</title><style>body{font:16px sans-serif;width:640px}.week{display:grid;grid-template-columns:repeat(3,120px);gap:8px}.week span{display:block}</style></head><body><h1>Week</h1><div class="week"><div><span>16/11</span><span>09:00</span><span>10:00</span></div><div><span>17/11</span><span>11:00</span><span>11:20</span></div><div><span>18/11</span><span>08:00</span><span>09:00</span><span>09:40</span></div><div><span>19/11</span><span>14:00</span><span>15:00</span></div><div><span>20/11</span><span>16:20</span><span>17:00</span></div><div><span>21/11</span><span>10:40</span><span>11:20</span></div></div></body></html>"#;
const REPEATED_SLOTS: &str = r#"<html><head><title>Repeated slots</title><style>body{font:16px sans-serif;width:640px}.slots{display:flex;gap:8px}.slots>div{display:flex;flex-direction:column;width:120px}.unseen{position:absolute;width:1px;height:1px;overflow:hidden;clip:rect(0 0 0 0)}</style></head><body><div>Next available: 09:00</div><div>Choose a slot</div><div class="slots"><div><button type="button">09:00</button></div><div><button type="button">09:00</button><button type="button">09:40</button></div><div><span class="unseen">18/11</span><button type="button">09:00</button><button type="button">10:20</button></div></div><div>Between rows</div><div class="slots"><div><button type="button">08:00</button><button type="button">08:20</button></div><div style="display:contents"><button type="button">12:00</button></div><div><button type="button">14:00</button><button type="button">14:20</button></div></div><div>After the slots</div></body></html>"#;
const UNCHANGED_LAYOUTS: &str = r#"<html><head><meta charset="utf-8"><title>Layouts</title><style>body{font:16px sans-serif;width:720px}.bar{display:flex;gap:16px;list-style:none;margin:0;padding:0}header{display:flex;justify-content:space-between}.cards{display:grid;grid-template-columns:repeat(3,220px);gap:12px}</style></head><body><header><a href="plain.html">Shop</a><ul class="bar"><li><a href="plain.html">Home</a></li><li><a href="plain.html">Products</a></li><li><a href="plain.html">About</a></li></ul><div><span>Hello, sign in</span><br><a href="plain.html">Account</a></div></header><nav><ul class="bar"><li><a href="plain.html">News</a></li><li><a href="plain.html">Sport</a></li><li><a href="plain.html">Weather</a></li></ul></nav><div><button type="button">Bold</button> <button type="button">Italic</button> <button type="button">Save</button></div><table><tr><th>Item</th><th>Price</th></tr><tr><td>Widget</td><td>$5</td></tr><tr><td>Gadget</td><td>$7</td></tr></table><div class="cards"><div><h3>Kettle</h3><p>29 €</p><p>Kettle keeps its promise for years of daily use.</p><a href="plain.html">Buy Kettle</a></div><div><h3>Toaster</h3><p>35 €</p><p>Toaster keeps its promise for years of daily use.</p><a href="plain.html">Buy Toaster</a></div><div><h3>Blender</h3><p>59 €</p><p>Blender keeps its promise for years of daily use.</p><a href="plain.html">Buy Blender</a></div><div><h3>Juicer</h3><p>79 €</p><p>Juicer keeps its promise for years of daily use.</p><a href="plain.html">Buy Juicer</a></div><div><h3>Grinder</h3><p>45 €</p><p>Grinder keeps its promise for years of daily use.</p><a href="plain.html">Buy Grinder</a></div></div></body></html>"#;
const LAYOUT_LINES: &str = r#"Shop
Home
Products
About
Hello, sign in
Account
News
Sport
Weather
Bold Italic Save
Item	Price
Widget	$5
Gadget	$7
"#;
const TEXT_BUTTONS: &str = r#"<html><head><title>Text buttons</title></head><body><p>Edit the note.</p><div><button type="button">Bold</button><button type="button" aria-label="Italic">Italic</button><button type="button" style="text-transform:uppercase">Underline</button><input type="submit" value="Save"> <a href="plain.html">Cancel</a></div></body></html>"#;
const FIELDS: &str = r#"<html><head><title>Fields</title></head><body><form><p><label for="name">Name</label><input id="name" placeholder="Raphael Giraud" value="Ada Lovelace"></p><p><label for="nick">Nickname</label><input id="nick" placeholder="Raph"></p><p><label for="age">Age</label><input id="age" type="number" placeholder="21"></p><p><label for="years">Years</label><input id="years" type="number" placeholder="3" value="7"></p><p><label for="intro">Introduction</label><textarea id="intro" placeholder="Hey, I am Raph">Hello
there</textarea></p><p><label for="bio">Bio</label><textarea id="bio" placeholder="Tell us more"></textarea></p><p><input id="email" placeholder="Email"></p><p><label for="secret">Password</label><input id="secret" type="password" placeholder="Secret" value="hunter2"></p><p><input type="radio" name="plan" id="full" checked><label for="full">Full</label> <input type="radio" name="plan" id="part"><label for="part">Part-time</label></p><p><label><input type="checkbox" checked> Remember me</label></p><p><label for="country">Country</label><select id="country"><option>France</option><option selected>Spain</option></select></p><div contenteditable="true" role="textbox" aria-label="Notes"></div></form></body></html>"#;
const FIND_TEXT: &str = r#"<html><head><title>Find text</title></head><body><ul><li>Delivery in two days</li></ul><p>lead0 lead1 lead2 lead3 lead4 lead5 lead6 lead7 lead8 lead9 lead10 lead11 lead12 lead13 lead14 lead15 lead16 lead17 lead18 lead19 lead20 lead21 lead22 lead23 lead24 lead25 lead26 lead27 lead28 lead29 Refunds within <a href="plain.html">30 days</a> of delivery. tail0 tail1 tail2 tail3 tail4 tail5 tail6 tail7 tail8 tail9 tail10 tail11 tail12 tail13 tail14 tail15 tail16 tail17 tail18 tail19 tail20 tail21 tail22 tail23 tail24 tail25 tail26 tail27 tail28 tail29</p></body></html>"#;
const UNSAVED: &str = r#"<meta charset="utf-8"><h1>Decorative</h1><p><img src="dot.png" width="8" height="8">No alt</p><p><img src="dot.png" alt="" width="8" height="8">Empty alt</p><p><img src="dot.png" alt="Swirl" role="presentation" width="8" height="8">Presented</p><p><img src="dot.png" alt="Hidden" aria-hidden="true" width="8" height="8">Hidden</p><p><span role="img" aria-label="Thumbs up">👍</span> Liked</p><figure><pre>print(1)</pre><figcaption>Listing 1</figcaption></figure>"#;
const CROSS_ORIGIN_BOX: &str = r#"<html><body><label><input id="box" type="checkbox" style="width:28px;height:28px"> I am not a robot</label><p id="status">unchecked</p><script>document.getElementById('box').addEventListener('change',event=>{document.getElementById('status').textContent=event.target.checked?'robot checked':'unchecked';});</script></body></html>"#;
const JOINED_COLUMNS: &[(&str, &str, &str)] = &[
    (
        r#"trailing"#,
        r#"<html><head><meta charset="utf-8"><title>Trailing</title><style>body{font:16px sans-serif;width:720px}.row{display:flex;gap:8px}.row>div{display:flex;flex-direction:column;width:120px}.gone{visibility:hidden}.run>div{display:inline-block;vertical-align:top;width:120px}.run>div>*{display:block}.weeks{display:flex;gap:24px}.cards{display:grid;grid-template-columns:repeat(3,200px);gap:12px}.narrow>div{width:40px}</style></head><body><div class="row"><div><button type="button">07:40</button><button type="button">08:00</button></div><div><button type="button">09:00</button><button type="button">09:20</button></div><span style="display:contents"><button type="button">12:00</button></span></div><div class="row"><div><button type="button">10:00</button><button type="button">10:20</button></div><div><button type="button">11:00</button><button type="button">11:20</button></div>Later</div><div>After</div></body></html>"#,
        r#"07:40 08:00 | 09:00 09:20
12:00
10:00 10:20 | 11:00 11:20
Later
After"#,
    ),
    (
        r#"hidden"#,
        r#"<html><head><meta charset="utf-8"><title>Hidden</title><style>body{font:16px sans-serif;width:720px}.row{display:flex;gap:8px}.row>div{display:flex;flex-direction:column;width:120px}.gone{visibility:hidden}.run>div{display:inline-block;vertical-align:top;width:120px}.run>div>*{display:block}.weeks{display:flex;gap:24px}.cards{display:grid;grid-template-columns:repeat(3,200px);gap:12px}.narrow>div{width:40px}</style></head><body><div class="row"><div><button type="button">07:40</button><button type="button">08:00</button></div><div><span class="gone">13:00</span><span class="gone">13:20</span></div><div><button type="button">10:00</button><button type="button">10:20</button></div></div><div class="row"><div><button type="button">14:00</button><button type="button">14:20</button></div><div><button type="button">15:00</button><button type="button">15:20</button></div><div><span class="gone">16:00</span><span class="gone">16:20</span></div></div></body></html>"#,
        r#"07:40 08:00 | 10:00 10:20
14:00 14:20 | 15:00 15:20"#,
    ),
    (
        r#"repeated"#,
        r#"<html><head><meta charset="utf-8"><title>Repeated</title><style>body{font:16px sans-serif;width:720px}.row{display:flex;gap:8px}.row>div{display:flex;flex-direction:column;width:120px}.gone{visibility:hidden}.run>div{display:inline-block;vertical-align:top;width:120px}.run>div>*{display:block}.weeks{display:flex;gap:24px}.cards{display:grid;grid-template-columns:repeat(3,200px);gap:12px}.narrow>div{width:40px}</style></head><body><div><div>First week</div><div class="row"><div><button type="button">07:40</button><button type="button">08:00</button></div><div><button type="button">09:00</button><button type="button">09:20</button></div></div><div>Second week</div><div class="row"><div><button type="button">07:40</button><button type="button">08:00</button></div><div><button type="button">09:00</button><button type="button">09:20</button></div></div></div></body></html>"#,
        r#"First week
07:40 08:00 | 09:00 09:20
Second week
07:40 08:00 | 09:00 09:20"#,
    ),
    (
        r#"inline-blocks"#,
        r#"<html><head><meta charset="utf-8"><title>Inline blocks</title><style>body{font:16px sans-serif;width:720px}.row{display:flex;gap:8px}.row>div{display:flex;flex-direction:column;width:120px}.gone{visibility:hidden}.run>div{display:inline-block;vertical-align:top;width:120px}.run>div>*{display:block}.weeks{display:flex;gap:24px}.cards{display:grid;grid-template-columns:repeat(3,200px);gap:12px}.narrow>div{width:40px}</style></head><body><div class="run"><div><button type="button">07:40</button><button type="button">08:00</button></div> <div><button type="button">09:00</button><button type="button">09:20</button></div></div></body></html>"#,
        r#"07:40 08:00 | 09:00 09:20"#,
    ),
    (
        r#"nested"#,
        r#"<html><head><meta charset="utf-8"><title>Nested</title><style>body{font:16px sans-serif;width:720px}.row{display:flex;gap:8px}.row>div{display:flex;flex-direction:column;width:120px}.gone{visibility:hidden}.run>div{display:inline-block;vertical-align:top;width:120px}.run>div>*{display:block}.weeks{display:flex;gap:24px}.cards{display:grid;grid-template-columns:repeat(3,200px);gap:12px}.narrow>div{width:40px}</style></head><body><div class="weeks"><div class="row"><div><button type="button">07:40</button><button type="button">08:00</button></div><div><button type="button">09:00</button><button type="button">09:20</button></div></div><div class="row"><div><button type="button">10:00</button><button type="button">10:20</button></div><div><button type="button">11:00</button><button type="button">11:20</button></div></div></div></body></html>"#,
        r#"07:40 08:00 | 09:00 09:20
10:00 10:20 | 11:00 11:20"#,
    ),
];
const UNJOINED_COLUMNS: &[(&str, &str, &str)] = &[
    (
        r#"short-cards"#,
        r#"<html><head><meta charset="utf-8"><title>Short cards</title><style>body{font:16px sans-serif;width:720px}.row{display:flex;gap:8px}.row>div{display:flex;flex-direction:column;width:120px}.gone{visibility:hidden}.run>div{display:inline-block;vertical-align:top;width:120px}.run>div>*{display:block}.weeks{display:flex;gap:24px}.cards{display:grid;grid-template-columns:repeat(3,200px);gap:12px}.narrow>div{width:40px}</style></head><body><div class="cards"><div><div>Kettle</div><div>29 €</div><a href="plain.html">Buy</a></div><div><div>Toaster</div><div>35 €</div><a href="plain.html">Buy</a></div><div><div>Blender</div><div>59 €</div><a href="plain.html">Buy</a></div><div><div>Juicer</div><div>79 €</div><a href="plain.html">Buy</a></div><div><div>Grinder</div><div>45 €</div><a href="plain.html">Buy</a></div></div></body></html>"#,
        r#"Kettle
29 €
Buy
Toaster
35 €
Buy
Blender
59 €
Buy
Juicer
79 €
Buy
Grinder
45 €
Buy"#,
    ),
    (
        r#"footer"#,
        r#"<html><head><meta charset="utf-8"><title>Footer</title><style>body{font:16px sans-serif;width:720px}.row{display:flex;gap:8px}.row>div{display:flex;flex-direction:column;width:120px}.gone{visibility:hidden}.run>div{display:inline-block;vertical-align:top;width:120px}.run>div>*{display:block}.weeks{display:flex;gap:24px}.cards{display:grid;grid-template-columns:repeat(3,200px);gap:12px}.narrow>div{width:40px}</style></head><body><div class="row"><div><div>Company</div><a href="plain.html">About</a><a href="plain.html">Careers</a></div><div><div>Help</div><a href="plain.html">Contact</a><a href="plain.html">FAQ</a></div><div><div>Legal</div><a href="plain.html">Privacy</a><a href="plain.html">Terms</a></div></div></body></html>"#,
        r#"Company
About
Careers
Help
Contact
FAQ
Legal
Privacy
Terms"#,
    ),
    (
        r#"plans"#,
        r#"<html><head><meta charset="utf-8"><title>Plans</title><style>body{font:16px sans-serif;width:720px}.row{display:flex;gap:8px}.row>div{display:flex;flex-direction:column;width:120px}.gone{visibility:hidden}.run>div{display:inline-block;vertical-align:top;width:120px}.run>div>*{display:block}.weeks{display:flex;gap:24px}.cards{display:grid;grid-template-columns:repeat(3,200px);gap:12px}.narrow>div{width:40px}</style></head><body><div class="row"><div><div>Basic</div><div>$9 / month</div><div>10 GB</div></div><div><div>Pro</div><div>$29 / month</div><div>100 GB</div></div><div><div>Team</div><div>$99 / month</div><div>1 TB</div></div></div></body></html>"#,
        r#"Basic
$9 / month
10 GB
Pro
$29 / month
100 GB
Team
$99 / month
1 TB"#,
    ),
    (
        r#"addresses"#,
        r#"<html><head><meta charset="utf-8"><title>Addresses</title><style>body{font:16px sans-serif;width:720px}.row{display:flex;gap:8px}.row>div{display:flex;flex-direction:column;width:120px}.gone{visibility:hidden}.run>div{display:inline-block;vertical-align:top;width:120px}.run>div>*{display:block}.weeks{display:flex;gap:24px}.cards{display:grid;grid-template-columns:repeat(3,200px);gap:12px}.narrow>div{width:40px}</style></head><body><div class="row"><div><div>Anna Smith</div><div>Bob Jones</div><div>12 Main St</div></div><div><div>Carol White</div><div>3 High St</div><div>Leeds</div></div></div></body></html>"#,
        r#"Anna Smith
Bob Jones
12 Main St
Carol White
3 High St
Leeds"#,
    ),
    (
        r#"long-and-spaced-values"#,
        r#"<html><head><meta charset="utf-8"><title>Long values</title><style>body{font:16px sans-serif;width:720px}.row{display:flex;gap:8px}.row>div{display:flex;flex-direction:column;width:120px}.gone{visibility:hidden}.run>div{display:inline-block;vertical-align:top;width:120px}.run>div>*{display:block}.weeks{display:flex;gap:24px}.cards{display:grid;grid-template-columns:repeat(3,200px);gap:12px}.narrow>div{width:40px}</style></head><body><div class="row"><div><button type="button">07:40</button><button type="button">08:00</button></div><div><button type="button">09:00</button><button type="button">09:20</button></div><div><div>No appointments available this week</div></div></div><div class="row"><div><button type="button">10:00 AM</button><button type="button">10:20 AM</button></div><div><button type="button">11:00 AM</button><button type="button">11:20 AM</button></div></div></body></html>"#,
        r#"07:40
08:00
09:00
09:20
No appointments available this week
10:00 AM
10:20 AM
11:00 AM
11:20 AM"#,
    ),
    (
        r#"wrapped-values"#,
        r#"<html><head><meta charset="utf-8"><title>Wrapped values</title><style>body{font:16px sans-serif;width:720px}.row{display:flex;gap:8px}.row>div{display:flex;flex-direction:column;width:120px}.gone{visibility:hidden}.run>div{display:inline-block;vertical-align:top;width:120px}.run>div>*{display:block}.weeks{display:flex;gap:24px}.cards{display:grid;grid-template-columns:repeat(3,200px);gap:12px}.narrow>div{width:40px}</style></head><body><div class="row narrow"><div><div>07:40-08:20</div></div><div><div>09:00-09:40</div></div></div></body></html>"#,
        r#"07:40-08:20
09:00-09:40"#,
    ),
    (
        r#"reordered"#,
        r#"<html><head><meta charset="utf-8"><title>Reordered</title><style>body{font:16px sans-serif;width:720px}.row{display:flex;gap:8px}.row>div{display:flex;flex-direction:column;width:120px}.gone{visibility:hidden}.run>div{display:inline-block;vertical-align:top;width:120px}.run>div>*{display:block}.weeks{display:flex;gap:24px}.cards{display:grid;grid-template-columns:repeat(3,200px);gap:12px}.narrow>div{width:40px}</style></head><body><div class="row" style="flex-direction:row-reverse"><div><button type="button">07:40</button><button type="button">08:00</button></div><div><button type="button">09:00</button><button type="button">09:20</button></div></div><div class="row"><div style="order:2"><button type="button">10:00</button><button type="button">10:20</button></div><div style="order:1"><button type="button">11:00</button><button type="button">11:20</button></div></div></body></html>"#,
        r#"07:40
08:00
09:00
09:20
10:00
10:20
11:00
11:20"#,
    ),
];
const FORMAT_BAR_PAGE: &str = r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Note formatting</title><style>
body{font-family:sans-serif;margin:2rem}
.choices{display:flex;flex-wrap:wrap;gap:4px;max-width:340px;margin:1rem 0}
.choice{cursor:pointer;display:flex;align-items:center;justify-content:center}
.choice.chosen{outline:2px solid #111;outline-offset:1px}
.swatch{width:22px;height:22px;border-radius:4px}
.icon{width:26px;height:26px;background:#f3f3f3;border-radius:4px}
.icon svg{width:18px;height:18px;fill:none;stroke:#222;stroke-width:2}
.format{all:unset;width:22px;height:22px;font-size:13px;text-align:center;
background:#f3f3f3;border-radius:3px;cursor:pointer}
</style></head><body><h1>Note formatting</h1><p>Format the selected note.</p><form id="choose" action="/format-bar" method="post"><div class="choices"><button type="button" class="choice format" data-id="f01" aria-label="Strikethrough">S</button><button type="button" class="choice format" data-id="f02" aria-label="Underline">U</button><button type="button" class="choice format" data-id="f03" aria-label="Inline code">&lt;&gt;</button><button type="button" class="choice format" data-id="f04" aria-label="Redo">↷</button><button type="button" class="choice format" data-id="f05" aria-label="Link">🔗</button><button type="button" class="choice format" data-id="f06" aria-label="Italic">I</button><button type="button" class="choice format" data-id="f07" aria-label="Align left">⇤</button><button type="button" class="choice format" data-id="f08" aria-label="Bulleted list">•</button><button type="button" class="choice format" data-id="f09" aria-label="Quote">❝</button><button type="button" class="choice format" data-id="f10" aria-label="Align right">⇥</button><button type="button" class="choice format" data-id="f11" aria-label="Undo">↶</button><button type="button" class="choice format" data-id="f12" aria-label="Numbered list">1.</button><button type="button" class="choice format" data-id="f13" aria-label="Bold">B</button><button type="button" class="choice format" data-id="f14" aria-label="Subscript">x₂</button><button type="button" class="choice format" data-id="f15" aria-label="Superscript">x²</button><button type="button" class="choice format" data-id="f16" aria-label="Align centre">↔</button></div><input type="hidden" name="pick"><input type="hidden" name="picks"><button type="submit">Save</button></form><script>
const form = document.getElementById('choose');
for (const choice of form.querySelectorAll('.choice')) {
  choice.addEventListener('click', () => {
    form.querySelectorAll('.choice').forEach((other) =>
      other.classList.toggle('chosen', other === choice));
    form.elements.pick.value = choice.dataset.id;
    const picks = form.elements.picks;
    picks.value = picks.value ? `${picks.value},${choice.dataset.id}` : choice.dataset.id;
  });
}
</script></body></html>"#;
