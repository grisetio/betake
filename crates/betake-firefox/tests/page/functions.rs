use betake_adapter_protocol::ElementTarget;
use betake_core::shown_documents::{DOCUMENT_PAGE_TYPES, is_page_type};
use betake_firefox::page::{
    DOWNLOAD_MAX_BYTES, FRAME_READY_MS, HARD_OUTPUT_BYTES, LOOK_CLICKABLE_LIMIT, LOOK_FRAME_LIMIT,
    MEDIA_WAIT_MS, REPLACEMENT_POLL_MS, Target, WAIT_POLL_MS, document_key,
};
use betake_observation::AriaRole;
use betake_page::{fnmatchcase, region_zoom};
use serde_json::Value;

use super::host::{ENGINE_TIMEOUT_MS, fixture};

fn table(name: &str) -> Value {
    let text = std::fs::read_to_string(fixture("functions.json")).unwrap();
    let tables: Value = serde_json::from_str(&text).unwrap();
    tables[name].clone()
}

fn entries(name: &str) -> Vec<Value> {
    let entries = table(name).as_array().unwrap().clone();
    assert!(!entries.is_empty(), "{name}");
    entries
}

#[test]
fn a_token_names_the_frame_document_and_handle_as_python_writes_them() {
    for entry in entries("tokens") {
        let target = Target::new(
            entry["frame"].as_i64().unwrap(),
            entry["document"].as_str().unwrap(),
            entry["handle"].as_str().unwrap(),
        );
        let token = target.token().unwrap();
        assert_eq!(entry["token"].as_str().unwrap(), token.as_str());
        let marker = target.marker();
        assert_eq!(
            entry["marker"]["$element"].as_str().unwrap(),
            marker.element
        );
        assert_eq!(
            entry["marker"]["$document"].as_str().unwrap(),
            marker.document
        );
        assert_eq!(Some(&target), Target::parse(&token).as_ref());
    }
}

#[test]
fn a_token_that_names_no_element_is_refused() {
    for entry in entries("refused_tokens") {
        let token = entry.as_str().unwrap();
        assert!(
            ElementTarget::new(token)
                .and_then(|token| Target::parse(&token))
                .is_none(),
            "{token}"
        );
    }
}

#[test]
fn a_region_is_enlarged_as_python_enlarges_it() {
    for entry in entries("look_zoom") {
        let zoom = region_zoom(
            entry["width"].as_f64().unwrap(),
            entry["height"].as_f64().unwrap(),
        );
        assert_eq!(
            entry["zoom"].as_f64().unwrap().to_bits(),
            zoom.to_bits(),
            "{entry}"
        );
    }
}

#[test]
fn a_document_is_keyed_by_its_address_without_the_fragment() {
    for entry in entries("document_key") {
        let url = entry["url"].as_str().unwrap();
        assert_eq!(
            entry["key"].as_str(),
            document_key(url).ok().as_deref(),
            "{url:?}"
        );
    }
}

#[test]
fn only_markup_types_are_web_pages() {
    for entry in entries("page_type") {
        assert_eq!(
            entry["page"].as_bool().unwrap(),
            is_page_type(entry["type"].as_str()),
            "{entry}"
        );
    }
}

#[test]
fn the_browser_is_told_which_types_are_web_pages() {
    let watch = table("document_watch");
    let types: Vec<&str> = watch["pageTypes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap())
        .collect();
    assert_eq!(DOCUMENT_PAGE_TYPES.as_slice(), types.as_slice());
    assert_eq!(
        watch["maxBodyBytes"].as_u64(),
        u64::try_from(DOWNLOAD_MAX_BYTES).ok()
    );
}

#[test]
fn a_role_lookup_knows_the_roles_python_knows() {
    let mut roles: Vec<&str> = AriaRole::ALL.iter().map(|role| role.as_str()).collect();
    roles.sort_unstable();
    let known: Vec<String> = entries("aria_roles")
        .iter()
        .map(|role| role.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(known, roles);
}

#[test]
fn a_glob_matches_what_python_fnmatchcase_matches() {
    let globs = table("fnmatch");
    let names: Vec<&str> = globs["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    for entry in globs["patterns"].as_array().unwrap() {
        let pattern = entry["pattern"].as_str().unwrap();
        for (name, matches) in names.iter().zip(entry["matches"].as_array().unwrap()) {
            assert_eq!(
                matches.as_bool().unwrap(),
                fnmatchcase(name, pattern),
                "{name:?} {pattern:?}"
            );
        }
    }
}

#[test]
fn the_limits_and_waits_are_python_s() {
    let constants = table("constants");
    let number = |name: &str| constants[name].as_u64().unwrap();
    assert_eq!(number("engine_timeout_ms"), ENGINE_TIMEOUT_MS);
    assert_eq!(
        number("hard_output_bytes"),
        u64::try_from(HARD_OUTPUT_BYTES).unwrap()
    );
    assert_eq!(
        number("download_max_bytes"),
        u64::try_from(DOWNLOAD_MAX_BYTES).unwrap()
    );
    assert_eq!(number("media_wait_ms"), MEDIA_WAIT_MS);
    assert_eq!(
        number("look_clickable_limit"),
        u64::try_from(LOOK_CLICKABLE_LIMIT).unwrap()
    );
    assert_eq!(
        number("look_frame_limit"),
        u64::try_from(LOOK_FRAME_LIMIT).unwrap()
    );
    assert_eq!(number("wait_poll_ms"), WAIT_POLL_MS);
    assert_eq!(number("replacement_poll_ms"), REPLACEMENT_POLL_MS);
    assert_eq!(number("frame_ready_ms"), FRAME_READY_MS);
}
