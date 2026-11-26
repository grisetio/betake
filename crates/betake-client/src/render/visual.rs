use betake_protocol::{JsonString, Object, Value};

use super::{Invalid, Rendered, integers, mappings, non_empty, pixel_box, quoted};
use crate::number::{Int, Number, general};
use crate::python::{
    boolean, equals_text, get, has, integer, is_none, list, number, optional_string, string,
};
use crate::streams::Streams;
use crate::text::{Text, text};

const DOCUMENT_KIND: &str = "document";

fn real(value: &Value) -> Option<f64> {
    number(value).as_ref().and_then(Number::to_float)
}

fn turn(degrees: f64) -> String {
    let direction = if degrees >= 0.0 {
        "clockwise"
    } else {
        "anticlockwise"
    };
    format!("{}° {direction}", general(degrees.abs()))
}

pub(super) fn render_saved(result: &Object, streams: &mut Streams) -> Rendered {
    let media = get(result, "kind");
    let (Some(path), Some(name), Some(kind), Some(size)) = (
        string(get(result, "path")),
        string(get(result, "name")),
        string(get(result, "type")),
        integer(get(result, "size")),
    ) else {
        return Err(Invalid::Saved);
    };
    let saved = text!(
        "saved: ",
        path,
        quoted(Some(name)),
        " ",
        kind,
        " ",
        size,
        " bytes\n"
    );
    if equals_text(media, DOCUMENT_KIND)
        && let Some(final_url) = string(get(result, "final_url"))
    {
        streams.out(&saved);
        streams.out(&text!(DOCUMENT_KIND, " from ", final_url, "\n"));
        return Ok(());
    }
    let (Some(media), Some(source), Some(loaded)) = (
        string(media),
        optional_string(get(result, "source")),
        boolean(get(result, "loaded")),
    ) else {
        return Err(Invalid::Saved);
    };
    streams.out(&saved);
    let origin = match source {
        Some(source) => text!("from ", source),
        None if Text::from(media).is("canvas") => Text::from("as drawn"),
        None => Text::from("from the page's markup"),
    };
    let note = if loaded { "; loaded for this save" } else { "" };
    streams.out(&text!(media, " ", origin, note, "\n"));
    Ok(())
}

fn enlarged_region(result: &Object) -> Result<Option<([Int; 4], f64)>, Invalid> {
    let (region, enlarged) = (get(result, "region"), get(result, "enlarged"));
    match (is_none(region), is_none(enlarged)) {
        (true, true) => Ok(None),
        (false, false) => integers::<4>(region)
            .zip(real(enlarged))
            .map(Some)
            .ok_or(Invalid::Image),
        (true, false) | (false, true) => Err(Invalid::Image),
    }
}

fn image_summary(
    result: &Object,
    public_ref: Option<&JsonString>,
    zoom: &Number,
) -> Result<Text, Invalid> {
    let points = public_ref.map_or_else(
        || Text::from("points without a ref"),
        |public_ref| text!("points and offsets for ", public_ref),
    );
    let Some(([x, y, width, height], enlarged)) = enlarged_region(result)? else {
        let scaled = if zoom.is_one() {
            String::new()
        } else {
            let zoom = zoom.to_float().ok_or(Invalid::Image)?;
            format!(" at {}x the page's size", general(zoom))
        };
        let region_syntax = public_ref.map_or_else(
            || Text::from("look --region"),
            |public_ref| text!("look ", public_ref, " --region"),
        );
        let shown = public_ref
            .and_then(non_empty)
            .map_or_else(|| Text::from("the page"), Text::from);
        return Ok(text!(
            "plain look of ",
            shown,
            scaled,
            "; ",
            points,
            " and ",
            region_syntax,
            " use this image's pixels\n"
        ));
    };
    let plain = public_ref.map_or_else(
        || Text::from("the page's plain look"),
        |public_ref| text!(public_ref, "'s plain look"),
    );
    Ok(text!(
        "region ",
        x,
        ",",
        y,
        ",",
        width,
        ",",
        height,
        " of ",
        plain,
        ", enlarged ",
        general(enlarged),
        "x; ",
        points,
        " use this image's pixels; --region still uses the plain look's pixels\n"
    ))
}

pub(super) fn render_image(result: &Object, streams: &mut Streams) -> Rendered {
    let (Some(path), Some(width), Some(height), Some(zoom), Some(public_ref)) = (
        string(get(result, "path")),
        integer(get(result, "width")),
        integer(get(result, "height")),
        number(get(result, "zoom")),
        optional_string(get(result, "ref")),
    ) else {
        return Err(Invalid::Image);
    };
    let summary = image_summary(result, public_ref, &zoom)?;
    streams.out(&text!(path, "\n"));
    streams.out(&text!("image ", width, "x", height, ": ", summary));
    for row in mappings(result, "refs")? {
        let (Some(listed), Some(role), Some(name), Some([x, y, box_width, box_height])) = (
            string(get(row, "ref")),
            string(get(row, "role")),
            optional_string(get(row, "name")),
            integers::<4>(get(row, "box")),
        ) else {
            return Err(Invalid::Image);
        };
        streams.out(&text!(
            listed,
            " ",
            role,
            quoted(name),
            " at ",
            x,
            ",",
            y,
            " size ",
            box_width,
            "x",
            box_height,
            "\n"
        ));
    }
    Ok(())
}

