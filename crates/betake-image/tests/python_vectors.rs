use std::collections::HashMap;
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use betake_image::{
    Change, Clickable, CropArea, ImageError, LookPlan, LookScope, LooseMatch, MAX_IMAGE_PIXELS,
    Match, PixelBox, Point, ROUND_CLEAR_LEAD, ScaleOptions, View, ViewBox, change_across,
    change_between, change_of_pixels, colour_plane, decode_gray, decode_rgb, distinct_picks,
    gray_crop, gray_plane, ink_weight, look_zoom, loose_matches, matches_in, round_part,
    scale_view,
};
use betake_observation::{
    DEFAULT_CONTENT_BYTES, ElementTarget, Extent, HeldRefs, Mode, ObservedPage, PageSnapshot, Ref,
    RefNumbers, RefTable, Scope, SnapshotDocument, SnapshotEntry, SnapshotNode, SnapshotRequest,
    prepare_snapshot, survey,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("image")
}

fn read_json(name: &str) -> Result<Value, String> {
    let path = fixtures_dir().join(name);
    let text = fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))
}

fn read_input(name: &str) -> Result<Vec<u8>, String> {
    let path = fixtures_dir().join("inputs").join(name);
    fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))
}

fn field<'a>(obj: &'a Value, key: &str) -> Result<&'a Value, String> {
    obj.get(key)
        .ok_or_else(|| format!("missing field {key} in {obj}"))
}

fn as_str<'a>(val: &'a Value, ctx: &str) -> Result<&'a str, String> {
    val.as_str()
        .ok_or_else(|| format!("expected string at {ctx}, got {val}"))
}

fn as_opt_str<'a>(val: &'a Value, ctx: &str) -> Result<Option<&'a str>, String> {
    if val.is_null() {
        Ok(None)
    } else {
        as_str(val, ctx).map(Some)
    }
}

fn as_f64(val: &Value, ctx: &str) -> Result<f64, String> {
    val.as_f64()
        .ok_or_else(|| format!("expected number at {ctx}, got {val}"))
}

fn as_i64(val: &Value, ctx: &str) -> Result<i64, String> {
    val.as_i64()
        .ok_or_else(|| format!("expected i64 at {ctx}, got {val}"))
}

fn as_u32(val: &Value, ctx: &str) -> Result<u32, String> {
    let n = val
        .as_u64()
        .ok_or_else(|| format!("expected u64 at {ctx}, got {val}"))?;
    u32::try_from(n).map_err(|e| format!("u32 overflow at {ctx}: {e}"))
}

fn as_usize(val: &Value, ctx: &str) -> Result<usize, String> {
    let n = val
        .as_u64()
        .ok_or_else(|| format!("expected u64 at {ctx}, got {val}"))?;
    usize::try_from(n).map_err(|e| format!("usize overflow at {ctx}: {e}"))
}

fn as_bool(val: &Value, ctx: &str) -> Result<bool, String> {
    val.as_bool()
        .ok_or_else(|| format!("expected bool at {ctx}, got {val}"))
}

fn as_array<'a>(val: &'a Value, ctx: &str) -> Result<&'a [Value], String> {
    val.as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("expected array at {ctx}, got {val}"))
}

fn parse_pixel_box(val: &Value, ctx: &str) -> Result<PixelBox, String> {
    let items = as_array(val, ctx)?;
    if items.len() != 4 {
        return Err(format!("expected 4 items for box at {ctx}"));
    }
    Ok(PixelBox::new(
        as_i64(&items[0], ctx)?,
        as_i64(&items[1], ctx)?,
        as_i64(&items[2], ctx)?,
        as_i64(&items[3], ctx)?,
    ))
}

fn parse_view_box(val: &Value, ctx: &str) -> Result<ViewBox, String> {
    let items = as_array(val, ctx)?;
    if items.len() != 4 {
        return Err(format!("expected 4 items for view box at {ctx}"));
    }
    Ok(ViewBox {
        x: as_f64(&items[0], ctx)?,
        y: as_f64(&items[1], ctx)?,
        width: as_f64(&items[2], ctx)?,
        height: as_f64(&items[3], ctx)?,
    })
}

fn parse_opt_view_box(val: &Value, ctx: &str) -> Result<Option<ViewBox>, String> {
    if val.is_null() {
        Ok(None)
    } else {
        parse_view_box(val, ctx).map(Some)
    }
}

fn parse_point(val: &Value, ctx: &str) -> Result<Point, String> {
    let items = as_array(val, ctx)?;
    if items.len() != 2 {
        return Err(format!("expected 2 items for point at {ctx}"));
    }
    Ok(Point {
        x: as_f64(&items[0], ctx)?,
        y: as_f64(&items[1], ctx)?,
    })
}

fn parse_crop_area(val: &Value, ctx: &str) -> Result<CropArea, String> {
    let items = as_array(val, ctx)?;
    if items.len() != 4 {
        return Err(format!("expected 4 items for crop area at {ctx}"));
    }
    Ok(CropArea {
        left: as_f64(&items[0], ctx)?,
        top: as_f64(&items[1], ctx)?,
        width: as_f64(&items[2], ctx)?,
        height: as_f64(&items[3], ctx)?,
    })
}

fn assert_close(actual: f64, expected: f64, tol: f64, label: &str) -> Result<(), String> {
    let diff = (actual - expected).abs();
    if diff.is_nan() || diff > tol {
        return Err(format!(
            "{label}: actual={actual} expected={expected} diff={diff} > tol={tol}"
        ));
    }
    Ok(())
}

