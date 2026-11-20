use crate::identity::{MACHINE_IDENTITY_VERSION, MachineIdentity};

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
    list(&mut out, "fonts", identity.fonts());
    match identity.graphics() {
        None => out.push_str("  \"graphics\": null,\n"),
        Some(graphics) => out.push_str(&format!(
            "  \"graphics\": {{\n    \"renderer\": {},\n    \"vendor\": {}\n  }},\n",
            string(graphics.renderer()),
            string(graphics.vendor()),
        )),
    }
    out.push_str(&format!("  \"hdr\": {},\n", identity.hdr()));
    list(&mut out, "languages", identity.languages());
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

fn list(out: &mut String, key: &str, items: &[String]) {
    if items.is_empty() {
        out.push_str(&format!("  \"{key}\": [],\n"));
        return;
    }
    let lines: Vec<String> = items
        .iter()
        .map(|item| format!("    {}", string(item)))
        .collect();
    out.push_str(&format!("  \"{key}\": [\n{}\n  ],\n", lines.join(",\n")));
}

fn string(text: &str) -> String {
    let mut out = String::from('"');
    for character in text.chars() {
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