fn match_text(found: &Object, centre: &str, x: &Int, y: &Int) -> Result<String, Invalid> {
    let [found_x, found_y, _, _] = pixel_box(get(found, "box"))?;
    let score = real(get(found, "score")).ok_or(Invalid::Match)?;
    if !has(found, "turned") {
        return Ok(format!(
            "at {found_x},{found_y}, centre {centre}, offset {},{} from the box, score {}",
            found_x.minus(x),
            found_y.minus(y),
            general(score)
        ));
    }
    let (Some(turned), Some(scale), Some(standout)) = (
        real(get(found, "turned")),
        real(get(found, "scale")),
        real(get(found, "standout")),
    ) else {
        return Err(Invalid::Match);
    };
    Ok(format!(
        "centre {centre}, turned {}, {}x the box's size, score {}, stands out {}",
        turn(turned),
        general(scale),
        general(score),
        general(standout)
    ))
}

pub(super) fn render_image_matches(result: &Object, streams: &mut Streams) -> Rendered {
    let templates = mappings(result, "templates")?;
    let several = templates.len() > 1;
    if several {
        streams.out(&Text::from("in pixels of the latest look:\n"));
    }
    let mut centres: Vec<Vec<String>> = Vec::new();
    for (index, template) in templates.iter().enumerate() {
        let [x, y, width, height] = pixel_box(get(template, "box"))?;
        streams.out(&if several {
            text!(
                "box ",
                index + 1,
                " at ",
                x,
                ",",
                y,
                " size ",
                width,
                "x",
                height,
                "\n"
            )
        } else {
            text!(
                "in pixels of the latest look: box at ",
                x,
                ",",
                y,
                " size ",
                width,
                "x",
                height,
                "\n"
            )
        });
        let matches = mappings(template, "matches")?;
        if matches.is_empty() {
            streams.out(&Text::from("nothing else matches the box\n"));
        }
        let mut places = Vec::new();
        for (rank, found) in matches.iter().enumerate() {
            let [found_x, found_y, found_width, found_height] = pixel_box(get(found, "box"))?;
            let centre = format!(
                "{},{}",
                found_x.plus(&found_width.floor_half()),
                found_y.plus(&found_height.floor_half())
            );
            let line = match_text(found, &centre, &x, &y);
            places.push(centre);
            streams.out(&text!(rank + 1, ". ", line?, "\n"));
        }
        centres.push(places);
    }
    let picks = get(result, "picks");
    if is_none(picks) {
        return Ok(());
    }
    let picks = list(picks)
        .filter(|picks| picks.len() == centres.len())
        .ok_or(Invalid::Match)?;
    let chosen: Vec<&str> = picks
        .iter()
        .zip(&centres)
        .map(|(index, places)| {
            let index = integer(index)?.to_string().parse::<usize>().ok()?;
            places.get(index).map(String::as_str)
        })
        .collect::<Option<_>>()
        .ok_or(Invalid::Match)?;
    streams.out(&text!(
        "best distinct places, in box order: ",
        chosen.join("; "),
        "\n"
    ));
    Ok(())
}

pub(super) fn render_round_turns(result: &Object, streams: &mut Streams) -> Rendered {
    let centre = list(get(result, "centre")).ok_or(Invalid::Orient)?;
    let (Some(&[x, y]), Some(radius)) = (
        centre
            .iter()
            .map(real)
            .collect::<Option<Vec<f64>>>()
            .as_deref(),
        real(get(result, "radius")),
    ) else {
        return Err(Invalid::Orient);
    };
    streams.out(&text!(
        "in pixels of the latest look, round part centred ",
        general(x),
        ",",
        general(y),
        " radius ",
        general(radius),
        "\n"
    ));
    let turns = mappings(result, "turns")?;
    if turns.is_empty() {
        streams.out(&Text::from(
            "no picture around the part to compare; box the round part snugly where picture surrounds it\n",
        ));
        return Ok(());
    }
    let stands_out = boolean(get(result, "stands_out")).ok_or(Invalid::Orient)?;
    for (rank, turned) in turns.iter().enumerate() {
        let degrees = real(get(turned, "turned")).ok_or(Invalid::Orient)?;
        let verdict = match (rank, stands_out) {
            (0, true) => ", stands out",
            (0, false) => ", close call",
            (_, _) => "",
        };
        streams.out(&text!(rank + 1, ". turn ", turn(degrees), verdict, "\n"));
    }
    Ok(())
}

pub(super) fn change_text(result: &Object) -> Result<String, Invalid> {
    let moved = list(get(result, "moved")).ok_or(Invalid::Change)?;
    let (Some(&[dx, dy]), Some(turned), Some(move_score), Some(turn_score)) = (
        moved
            .iter()
            .map(real)
            .collect::<Option<Vec<f64>>>()
            .as_deref(),
        real(get(result, "turned")),
        real(get(result, "move_score")),
        real(get(result, "turn_score")),
    ) else {
        return Err(Invalid::Change);
    };
    Ok(format!(
        "shifted {},{} (score {}) and turned {} (score {})",
        general(dx),
        general(dy),
        general(move_score),
        turn(turned),
        general(turn_score)
    ))
}

pub(super) fn render_image_change(result: &Object, streams: &mut Streams) -> Rendered {
    let [x, y, width, height] = pixel_box(get(result, "box"))?;
    streams.out(&text!(
        "in pixels of the latest look, since the previous look showing it, box at ",
        x,
        ",",
        y,
        " size ",
        width,
        "x",
        height,
        " ",
        change_text(result)?,
        "\n"
    ));
    Ok(())
}