fn assert_view_box_eq(actual: ViewBox, expected: ViewBox, label: &str) -> Result<(), String> {
    assert_close(actual.x, expected.x, 1e-12, &format!("{label}.x"))?;
    assert_close(actual.y, expected.y, 1e-12, &format!("{label}.y"))?;
    assert_close(
        actual.width,
        expected.width,
        1e-12,
        &format!("{label}.width"),
    )?;
    assert_close(
        actual.height,
        expected.height,
        1e-12,
        &format!("{label}.height"),
    )?;
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn rgb_sha256_hex(png: &[u8]) -> Result<String, String> {
    let rgb = decode_rgb(png).map_err(|e| format!("decode written png: {e}"))?;
    Ok(sha256_hex(&rgb.data))
}

fn python_round(value: f64, digits: usize) -> Result<f64, String> {
    format!("{value:.digits$}")
        .parse()
        .map_err(|e| format!("round {value}: {e}"))
}

fn python_round_int(value: f64) -> i64 {
    value.round_ties_even() as i64
}

fn assert_shown(actual: &Value, expected: &Value, label: &str) -> Result<(), String> {
    let shown = field(expected, "shown")?;
    if actual != shown {
        return Err(format!("{label}.shown: actual={actual} expected={shown}"));
    }
    Ok(())
}

fn box_shown(bounds: PixelBox) -> Value {
    json!([bounds.x, bounds.y, bounds.width, bounds.height])
}

fn match_shown(found: &Match) -> Result<Value, String> {
    Ok(json!({
        "box": box_shown(found.bounds),
        "score": python_round(found.score, 2)?,
    }))
}

fn loose_match_shown(found: &LooseMatch) -> Result<Value, String> {
    Ok(json!({
        "box": box_shown(found.bounds),
        "score": python_round(found.score, 2)?,
        "standout": python_round(found.standout, 1)?,
        "turned": python_round_int(found.degrees),
        "scale": python_round(found.scale, 2)?,
    }))
}

fn change_shown(found: Change) -> Result<Value, String> {
    Ok(json!({
        "moved": [python_round(found.dx / 1.0, 1)?, python_round(found.dy / 1.0, 1)?],
        "move_score": python_round(found.shift_score, 2)?,
        "turned": python_round(found.degrees, 1)?,
        "turn_score": python_round(found.turn_score, 2)?,
    }))
}

fn round_part_shown(part: &betake_image::RoundPart) -> Result<Value, String> {
    let turns = part
        .turns
        .iter()
        .map(|turn| {
            Ok(json!({
                "turned": python_round_int(turn.degrees),
                "score": python_round(turn.score, 2)?,
            }))
        })
        .collect::<Result<Vec<Value>, String>>()?;
    let mut shown = json!({
        "centre": [python_round_int(part.x), python_round_int(part.y)],
        "radius": python_round_int(part.radius),
        "turns": turns,
    });
    if !part.turns.is_empty()
        && let Some(object) = shown.as_object_mut()
    {
        object.insert("lead".to_owned(), json!(python_round(part.lead, 2)?));
        object.insert(
            "stands_out".to_owned(),
            json!(part.lead >= ROUND_CLEAR_LEAD),
        );
    }
    Ok(shown)
}

fn pillow_error(error: &ImageError) -> Option<&'static str> {
    match error {
        ImageError::Unidentified => Some("UnidentifiedImageError"),
        ImageError::DecompressionBomb { .. } => Some("DecompressionBombError"),
        ImageError::Decode(_) => Some("OSError"),
        ImageError::Encode(_)
        | ImageError::TooLarge
        | ImageError::InvalidDimensions
        | ImageError::InvalidCrop
        | ImageError::InvalidBox
        | ImageError::ShapeMismatch
        | ImageError::MismatchedViewCounts
        | ImageError::NonFinite
        | ImageError::Fft(_)
        | ImageError::Observation(_) => None,
    }
}

fn parse_ref(text: &str) -> Result<Ref, String> {
    Ref::parse(text).map_err(|e| format!("invalid ref {text}: {e}"))
}

fn assert_change(actual: Change, expected: &Value, tol: &Value, name: &str) -> Result<(), String> {
    assert_close(
        actual.dx,
        as_f64(field(expected, "dx")?, name)?,
        as_f64(field(tol, "dx")?, "tol.dx")?,
        &format!("{name}.dx"),
    )?;
    assert_close(
        actual.dy,
        as_f64(field(expected, "dy")?, name)?,
        as_f64(field(tol, "dy")?, "tol.dy")?,
        &format!("{name}.dy"),
    )?;
    assert_close(
        actual.shift_score,
        as_f64(field(expected, "shift_score")?, name)?,
        as_f64(field(tol, "shift_score")?, "tol.shift_score")?,
        &format!("{name}.shift_score"),
    )?;
    assert_close(
        actual.degrees,
        as_f64(field(expected, "degrees")?, name)?,
        as_f64(field(tol, "degrees")?, "tol.degrees")?,
        &format!("{name}.degrees"),
    )?;
    assert_close(
        actual.turn_score,
        as_f64(field(expected, "turn_score")?, name)?,
        as_f64(field(tol, "turn_score")?, "tol.turn_score")?,
        &format!("{name}.turn_score"),
    )?;
    assert_shown(&change_shown(actual)?, expected, name)
}

fn assert_loose_groups(
    actual: &[Vec<LooseMatch>],
    expected_val: &Value,
    tol: &Value,
    name: &str,
) -> Result<(), String> {
    let exp_groups = as_array(expected_val, name)?;
    if actual.len() != exp_groups.len() {
        return Err(format!(
            "{name}: group count {} != {}",
            actual.len(),
            exp_groups.len()
        ));
    }
    let score_tol = as_f64(field(tol, "score")?, "tol.score")?;
    let standout_tol = as_f64(field(tol, "standout")?, "tol.standout")?;
    let deg_tol = as_f64(field(tol, "degrees")?, "tol.degrees")?;
    let scale_tol = as_f64(field(tol, "scale")?, "tol.scale")?;

    for (gi, (act_group, exp_group_val)) in actual.iter().zip(exp_groups).enumerate() {
        let exp_group = as_array(exp_group_val, name)?;
        if act_group.len() != exp_group.len() {
            return Err(format!(
                "{name}[{gi}]: match count {} != {}",
                act_group.len(),
                exp_group.len()
            ));
        }
        for (mi, (act, exp)) in act_group.iter().zip(exp_group).enumerate() {
            let ctx = format!("{name}[{gi}][{mi}]");
            let exp_box = parse_pixel_box(field(exp, "box")?, &ctx)?;
            if act.bounds != exp_box {
                return Err(format!(
                    "{ctx}.box: actual={:?} expected={:?}",
                    act.bounds, exp_box
                ));
            }
            assert_close(
                act.score,
                as_f64(field(exp, "score")?, &ctx)?,
                score_tol,
                &format!("{ctx}.score"),
            )?;
            assert_close(
                act.standout,
                as_f64(field(exp, "standout")?, &ctx)?,
                standout_tol,
                &format!("{ctx}.standout"),
            )?;
            assert_close(
                act.degrees,
                as_f64(field(exp, "degrees")?, &ctx)?,
                deg_tol,
                &format!("{ctx}.degrees"),
            )?;
            assert_close(
                act.scale,
                as_f64(field(exp, "scale")?, &ctx)?,
                scale_tol,
                &format!("{ctx}.scale"),
            )?;
            assert_shown(&loose_match_shown(act)?, exp, &ctx)?;
        }
    }
    Ok(())
}

