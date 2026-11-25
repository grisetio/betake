use crate::identity::{MACHINE_IDENTITY_VERSION, MachineIdentity};
use crate::text::Text;

pub(crate) fn encoded(identity: &MachineIdentity) -> Vec<u8> {
    let (screen, available) = (identity.screen(), identity.available());
    let mut out = String::from("{\n");
    out.push_str(&format!(
        "  \"available\": {{\n    \"height\": {},\n    \"left\": {},\n    \"top\": {},\n    \"width\": {}\n  }},\n",
        available.height(),
        available.left(),
        available.top(),
        available.width(),
    ));
    out.push_str(&format!(
        "  \"colour_depth\": {},\n",
        identity.colour_depth_text()
    ));
    list(&mut out, "fonts", identity.fonts().iter().map(text));
    match identity.graphics() {
        None => out.push_str("  \"graphics\": null,\n"),
        Some(graphics) => out.push_str(&format!(
            "  \"graphics\": {{\n    \"renderer\": {},\n    \"vendor\": {}\n  }},\n",
            text(graphics.renderer()),
            text(graphics.vendor()),
        )),
    }
    out.push_str(&format!("  \"hdr\": {},\n", identity.hdr()));
    list(
        &mut out,
        "languages",
        identity.languages().iter().map(|tag| string(tag)),
    );
    out.push_str(&format!(
        "  \"logical_cores\": {},\n  \"pixel_ratio\": {},\n  \"refresh_rate\": {},\n",
        identity.logical_cores(),
        identity.pixel_ratio_text(),
        identity.refresh_rate(),
    ));
    out.push_str(&format!(
        "  \"screen\": {{\n    \"height\": {},\n    \"width\": {}\n  }},\n",
        screen.height(),
        screen.width(),
    ));
    out.push_str(&format!(
        "  \"time_zone\": {},\n  \"version\": {MACHINE_IDENTITY_VERSION}\n}}\n",
        string(identity.time_zone()),
    ));
    out.into_bytes()
}

fn list(out: &mut String, key: &str, items: impl Iterator<Item = String>) {
    let lines: Vec<String> = items.map(|item| format!("    {item}")).collect();
    if lines.is_empty() {
        out.push_str(&format!("  \"{key}\": [],\n"));
        return;
    }
    out.push_str(&format!("  \"{key}\": [\n{}\n  ],\n", lines.join(",\n")));
}

fn string(text: &str) -> String {
    quoted(text.chars().map(u32::from))
}

fn text(text: &Text) -> String {
    quoted(text.code_points().iter().copied())
}

fn quoted(points: impl Iterator<Item = u32>) -> String {
    let mut out = String::from('"');
    for point in points {
        let Some(character) = char::from_u32(point) else {
            out.push_str(&format!("\\u{point:04x}"));
            continue;
        };
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='\u{7f}' => out.push(character),
            _ => {
                for unit in character.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}