fn check_loose_tally(tally_name: &str) -> Result<(), String> {
    let data = read_json("loose-match.json")?;
    let tol = field(&data, "tolerances")?;
    let tallies = as_array(field(&data, "tallies")?, "tallies")?;
    let tally = tallies
        .iter()
        .find(|entry| entry.get("name").and_then(Value::as_str) == Some(tally_name))
        .ok_or_else(|| format!("missing tally {tally_name}"))?;

    let min_hits = as_usize(field(tally, "min_hits")?, tally_name)?;
    let min_together = as_usize(field(tally, "min_together")?, tally_name)?;
    let expected_hits = as_usize(field(tally, "expected_hits")?, tally_name)?;
    let expected_together = as_usize(field(tally, "expected_together")?, tally_name)?;

    let mut total_hits = 0_usize;
    let mut total_together = 0_usize;

    for case in as_array(field(tally, "cases")?, tally_name)? {
        let seed = as_i64(field(case, "seed")?, tally_name)?;
        let label = format!("{tally_name}-seed-{seed}");
        let bytes = read_input(as_str(field(case, "input")?, &label)?)?;
        let templates: Vec<PixelBox> = as_array(field(case, "templates")?, &label)?
            .iter()
            .map(|item| parse_pixel_box(item, &label))
            .collect::<Result<_, _>>()?;
        let area = parse_pixel_box(field(case, "area")?, &label)?;
        let limit = as_usize(field(case, "limit")?, &label)?;

        let found = loose_matches(&bytes, &templates, area, limit)
            .map_err(|e| format!("{label}: loose_matches failed: {e}"))?;
        assert_loose_groups(&found, field(case, "expected")?, tol, &label)?;

        let picks = distinct_picks(&found);
        let exp_picks_val = field(case, "expected_picks")?;
        let exp_picks: Option<Vec<usize>> = if exp_picks_val.is_null() {
            None
        } else {
            Some(
                as_array(exp_picks_val, &label)?
                    .iter()
                    .map(|v| as_usize(v, &label))
                    .collect::<Result<_, _>>()?,
            )
        };
        if picks != exp_picks {
            return Err(format!(
                "{label}.picks: actual={picks:?} expected={exp_picks:?}"
            ));
        }

        let places: Vec<(f64, f64)> = as_array(field(case, "places")?, &label)?
            .iter()
            .map(|p| {
                let pt = parse_point(p, &label)?;
                Ok((pt.x, pt.y))
            })
            .collect::<Result<_, String>>()?;
        let centre = |m: &LooseMatch| {
            (
                m.bounds.x as f64 + m.bounds.width as f64 / 2.0,
                m.bounds.y as f64 + m.bounds.height as f64 / 2.0,
            )
        };
        let hits = found
            .iter()
            .zip(&places)
            .filter(|(group, place)| {
                let (px, py) = **place;
                group.first().is_some_and(|m| {
                    let (cx, cy) = centre(m);
                    (cx - px).hypot(cy - py) < 12.0
                })
            })
            .count();
        let together = picks.as_ref().is_some_and(|chosen| {
            found
                .iter()
                .zip(chosen)
                .zip(&places)
                .all(|((group, &idx), &(px, py))| {
                    let (cx, cy) = centre(&group[idx]);
                    (cx - px).hypot(cy - py) < 12.0
                })
        });
        total_hits += hits;
        if together {
            total_together += 1;
        }
    }

    if total_hits != expected_hits || total_hits < min_hits {
        return Err(format!(
            "{tally_name}: hits={total_hits} expected={expected_hits} min={min_hits}"
        ));
    }
    if total_together != expected_together || total_together < min_together {
        return Err(format!(
            "{tally_name}: together={total_together} expected={expected_together} min={min_together}"
        ));
    }
    Ok(())
}

fn assert_round_part(
    actual: &betake_image::RoundPart,
    expected: &Value,
    tol: &Value,
    name: &str,
) -> Result<(), String> {
    assert_close(
        actual.x,
        as_f64(field(expected, "x")?, name)?,
        as_f64(field(tol, "x")?, "tol.x")?,
        &format!("{name}.x"),
    )?;
    assert_close(
        actual.y,
        as_f64(field(expected, "y")?, name)?,
        as_f64(field(tol, "y")?, "tol.y")?,
        &format!("{name}.y"),
    )?;
    assert_close(
        actual.radius,
        as_f64(field(expected, "radius")?, name)?,
        as_f64(field(tol, "radius")?, "tol.radius")?,
        &format!("{name}.radius"),
    )?;
    assert_close(
        actual.lead,
        as_f64(field(expected, "lead")?, name)?,
        as_f64(field(tol, "lead")?, "tol.lead")?,
        &format!("{name}.lead"),
    )?;
    let exp_turns = as_array(field(expected, "turns")?, name)?;
    if actual.turns.len() != exp_turns.len() {
        return Err(format!(
            "{name}.turns.len: actual={} expected={}",
            actual.turns.len(),
            exp_turns.len()
        ));
    }
    let deg_tol = as_f64(field(tol, "degrees")?, "tol.degrees")?;
    let score_tol = as_f64(field(tol, "score")?, "tol.score")?;
    for (i, (act, exp)) in actual.turns.iter().zip(exp_turns).enumerate() {
        assert_close(
            act.degrees,
            as_f64(field(exp, "degrees")?, name)?,
            deg_tol,
            &format!("{name}.turns[{i}].degrees"),
        )?;
        assert_close(
            act.score,
            as_f64(field(exp, "score")?, name)?,
            score_tol,
            &format!("{name}.turns[{i}].score"),
        )?;
    }
    assert_shown(&round_part_shown(actual)?, expected, name)
}

fn round_miss(found: f64, wanted: f64) -> f64 {
    ((found - wanted + 180.0).rem_euclid(360.0) - 180.0).abs()
}

fn check_round_tally(group_name: &str) -> Result<(), String> {
    let data = read_json("round-part.json")?;
    let tol = field(&data, "tolerances")?;
    let tallies = as_array(field(&data, "tallies")?, "tallies")?;
    let group = tallies
        .iter()
        .find(|entry| entry.get("name").and_then(Value::as_str) == Some(group_name))
        .ok_or_else(|| format!("missing round group {group_name}"))?;

    let min_first = as_usize(field(group, "min_first")?, group_name)?;
    let min_listed = as_usize(field(group, "min_listed")?, group_name)?;
    let expected_first = as_usize(field(group, "expected_first")?, group_name)?;
    let expected_listed = as_usize(field(group, "expected_listed")?, group_name)?;
    let expected_clear = as_usize(field(group, "expected_clear")?, group_name)?;

    let mut first_count = 0_usize;
    let mut listed_count = 0_usize;
    let mut clear_count = 0_usize;

    for case in as_array(field(group, "cases")?, group_name)? {
        let seed = as_i64(field(case, "seed")?, group_name)?;
        let label = format!("{group_name}-seed-{seed}");
        let bytes = read_input(as_str(field(case, "input")?, &label)?)?;
        let bounds = parse_pixel_box(field(case, "box")?, &label)?;
        let limit = as_usize(field(case, "limit")?, &label)?;
        let wanted = as_f64(field(case, "wanted")?, &label)?;

        let part = round_part(&bytes, bounds, limit)
            .map_err(|e| format!("{label}: round_part failed: {e}"))?;
        assert_round_part(&part, field(case, "expected")?, tol, &label)?;

        let first_hit = part
            .turns
            .first()
            .is_some_and(|turn| round_miss(turn.degrees, wanted) <= 5.0);
        let listed_hit = part
            .turns
            .iter()
            .any(|turn| round_miss(turn.degrees, wanted) <= 5.0);
        let clear = !part.turns.is_empty() && part.lead >= ROUND_CLEAR_LEAD;

        if first_hit != as_bool(field(case, "first_hit")?, &label)? {
            return Err(format!("{label}.first_hit mismatch"));
        }
        if listed_hit != as_bool(field(case, "listed_hit")?, &label)? {
            return Err(format!("{label}.listed_hit mismatch"));
        }
        if clear != as_bool(field(case, "clear")?, &label)? {
            return Err(format!("{label}.clear mismatch"));
        }
        if first_hit {
            first_count += 1;
        }
        if listed_hit {
            listed_count += 1;
        }
        if clear {
            clear_count += 1;
        }
    }

    if first_count != expected_first || first_count < min_first {
        return Err(format!(
            "{group_name}: first={first_count} expected={expected_first} min={min_first}"
        ));
    }
    if listed_count != expected_listed || listed_count < min_listed {
        return Err(format!(
            "{group_name}: listed={listed_count} expected={expected_listed} min={min_listed}"
        ));
    }
    if clear_count != expected_clear {
        return Err(format!(
            "{group_name}: clear={clear_count} expected={expected_clear}"
        ));
    }
    Ok(())
}

const DECODED_FORMATS: [&str; 2] = ["PNG", "WEBP"];

#[test]
fn decode_vectors() -> Result<(), String> {
    let data = read_json("decode.json")?;
    if as_i64(field(&data, "max_image_pixels")?, "max_image_pixels")? != MAX_IMAGE_PIXELS as i64 {
        return Err("MAX_IMAGE_PIXELS differs from Pillow's".to_owned());
    }
    for case in as_array(field(&data, "cases")?, "cases")? {
        let name = as_str(field(case, "name")?, "decode.name")?;
        let bytes = read_input(as_str(field(case, "input")?, name)?)?;
        let gray = decode_gray(&bytes);
        let rgb = decode_rgb(&bytes);
        if let Some(error) = case.get("error") {
            let expected = as_str(error, name)?;
            for (label, outcome) in [
                ("gray", gray.map(|_| ()).err()),
                ("rgb", rgb.map(|_| ()).err()),
            ] {
                if outcome.as_ref().and_then(pillow_error) != Some(expected) {
                    return Err(format!(
                        "{name}.{label}: actual={outcome:?} expected={expected}"
                    ));
                }
            }
            continue;
        }
        let format = as_str(field(case, "format")?, name)?;
        if !DECODED_FORMATS.contains(&format) {
            if gray != Err(ImageError::Unidentified) || rgb != Err(ImageError::Unidentified) {
                return Err(format!("{name}: {format} must be refused as unidentified"));
            }
            continue;
        }
        let gray = gray.map_err(|e| format!("{name}: {e}"))?;
        let rgb = rgb.map_err(|e| format!("{name}: {e}"))?;
        let size = (
            as_u32(field(case, "width")?, name)?,
            as_u32(field(case, "height")?, name)?,
        );
        if (gray.width, gray.height) != size || (rgb.width, rgb.height) != size {
            return Err(format!("{name}: size differs from Pillow's {size:?}"));
        }
        for (label, actual) in [("gray", &gray.data), ("rgb", &rgb.data)] {
            let same = match case.get(label) {
                Some(listed) => {
                    let listed: Vec<u64> = as_array(listed, name)?
                        .iter()
                        .filter_map(Value::as_u64)
                        .collect();
                    listed == actual.iter().map(|&p| u64::from(p)).collect::<Vec<_>>()
                }
                None => {
                    sha256_hex(actual) == as_str(field(case, &format!("{label}_sha256"))?, name)?
                }
            };
            if !same {
                return Err(format!("{name}.{label}: pixels differ from Pillow's"));
            }
        }
    }
    Ok(())
}

#[test]
fn scale_view_vectors() -> Result<(), String> {
    let data = read_json("scale-view.json")?;
    for case in as_array(field(&data, "look_zoom")?, "look_zoom")? {
        let width = as_f64(field(case, "width")?, "look_zoom")?;
        let height = as_f64(field(case, "height")?, "look_zoom")?;
        let max_edge = as_u32(field(case, "max_edge")?, "look_zoom")?;
        let max_zoom = as_f64(field(case, "max_zoom")?, "look_zoom")?;
        let zoom_edge = if field(case, "zoom_edge")?.is_null() {
            None
        } else {
            Some(as_u32(field(case, "zoom_edge")?, "look_zoom")?)
        };
        let expected = as_f64(field(case, "expected")?, "look_zoom")?;
        let actual = look_zoom(width, height, max_edge, max_zoom, zoom_edge);
        assert_close(actual, expected, 1e-15, "look_zoom")?;
    }

    for case in as_array(field(&data, "scale_view")?, "scale_view")? {
        let name = as_str(field(case, "name")?, "scale_view.name")?;
        let raw = read_input(as_str(field(case, "input")?, name)?)?;
        let marks: Vec<Option<ViewBox>> = as_array(field(case, "marks")?, name)?
            .iter()
            .map(|item| parse_opt_view_box(item, name))
            .collect::<Result<_, _>>()?;
        let view = View {
            image: raw,
            width: as_u32(field(case, "view_width")?, name)?,
            height: as_u32(field(case, "view_height")?, name)?,
            marks,
            clickables: Vec::new(),
            origin: parse_point(field(case, "origin")?, name)?,
            scroll: parse_point(field(case, "scroll")?, name)?,
            media: Vec::new(),
        };
        let options = ScaleOptions {
            max_edge: as_u32(field(case, "max_edge")?, name)?,
            max_zoom: as_f64(field(case, "max_zoom")?, name)?,
            zoom_edge: if field(case, "zoom_edge")?.is_null() {
                None
            } else {
                Some(as_u32(field(case, "zoom_edge")?, name)?)
            },
        };
        let actual = scale_view(&view, options).map_err(|e| format!("{name}: {e}"))?;
        let expected = field(case, "expected")?;

        if actual.width != as_u32(field(expected, "width")?, name)?
            || actual.height != as_u32(field(expected, "height")?, name)?
        {
            return Err(format!(
                "{name}: size {}x{} != {}x{}",
                actual.width,
                actual.height,
                field(expected, "width")?,
                field(expected, "height")?
            ));
        }
        assert_close(
            actual.page_pixels_per_pixel,
            as_f64(field(expected, "page_pixels_per_pixel")?, name)?,
            1e-15,
            &format!("{name}.page_pixels_per_pixel"),
        )?;
        let exp_origin = parse_point(field(expected, "origin")?, name)?;
        assert_close(
            actual.origin.x,
            exp_origin.x,
            1e-15,
            &format!("{name}.origin.x"),
        )?;
        assert_close(
            actual.origin.y,
            exp_origin.y,
            1e-15,
            &format!("{name}.origin.y"),
        )?;
        let exp_scroll = parse_point(field(expected, "scroll")?, name)?;
        assert_close(
            actual.scroll.x,
            exp_scroll.x,
            1e-15,
            &format!("{name}.scroll.x"),
        )?;
        assert_close(
            actual.scroll.y,
            exp_scroll.y,
            1e-15,
            &format!("{name}.scroll.y"),
        )?;

        let exp_boxes = as_array(field(expected, "boxes")?, name)?;
        if actual.boxes.len() != exp_boxes.len() {
            return Err(format!("{name}: box count mismatch"));
        }
        for (i, (act_b, exp_b_val)) in actual.boxes.iter().zip(exp_boxes).enumerate() {
            let exp_b = parse_opt_view_box(exp_b_val, name)?;
            match (*act_b, exp_b) {
                (None, None) => {}
                (Some(a), Some(e)) => assert_view_box_eq(a, e, &format!("{name}.boxes[{i}]"))?,
                (Some(_), None) | (None, Some(_)) => {
                    return Err(format!("{name}.boxes[{i}]: option mismatch"));
                }
            }
        }

        let actual_hash = rgb_sha256_hex(&actual.png)?;
        let expected_hash = as_str(field(expected, "rgb_sha256")?, name)?;
        if actual_hash != expected_hash {
            return Err(format!(
                "{name}: decoded RGB sha256 mismatch: actual={actual_hash} expected={expected_hash}"
            ));
        }
    }
    Ok(())
}

#[test]
fn look_vectors() -> Result<(), String> {
    let data = read_json("look.json")?;
    for scenario in as_array(field(&data, "scenarios")?, "scenarios")? {
        let name = as_str(field(scenario, "name")?, "scenario.name")?;
        let entries: Vec<SnapshotEntry> = as_array(field(scenario, "nodes")?, name)?
            .iter()
            .map(|node| {
                let target = match as_opt_str(field(node, "target")?, name)? {
                    Some(token) => Some(
                        ElementTarget::new(token).ok_or_else(|| format!("{name}: empty target"))?,
                    ),
                    None => None,
                };
                Ok(SnapshotEntry::Node(SnapshotNode {
                    depth: as_i64(field(node, "depth")?, name)?,
                    role: as_str(field(node, "role")?, name)?.to_owned(),
                    name: as_opt_str(field(node, "name")?, name)?.map(str::to_owned),
                    states: Vec::new(),
                    target,
                    interactive: as_bool(field(node, "interactive")?, name)?,
                }))
            })
            .collect::<Result<_, String>>()?;

        let page = ObservedPage::check(PageSnapshot {
            url: "https://example.test/".to_owned(),
            document: SnapshotDocument { entries },
        })
        .map_err(|e| format!("{name}: invalid page: {e}"))?;

        let mut table = RefTable::default();
        let mut numbers = RefNumbers::default();

        if as_bool(field(scenario, "pre_snapshot")?, name)? {
            let prepared = prepare_snapshot(
                table.token(),
                "tab-1",
                &page,
                &HeldRefs::default(),
                &mut numbers,
                SnapshotRequest {
                    mode: Mode::All,
                    scope: Scope::Page,
                    extent: Extent::Bounded(
                        NonZeroUsize::new(DEFAULT_CONTENT_BYTES)
                            .ok_or_else(|| "zero default bytes".to_owned())?,
                    ),
                },
            )
            .map_err(|e| format!("{name}: prepare_snapshot: {e}"))?;
            table
                .publish(prepared)
                .map_err(|e| format!("{name}: publish: {e}"))?;
        }

        let target_token = as_opt_str(field(scenario, "target")?, name)?;
        let target_ref = match as_opt_str(field(scenario, "target_ref")?, name)? {
            Some(text) => Some(parse_ref(text)?),
            None => None,
        };
        let has_region = !field(scenario, "region")?.is_null();
        let scope = match (target_token.is_some(), has_region) {
            (false, false) => LookScope::Page,
            (false, true) => LookScope::Region,
            (true, false) => LookScope::Element { target_ref },
            (true, true) => LookScope::ElementRegion { target_ref },
        };

        let page_survey = if as_bool(field(scenario, "fail_survey")?, name)? {
            None
        } else {
            let survey_scope = if target_token.is_some() {
                Scope::Element
            } else {
                Scope::Page
            };
            Some(survey(table.token(), &page, survey_scope))
        };

        let plan = LookPlan::from_survey(page_survey.as_ref());
        let expected_capture = field(scenario, "expected_capture")?;
        let exp_marks: Vec<&str> = as_array(field(expected_capture, "marks")?, name)?
            .iter()
            .map(|v| as_str(v, name))
            .collect::<Result<_, _>>()?;
        let act_marks: Vec<String> = plan
            .mark_targets()
            .into_iter()
            .map(|t| t.as_str().to_owned())
            .collect();
        if act_marks != exp_marks {
            return Err(format!(
                "{name}.capture.marks: actual={act_marks:?} expected={exp_marks:?}"
            ));
        }
        let exp_media: Vec<&str> = as_array(field(expected_capture, "media")?, name)?
            .iter()
            .map(|v| as_str(v, name))
            .collect::<Result<_, _>>()?;
        let act_media: Vec<String> = plan
            .media_targets()
            .into_iter()
            .map(|t| t.as_str().to_owned())
            .collect();
        if act_media != exp_media {
            return Err(format!(
                "{name}.capture.media: actual={act_media:?} expected={exp_media:?}"
            ));
        }

        let view_json = field(scenario, "view")?;
        let view_bytes = read_input(as_str(field(view_json, "image")?, name)?)?;
        let view_marks = as_array(field(view_json, "marks")?, name)?
            .iter()
            .map(|v| parse_opt_view_box(v, name))
            .collect::<Result<Vec<_>, _>>()?;
        let view_media = as_array(field(view_json, "media")?, name)?
            .iter()
            .map(|v| parse_opt_view_box(v, name))
            .collect::<Result<Vec<_>, _>>()?;
        let view_clickables = as_array(field(view_json, "clickables")?, name)?
            .iter()
            .map(|item| {
                let target = ElementTarget::new(as_str(field(item, "target")?, name)?)
                    .ok_or_else(|| format!("{name}: empty clickable target"))?;
                Ok(Clickable {
                    target,
                    bounds: parse_view_box(field(item, "box")?, name)?,
                    name: as_opt_str(field(item, "name")?, name)?.map(str::to_owned),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;

        let view = View {
            image: view_bytes,
            width: as_u32(field(view_json, "width")?, name)?,
            height: as_u32(field(view_json, "height")?, name)?,
            marks: view_marks,
            clickables: view_clickables,
            origin: betake_image::PAGE_ORIGIN,
            scroll: betake_image::PAGE_ORIGIN,
            media: view_media,
        };

        let captured = plan
            .after_capture(view, scope)
            .map_err(|e| format!("{name}: after_capture: {e}"))?;
        let attach_targets = captured.attach_targets();
        let held = match table.held_query(&attach_targets) {
            Some(query) => {
                let index_by_target: HashMap<&ElementTarget, i64> = query
                    .known()
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (t, i as i64))
                    .collect();
                let matches: Vec<Option<i64>> = attach_targets
                    .iter()
                    .map(|t| index_by_target.get(t).copied())
                    .collect();
                query.answer(&matches)
            }
            None => HeldRefs::default(),
        };

        let image = captured
            .finish_with_table(&mut table, &mut numbers, &held)
            .map_err(|e| format!("{name}: finish_with_table: {e}"))?;

        let expected = field(scenario, "expected")?;
        if image.width != as_u32(field(expected, "width")?, name)?
            || image.height != as_u32(field(expected, "height")?, name)?
        {
            return Err(format!("{name}: dimensions mismatch"));
        }
        assert_close(
            image.page_pixels_per_pixel,
            as_f64(field(expected, "page_pixels_per_pixel")?, name)?,
            1e-15,
            &format!("{name}.page_pixels_per_pixel"),
        )?;
        let actual_hash = rgb_sha256_hex(&image.png)?;
        let expected_hash = as_str(field(expected, "rgb_sha256")?, name)?;
        if actual_hash != expected_hash {
            return Err(format!(
                "{name}: rgb sha256 mismatch: actual={actual_hash} expected={expected_hash}"
            ));
        }

        let exp_refs = as_array(field(expected, "refs")?, name)?;
        if image.refs.len() != exp_refs.len() {
            return Err(format!(
                "{name}: ref count {} != {}",
                image.refs.len(),
                exp_refs.len()
            ));
        }
        for (i, (act_ref, exp_ref)) in image.refs.iter().zip(exp_refs).enumerate() {
            let ctx = format!("{name}.refs[{i}]");
            if act_ref.reference.to_string() != as_str(field(exp_ref, "ref")?, &ctx)? {
                return Err(format!(
                    "{ctx}.ref: actual={} expected={}",
                    act_ref.reference,
                    field(exp_ref, "ref")?
                ));
            }
            if act_ref.role.as_str() != as_str(field(exp_ref, "role")?, &ctx)? {
                return Err(format!(
                    "{ctx}.role: actual={} expected={}",
                    act_ref.role,
                    field(exp_ref, "role")?
                ));
            }
            if act_ref.name.as_deref() != as_opt_str(field(exp_ref, "name")?, &ctx)? {
                return Err(format!(
                    "{ctx}.name: actual={:?} expected={}",
                    act_ref.name,
                    field(exp_ref, "name")?
                ));
            }
            let exp_box = parse_view_box(field(exp_ref, "box")?, &ctx)?;
            assert_view_box_eq(act_ref.bounds, exp_box, &format!("{ctx}.box"))?;
        }
    }
    Ok(())
}

#[test]
fn match_vectors() -> Result<(), String> {
    let data = read_json("match.json")?;
    let score_tol = as_f64(field(field(&data, "tolerances")?, "score")?, "tol.score")?;

    for case in as_array(field(&data, "matches")?, "matches")? {
        let name = as_str(field(case, "name")?, "match.name")?;
        let bytes = read_input(as_str(field(case, "input")?, name)?)?;
        let template = parse_pixel_box(field(case, "template")?, name)?;
        let area = parse_pixel_box(field(case, "area")?, name)?;
        let limit = as_usize(field(case, "limit")?, name)?;
        let found = matches_in(&bytes, template, area, limit)
            .map_err(|e| format!("{name}: matches_in failed: {e}"))?;

        let exp = as_array(field(case, "expected")?, name)?;
        if found.len() != exp.len() {
            return Err(format!("{name}: len {} != {}", found.len(), exp.len()));
        }
        for (i, (act_m, exp_m)) in found.iter().zip(exp).enumerate() {
            let ctx = format!("{name}[{i}]");
            let exp_box = parse_pixel_box(field(exp_m, "box")?, &ctx)?;
            if act_m.bounds != exp_box {
                return Err(format!(
                    "{ctx}.box: actual={:?} expected={:?}",
                    act_m.bounds, exp_box
                ));
            }
            assert_close(
                act_m.score,
                as_f64(field(exp_m, "score")?, &ctx)?,
                score_tol,
                &format!("{ctx}.score"),
            )?;
            assert_shown(&match_shown(act_m)?, exp_m, &ctx)?;
        }
    }

    for case in as_array(field(&data, "distinct_picks")?, "distinct_picks")? {
        let name = as_str(field(case, "name")?, "picks.name")?;
        let candidates: Vec<Vec<Match>> = as_array(field(case, "candidates")?, name)?
            .iter()
            .map(|group| {
                as_array(group, name)?
                    .iter()
                    .map(|item| {
                        Ok(Match {
                            bounds: parse_pixel_box(field(item, "box")?, name)?,
                            score: as_f64(field(item, "score")?, name)?,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()
            })
            .collect::<Result<Vec<_>, String>>()?;
        let actual = distinct_picks(&candidates);
        let exp_val = field(case, "expected")?;
        let expected: Option<Vec<usize>> = if exp_val.is_null() {
            None
        } else {
            Some(
                as_array(exp_val, name)?
                    .iter()
                    .map(|v| as_usize(v, name))
                    .collect::<Result<_, _>>()?,
            )
        };
        if actual != expected {
            return Err(format!("{name}: actual={actual:?} expected={expected:?}"));
        }
    }
    Ok(())
}

#[test]
fn change_vectors() -> Result<(), String> {
    let data = read_json("change.json")?;
    let tol = field(&data, "tolerances")?;

    for case in as_array(field(&data, "change_between")?, "change_between")? {
        let name = as_str(field(case, "name")?, "change_between.name")?;
        let before = gray_plane(&read_input(as_str(field(case, "before")?, name)?)?)
            .map_err(|e| format!("{name}: {e}"))?;
        let after = gray_plane(&read_input(as_str(field(case, "after")?, name)?)?)
            .map_err(|e| format!("{name}: {e}"))?;
        let actual = change_between(&before, &after).map_err(|e| format!("{name}: {e}"))?;
        assert_change(actual, field(case, "expected")?, tol, name)?;
    }

    for case in as_array(field(&data, "change_across")?, "change_across")? {
        let name = as_str(field(case, "name")?, "change_across.name")?;
        let before_bytes = read_input(as_str(field(case, "before")?, name)?)?;
        let after_bytes = read_input(as_str(field(case, "after")?, name)?)?;
        let before_area = parse_crop_area(field(case, "before_area")?, name)?;
        let after_area = parse_crop_area(field(case, "after_area")?, name)?;
        let size_arr = as_array(field(case, "size")?, name)?;
        if size_arr.len() != 2 {
            return Err(format!("{name}: expected 2 items in size"));
        }
        let size = (as_u32(&size_arr[0], name)?, as_u32(&size_arr[1], name)?);
        let actual = change_across(
            (&before_bytes, before_area),
            (&after_bytes, after_area),
            size,
        )
        .map_err(|e| format!("{name}: {e}"))?;
        assert_change(actual, field(case, "expected")?, tol, name)?;
    }

    for case in as_array(field(&data, "change_of_pixels")?, "change_of_pixels")? {
        let name = as_str(field(case, "name")?, "change_of_pixels.name")?;
        let before_bytes = read_input(as_str(field(case, "before")?, name)?)?;
        let after_bytes = read_input(as_str(field(case, "after")?, name)?)?;
        let actual =
            change_of_pixels(&before_bytes, &after_bytes).map_err(|e| format!("{name}: {e}"))?;
        let exp = field(case, "expected")?;
        match (actual, exp.is_null()) {
            (None, true) => {}
            (Some(ch), false) => assert_change(ch, exp, tol, name)?,
            (Some(_), true) | (None, false) => {
                return Err(format!("{name}: Some/None mismatch"));
            }
        }
    }

    for case in as_array(field(&data, "gray_crop")?, "gray_crop")? {
        let name = as_str(field(case, "name")?, "gray_crop.name")?;
        let bytes = read_input(as_str(field(case, "input")?, name)?)?;
        let area = parse_crop_area(field(case, "area")?, name)?;
        let size = as_array(field(case, "size")?, name)?;
        if size.len() != 2 {
            return Err(format!("{name}: expected 2 items in size"));
        }
        let plane = gray_crop(
            &bytes,
            area,
            (as_u32(&size[0], name)?, as_u32(&size[1], name)?),
        )
        .map_err(|e| format!("{name}: {e}"))?;
        let pixels: Vec<u8> = plane.data.iter().map(|&value| value as u8).collect();
        let expected = field(case, "expected")?;
        let matches = match expected.as_str() {
            Some(hash) => sha256_hex(&pixels) == hash,
            None => {
                let listed: Vec<u64> = as_array(expected, name)?
                    .iter()
                    .filter_map(Value::as_u64)
                    .collect();
                listed == pixels.iter().map(|&p| u64::from(p)).collect::<Vec<_>>()
            }
        };
        if !matches {
            return Err(format!("{name}: cropped pixels differ from Pillow's"));
        }
    }
    Ok(())
}

#[test]
fn loose_match_ink_and_single_cases() -> Result<(), String> {
    let data = read_json("loose-match.json")?;
    let tol = field(&data, "tolerances")?;
    let ink_tol = as_f64(field(tol, "ink_weight")?, "tol.ink_weight")?;

    for case in as_array(field(&data, "ink_weight")?, "ink_weight")? {
        let name = as_str(field(case, "name")?, "ink.name")?;
        let bytes = read_input(as_str(field(case, "input")?, name)?)?;
        let rgb = colour_plane(&bytes).map_err(|e| format!("{name}: {e}"))?;
        let actual = ink_weight(&rgb).map_err(|e| format!("{name}: {e}"))?;
        let expect_none = as_bool(field(case, "expected_none")?, name)?;
        match (actual, expect_none) {
            (None, true) => {}
            (Some(weight), false) => {
                for sample in as_array(field(case, "samples")?, name)? {
                    let row = as_usize(field(sample, "row")?, name)?;
                    let col = as_usize(field(sample, "col")?, name)?;
                    let expected = as_f64(field(sample, "value")?, name)?;
                    assert_close(
                        weight.get(row, col),
                        expected,
                        ink_tol,
                        &format!("{name}[{row},{col}]"),
                    )?;
                }
                let actual_sum: f64 = weight.data.iter().sum();
                assert_close(
                    actual_sum,
                    as_f64(field(case, "sum")?, name)?,
                    ink_tol * 100.0,
                    &format!("{name}.sum"),
                )?;
            }
            (Some(_), true) | (None, false) => {
                return Err(format!("{name}: ink_weight Some/None mismatch"));
            }
        }
    }

    for case in as_array(field(&data, "single_cases")?, "single_cases")? {
        let name = as_str(field(case, "name")?, "single.name")?;
        let bytes = read_input(as_str(field(case, "input")?, name)?)?;
        let templates: Vec<PixelBox> = as_array(field(case, "templates")?, name)?
            .iter()
            .map(|item| parse_pixel_box(item, name))
            .collect::<Result<_, _>>()?;
        let area = parse_pixel_box(field(case, "area")?, name)?;
        let limit = as_usize(field(case, "limit")?, name)?;
        let found = loose_matches(&bytes, &templates, area, limit)
            .map_err(|e| format!("{name}: loose_matches failed: {e}"))?;
        assert_loose_groups(&found, field(case, "expected")?, tol, name)?;

        let exp_picks_val = field(case, "expected_picks")?;
        if !exp_picks_val.is_null() {
            let picks = distinct_picks(&found);
            let exp_picks: Vec<usize> = as_array(exp_picks_val, name)?
                .iter()
                .map(|v| as_usize(v, name))
                .collect::<Result<_, _>>()?;
            if picks.as_deref() != Some(exp_picks.as_slice()) {
                return Err(format!(
                    "{name}.picks: actual={picks:?} expected={exp_picks:?}"
                ));
            }
        }
    }
    Ok(())
}

#[test]
fn loose_match_tally_letters_clean() -> Result<(), String> {
    check_loose_tally("letters-clean")
}

#[test]
fn loose_match_tally_letters_scribbled() -> Result<(), String> {
    check_loose_tally("letters-scribbled")
}

#[test]
fn loose_match_tally_icons_scribbled() -> Result<(), String> {
    check_loose_tally("icons-scribbled")
}

#[test]
fn round_part_single_cases() -> Result<(), String> {
    let data = read_json("round-part.json")?;
    let tol = field(&data, "tolerances")?;
    for case in as_array(field(&data, "single_cases")?, "single_cases")? {
        let name = as_str(field(case, "name")?, "single.name")?;
        let bytes = read_input(as_str(field(case, "input")?, name)?)?;
        let bounds = parse_pixel_box(field(case, "box")?, name)?;
        let limit = as_usize(field(case, "limit")?, name)?;
        let part =
            round_part(&bytes, bounds, limit).map_err(|e| format!("{name}: round_part: {e}"))?;
        assert_round_part(&part, field(case, "expected")?, tol, name)?;
    }
    Ok(())
}

#[test]
fn round_part_tally_photo_ring_0() -> Result<(), String> {
    check_round_tally("photo-ring-0")
}

#[test]
fn round_part_tally_photo_ring_4() -> Result<(), String> {
    check_round_tally("photo-ring-4")
}

#[test]
fn round_part_tally_shapes_ring_10() -> Result<(), String> {
    check_round_tally("shapes-ring-10")
}

#[test]
fn round_part_clear_leader_verdicts() -> Result<(), String> {
    let data = read_json("round-part.json")?;
    let tallies = as_array(field(&data, "tallies")?, "tallies")?;
    let mut clear_count = 0_usize;
    for group_name in ["photo-ring-0", "photo-ring-4"] {
        let group = tallies
            .iter()
            .find(|entry| entry.get("name").and_then(Value::as_str) == Some(group_name))
            .ok_or_else(|| format!("missing round group {group_name}"))?;
        for case in as_array(field(group, "cases")?, group_name)? {
            let seed = as_i64(field(case, "seed")?, group_name)?;
            let label = format!("{group_name}-seed-{seed}");
            let bytes = read_input(as_str(field(case, "input")?, &label)?)?;
            let bounds = parse_pixel_box(field(case, "box")?, &label)?;
            let limit = as_usize(field(case, "limit")?, &label)?;
            let wanted = as_f64(field(case, "wanted")?, &label)?;
            let part = round_part(&bytes, bounds, limit)
                .map_err(|e| format!("{label}: round_part failed: {e}"))?;
            let clear = !part.turns.is_empty() && part.lead >= ROUND_CLEAR_LEAD;
            if clear {
                clear_count += 1;
                let best = part
                    .turns
                    .first()
                    .ok_or_else(|| format!("{label}: empty turns"))?;
                if round_miss(best.degrees, wanted) > 5.0 {
                    return Err(format!(
                        "{label}: clear leader missed by {} degrees",
                        round_miss(best.degrees, wanted)
                    ));
                }
            }
        }
    }
    if clear_count < 10 {
        return Err(format!("expected >= 10 clear leaders, got {clear_count}"));
    }
    Ok(())
}
