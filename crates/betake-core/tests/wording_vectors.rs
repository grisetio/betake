use std::path::PathBuf;
use std::rc::Rc;

use betake_core::downloads::{self, DownloadName};
use betake_core::inputs::{
    ByteCount, Geometry, MediaBody, MediaKind, PageBox, Placement, Point, SEARCH_ENGINES,
    SearchEngine, ShownFile,
};
use betake_core::python::base64::{self, Alphabet, Base64Error};
use betake_core::python::number::RoundError;
use betake_core::python::repr::PythonText;
use betake_core::python::{mimetypes, text, url};
use betake_core::recent_pages::RecentPages;
use betake_core::search_sites::SearchSites;
use betake_core::{modal_notices, page_media, search_results, shown_documents, told_apart};
use betake_protocol::{FiniteF64, Object, Value as ProtocolValue, decode_payload, encode_frame};
use serde_json::Value;

fn vectors(name: &str) -> Option<Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/core/wording")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn entries<'a>(vectors: &'a Value, section: &str) -> Option<&'a [Value]> {
    vectors[section]
        .as_array()
        .map(Vec::as_slice)
        .filter(|entries| !entries.is_empty())
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn point(value: &Value) -> u32 {
    value
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(u32::MAX)
}

fn characters() -> impl Iterator<Item = char> {
    (0..0x11_0000).filter_map(char::from_u32)
}

#[test]
fn python_text_matches_python_for_every_character() {
    let vectors = vectors("python-text.json").unwrap();
    let spaces: Vec<u32> = entries(&vectors, "space")
        .unwrap()
        .iter()
        .map(point)
        .collect();
    let lowered: std::collections::HashMap<u32, &str> = entries(&vectors, "lower_each")
        .unwrap()
        .iter()
        .map(|entry| (point(&entry[0]), string(&entry[1])))
        .collect();
    let folded: std::collections::HashMap<u32, &str> = entries(&vectors, "ascii_fold_each")
        .unwrap()
        .iter()
        .map(|entry| (point(&entry[0]), string(&entry[1])))
        .collect();
    let decimals: std::collections::HashMap<u32, u32> = entries(&vectors, "decimal_each")
        .unwrap()
        .iter()
        .map(|entry| (point(&entry[0]), point(&entry[1])))
        .collect();
    for character in characters() {
        let code = u32::from(character);
        let own = character.to_string();
        assert_eq!(
            spaces.contains(&code),
            text::is_space(character),
            "{code:#x}"
        );
        assert_eq!(
            lowered.get(&code).copied().unwrap_or(&own),
            text::lower(&own),
            "{code:#x}"
        );
        let expected_fold = if character.is_ascii() {
            own.as_str()
        } else {
            folded.get(&code).copied().unwrap_or("")
        };
        assert_eq!(expected_fold, text::ascii_fold(&own), "{code:#x}");
        assert_eq!(
            decimals.get(&code).copied(),
            text::decimal_value(character),
            "{code:#x}"
        );
    }
    let mut printable = vec![true; 0x11_0000];
    for range in entries(&vectors, "not_printable").unwrap() {
        for code in point(&range[0])..=point(&range[1]) {
            printable[code as usize] = false;
        }
    }
    for (code, expected) in (0u32..).zip(printable) {
        assert_eq!(expected, text::is_printable(code), "{code:#x}");
    }
}

#[test]
fn python_text_operations_match_python() {
    let vectors = vectors("python-text.json").unwrap();
    for entry in entries(&vectors, "split").unwrap() {
        let expected: Vec<&str> = entry[1].as_array().unwrap().iter().map(string).collect();
        assert_eq!(
            expected,
            text::split(string(&entry[0])).collect::<Vec<_>>(),
            "{entry}"
        );
    }
    for entry in entries(&vectors, "strip").unwrap() {
        assert_eq!(string(&entry[1]), text::strip(string(&entry[0])), "{entry}");
    }
    for entry in entries(&vectors, "lower").unwrap() {
        assert_eq!(string(&entry[1]), text::lower(string(&entry[0])), "{entry}");
    }
    for entry in entries(&vectors, "json_string").unwrap() {
        assert_eq!(
            string(&entry[1]),
            text::json_string(string(&entry[0])),
            "{entry}"
        );
    }
}

fn outcome(value: &Value) -> Option<&Value> {
    value.get("value")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn python_urls_match_python() {
    let vectors = vectors("python-url.json").unwrap();
    for entry in entries(&vectors, "urlparse").unwrap() {
        let parsed = url::urlparse(string(&entry[0]), "");
        let split = url::urlsplit(string(&entry[0]), "");
        match outcome(&entry[1]) {
            Some(expected) => {
                let parsed = parsed.unwrap();
                let hostname = split.unwrap().hostname();
                let actual = serde_json::json!([
                    parsed.scheme,
                    parsed.netloc,
                    parsed.path,
                    parsed.params,
                    parsed.query,
                    parsed.fragment,
                    hostname
                ]);
                assert_eq!(expected, &actual, "{entry}");
            }
            None => assert!(parsed.is_err() && split.is_err(), "{entry}"),
        }
    }
    for entry in entries(&vectors, "urljoin").unwrap() {
        let joined = url::urljoin(string(&entry[0]), string(&entry[1]));
        match outcome(&entry[2]) {
            Some(expected) => assert_eq!(string(expected), joined.unwrap(), "{entry}"),
            None => assert!(joined.is_err(), "{entry}"),
        }
    }
    for entry in entries(&vectors, "unquote").unwrap() {
        assert_eq!(
            string(&entry[1]),
            url::unquote(string(&entry[0])),
            "{entry}"
        );
    }
    for entry in entries(&vectors, "unquote_to_bytes").unwrap() {
        let bytes = url::unquote_to_bytes(string(&entry[0]));
        assert_eq!(string(&entry[1]), hex(&bytes), "{entry}");
    }
    for entry in entries(&vectors, "parse_qs").unwrap() {
        let parsed: Vec<Value> = url::parse_qs(string(&entry[0]))
            .into_iter()
            .map(|(name, values)| serde_json::json!([name, values]))
            .collect();
        assert_eq!(&entry[1], &Value::Array(parsed), "{entry}");
    }
    for entry in entries(&vectors, "quote_plus").unwrap() {
        assert_eq!(
            string(&entry[1]),
            url::quote_plus(string(&entry[0])),
            "{entry}"
        );
    }
}

fn python_error(error: Base64Error) -> Value {
    let (kind, reason) = match error {
        Base64Error::NotAscii => (
            "ValueError",
            "string argument should contain only ASCII characters",
        ),
        Base64Error::InvalidLength => ("Error", "Invalid base64-encoded string"),
        Base64Error::IncorrectPadding => ("Error", "Incorrect padding"),
    };
    serde_json::json!({"error": kind, "reason": reason})
}

#[test]
fn python_base64_matches_python() {
    let vectors = vectors("python-base64.json").unwrap();
    for (section, alphabet) in [
        ("b64decode", Alphabet::Standard),
        ("urlsafe_b64decode", Alphabet::UrlSafe),
    ] {
        for entry in entries(&vectors, section).unwrap() {
            let actual = match base64::b64decode(string(&entry[0]), alphabet) {
                Ok(bytes) => serde_json::json!({"value": hex(&bytes)}),
                Err(error) => python_error(error),
            };
            assert_eq!(&entry[1], &actual, "{section} {entry}");
        }
    }
}

#[test]
fn python_mimetypes_match_python() {
    let vectors = vectors("python-mimetypes.json").unwrap();
    for entry in entries(&vectors, "guess_file_type").unwrap() {
        let guessed = mimetypes::guess_file_type(string(&entry[0]));
        assert_eq!(entry[1].as_str(), guessed, "{entry}");
    }
    for entry in entries(&vectors, "guess_extension").unwrap() {
        let guessed = mimetypes::guess_extension(string(&entry[0]));
        assert_eq!(entry[1].as_str(), guessed, "{entry}");
    }
}

#[test]
fn download_names_and_types_match_python() {
    let vectors = vectors("downloads.json").unwrap();
    for entry in entries(&vectors, "download_name").unwrap() {
        let name = downloads::download_name(string(&entry[0]));
        assert_eq!(string(&entry[1]), name.as_str(), "{entry}");
    }
    for entry in entries(&vectors, "download_type").unwrap() {
        let name = DownloadName::new(string(&entry[1])).unwrap();
        let media_type = downloads::download_type(entry[0].as_str(), &name);
        assert_eq!(string(&entry[2]), media_type, "{entry}");
    }
    for entry in entries(&vectors, "artifact_name").unwrap() {
        let valid = DownloadName::new(string(&entry[0])).is_some();
        assert_eq!(entry[1].as_bool(), Some(valid), "{entry}");
    }
}

fn payload(object: &Object) -> String {
    let frame = encode_frame(object).unwrap_or_default();
    String::from_utf8(frame.get(4..).unwrap_or_default().to_vec()).unwrap_or_default()
}

#[test]
fn shown_documents_match_python() {
    let vectors = vectors("shown-documents.json").unwrap();
    for entry in entries(&vectors, "document_file").unwrap() {
        let file =
            shown_documents::document_file(string(&entry[0]), string(&entry[1]), entry[2].as_str());
        match outcome(&entry[3]) {
            Some(expected) => {
                let (name, media_type) = file.unwrap();
                assert_eq!(
                    expected,
                    &serde_json::json!([name.as_str(), media_type]),
                    "{entry}"
                );
            }
            None => assert!(file.is_err(), "{entry}"),
        }
    }
    for entry in entries(&vectors, "is_page_type").unwrap() {
        let page = shown_documents::is_page_type(entry[0].as_str());
        assert_eq!(entry[1].as_bool(), Some(page), "{entry}");
    }
    for entry in entries(&vectors, "shown_file_entry").unwrap() {
        let shown = ShownFile {
            url: string(&entry[0]).to_owned(),
            media_type: string(&entry[1]).to_owned(),
            file_name: string(&entry[2]).to_owned(),
            size: entry[3].as_i64().map(|size| ByteCount::new(size).unwrap()),
        };
        let described = shown_documents::shown_file_entry(&shown);
        match outcome(&entry[4]) {
            Some(expected) => {
                assert_eq!(
                    string(expected),
                    payload(&described.unwrap().to_object()),
                    "{entry}"
                );
            }
            None => assert!(described.is_err(), "{entry}"),
        }
    }
}

fn source_error(error: &page_media::SourceError) -> &'static str {
    match error {
        page_media::SourceError::IntegerTooLong | page_media::SourceError::Url(_) => "ValueError",
        page_media::SourceError::WidthTooLarge => "OverflowError",
    }
}

fn media_kind(value: &str) -> Option<MediaKind> {
    [
        MediaKind::Image,
        MediaKind::Svg,
        MediaKind::Background,
        MediaKind::Poster,
        MediaKind::Canvas,
    ]
    .into_iter()
    .find(|kind| kind.value() == value)
}

#[test]
fn page_media_matches_python() {
    let vectors = vectors("page-media.json").unwrap();
    for entry in entries(&vectors, "parse_srcset").unwrap() {
        let parsed = page_media::parse_srcset(string(&entry[0])).map(|candidates| {
            candidates
                .iter()
                .map(|candidate| {
                    serde_json::json!([
                        candidate.url,
                        candidate.width.as_ref().map(page_media::Width::as_str),
                        candidate.density.map(f64::to_bits),
                    ])
                })
                .collect::<Vec<_>>()
        });
        let produced = match &parsed {
            Ok(candidates) => serde_json::json!({"value": candidates}),
            Err(error) => serde_json::json!({"error": source_error(error)}),
        };
        assert_eq!(entry[1], produced, "{}", string(&entry[0]));
    }
    for entry in entries(&vectors, "largest_source").unwrap() {
        let srcsets: Vec<&str> = entry[3].as_array().unwrap().iter().map(string).collect();
        let largest = page_media::largest_source(
            string(&entry[0]),
            string(&entry[1]),
            string(&entry[2]),
            &srcsets,
            FiniteF64::new(entry[4].as_f64().unwrap()).unwrap(),
        );
        let produced = match &largest {
            Ok(url) => serde_json::json!({"value": url}),
            Err(error) => serde_json::json!({"error": source_error(error)}),
        };
        assert_eq!(entry[5], produced, "{}", entry[1]);
    }
    for entry in entries(&vectors, "data_url_body").unwrap() {
        let body = page_media::data_url_body(string(&entry[0]))
            .map(|body| serde_json::json!([hex(&body.content), body.declared_type]));
        assert_eq!(entry[1], body.unwrap_or_default(), "{entry}");
    }
    for entry in entries(&vectors, "media_file").unwrap() {
        let body = MediaBody {
            content: b"x".to_vec(),
            declared_type: entry[2].as_str().map(str::to_owned),
        };
        let file = page_media::media_file(
            media_kind(string(&entry[0])).unwrap(),
            entry[1].as_str(),
            &body,
        );
        let produced = match file {
            Ok((name, media_type)) => serde_json::json!({"value": [name.as_str(), media_type]}),
            Err(_) => serde_json::json!({"error": "ValueError"}),
        };
        assert_eq!(entry[3], produced, "{entry}");
    }
    for entry in entries(&vectors, "is_storable").unwrap() {
        let body = MediaBody {
            content: vec![b'x'; usize::try_from(entry[0].as_u64().unwrap()).unwrap()],
            declared_type: None,
        };
        assert_eq!(
            entry[2].as_bool(),
            Some(page_media::is_storable(&body, string(&entry[1]))),
            "{}",
            entry[0]
        );
    }
}

#[test]
fn recent_pages_match_python() {
    let vectors = vectors("recent-pages.json").unwrap();
    for script in entries(&vectors, "scripts").unwrap() {
        let mut pages = RecentPages::new(
            script[0].as_f64().unwrap(),
            usize::try_from(script[1].as_u64().unwrap()).unwrap(),
        );
        for operation in script[2].as_array().unwrap() {
            let workspace = string(&operation[1]);
            match string(&operation[0]) {
                "put" => {
                    let urls = operation[2].as_array().unwrap().iter().map(string);
                    let page = Rc::new(string(&operation[3]).to_owned());
                    pages.put(workspace, urls, &page, operation[4].as_f64().unwrap());
                }
                "get" => {
                    let page = pages.get(
                        workspace,
                        string(&operation[2]),
                        operation[3].as_f64().unwrap(),
                    );
                    assert_eq!(
                        operation[4].as_str(),
                        page.as_deref().map(String::as_str),
                        "{script}"
                    );
                }
                "forget" => pages.forget(workspace),
                other => unreachable!("{other}"),
            }
        }
    }
}

fn engine(name: &str) -> Option<&'static SearchEngine> {
    SEARCH_ENGINES.iter().find(|engine| engine.name == name)
}

#[test]
fn search_results_match_python() {
    let vectors = vectors("search-results.json").unwrap();
    for entry in entries(&vectors, "search_url").unwrap() {
        let url = search_results::search_url(engine(string(&entry[0])).unwrap(), string(&entry[1]));
        assert_eq!(string(&entry[2]), url, "{entry}");
    }
    for entry in entries(&vectors, "decode_result_url").unwrap() {
        let decoded = search_results::decode_result_url(
            engine(string(&entry[0])).unwrap(),
            string(&entry[1]),
        );
        let produced = match decoded {
            Ok(url) => serde_json::json!({"value": url}),
            Err(_) => serde_json::json!({"error": "ValueError"}),
        };
        assert_eq!(entry[2], produced, "{entry}");
    }
    for entry in entries(&vectors, "parse_results").unwrap() {
        let wire = decode_payload(string(&entry[1]).as_bytes()).unwrap();
        let parsed = search_results::parse_results(
            engine(string(&entry[0])).unwrap(),
            wire.get("raw").unwrap(),
            &SearchSites::default(),
            entry[2].as_i64().unwrap(),
        );
        let produced = match parsed {
            Ok(results) => {
                let mut message = Object::new();
                message.insert(
                    "results",
                    ProtocolValue::Array(
                        results
                            .iter()
                            .map(|result| ProtocolValue::Object(result.to_object()))
                            .collect(),
                    ),
                );
                serde_json::json!({"value": payload(&message)})
            }
            Err(_) => serde_json::json!({"error": "ValueError"}),
        };
        assert_eq!(entry[3], produced, "{}", string(&entry[1]));
    }
}

fn float(value: &Value) -> f64 {
    string(value).parse().unwrap_or(f64::NAN)
}

fn told_point(value: &Value) -> Option<Point> {
    let sides = value.as_array()?;
    Some(Point {
        x: sides.first()?.as_f64()?,
        y: sides.get(1)?.as_f64()?,
    })
}

fn told_geometry(value: &Value) -> Option<Geometry> {
    let parts = value.as_array()?;
    let placements = parts
        .first()?
        .as_array()?
        .iter()
        .map(|item| {
            item.as_array().map(|sides| {
                let side = |index: usize| sides.get(index).map_or(f64::NAN, float);
                Placement {
                    page_box: PageBox {
                        x: side(0),
                        y: side(1) + 500.0,
                        width: side(2),
                        height: side(3),
                    },
                    view: Point {
                        x: side(0),
                        y: side(1),
                    },
                }
            })
        })
        .collect();
    Some(Geometry {
        placements,
        viewport: parts.get(1).and_then(told_point),
    })
}

fn told(entry: &[Value]) -> Result<String, &'static str> {
    let wire = decode_payload(string(&entry[0]).as_bytes()).map_err(|_| "bad vector")?;
    let Some(ProtocolValue::Array(raw)) = wire.get("raw") else {
        return Err("no rows");
    };
    let rows: Vec<Object> = raw
        .iter()
        .filter_map(|row| match row {
            ProtocolValue::Object(row) => Some(row.clone()),
            ProtocolValue::Null
            | ProtocolValue::Bool(_)
            | ProtocolValue::Integer(_)
            | ProtocolValue::Float(_)
            | ProtocolValue::String(_)
            | ProtocolValue::Array(_) => None,
        })
        .collect();
    let keys: Vec<&str> = entry[1]
        .as_array()
        .ok_or("bad vector")?
        .iter()
        .map(string)
        .collect();
    let repeated =
        told_apart::repeated(&rows, |key| keys.contains(&key)).map_err(|_| "TypeError")?;
    let mut within = Vec::new();
    let mut boxes = Vec::new();
    if !repeated.is_empty() {
        told_apart::targets(&rows, &repeated).map_err(|_| "KeyError")?;
        let texts: Option<Vec<Option<String>>> = entry[2].as_array().map(|texts| {
            texts
                .iter()
                .map(|text| text.as_str().map(str::to_owned))
                .collect()
        });
        within = told_apart::within(&rows, &repeated, texts.as_deref());
        let unplaced = told_apart::unplaced(&repeated, &within);
        if !unplaced.is_empty() {
            let geometry = told_geometry(&entry[3]);
            let scale = entry[4].as_str().map(|_| float(&entry[4]));
            let origin = told_point(&entry[5]).ok_or("bad vector")?;
            boxes = told_apart::boxes(&unplaced, geometry.as_ref(), scale, origin).map_err(
                |error| match error {
                    RoundError::Infinite => "OverflowError",
                    RoundError::NotANumber | RoundError::BeyondI64 => "ValueError",
                },
            )?;
        }
    }
    let mut message = Object::new();
    message.insert(
        "rows",
        ProtocolValue::Array(
            told_apart::told_rows(&rows, &within, &boxes)
                .into_iter()
                .map(ProtocolValue::Object)
                .collect(),
        ),
    );
    Ok(payload(&message))
}

#[test]
fn find_lines_match_python() {
    let vectors = vectors("told-apart.json").unwrap();
    for entry in entries(&vectors, "clip_words").unwrap() {
        let limit = usize::try_from(entry[1].as_u64().unwrap()).unwrap();
        assert_eq!(
            string(&entry[2]),
            told_apart::clip_words(string(&entry[0]), limit),
            "{entry}"
        );
    }
    for entry in entries(&vectors, "page_look_scale").unwrap() {
        let scale = told_apart::page_look_scale(told_point(&entry[0]));
        assert_eq!(float(&entry[1]).to_bits(), scale.to_bits(), "{entry}");
    }
    for entry in entries(&vectors, "tell_apart").unwrap() {
        let produced = match told(entry.as_array().unwrap()) {
            Ok(rows) => serde_json::json!({"value": rows}),
            Err(kind) => serde_json::json!({"error": kind}),
        };
        assert_eq!(entry[6], produced, "{entry}");
    }
    for entry in entries(&vectors, "told_apart_suffix").unwrap() {
        let wire = decode_payload(string(&entry[0]).as_bytes()).unwrap();
        let Some(ProtocolValue::Object(row)) = wire.get("raw") else {
            panic!("{entry}");
        };
        let produced = match told_apart::told_apart_suffix(row) {
            Ok(suffix) => {
                serde_json::json!({"value": String::from_utf16(suffix.to_json().units()).unwrap()})
            }
            Err(_) => serde_json::json!({"error": "RuntimeError"}),
        };
        assert_eq!(entry[1], produced, "{entry}");
    }
    for entry in entries(&vectors, "told_apart_suffix_wire").unwrap() {
        let wire = decode_payload(string(&entry[0]).as_bytes()).unwrap();
        let Some(ProtocolValue::Object(row)) = wire.get("raw") else {
            panic!("{entry}");
        };
        let mut message = Object::new();
        message.insert(
            "suffix",
            ProtocolValue::String(told_apart::told_apart_suffix(row).unwrap().to_json()),
        );
        assert_eq!(string(&entry[1]), payload(&message), "{entry}");
    }
}

type Notice = fn(&Object) -> PythonText;

#[test]
fn modal_notices_match_python() {
    let vectors = vectors("modal-notices.json").unwrap();
    let sections: [(&str, Notice); 2] = [
        ("modal_notice", modal_notices::modal_notice),
        ("dismissed_notice", modal_notices::dismissed_notice),
    ];
    for (section, notice) in sections {
        for entry in entries(&vectors, section).unwrap() {
            let wire = decode_payload(string(&entry[0]).as_bytes()).unwrap();
            let Some(ProtocolValue::Object(row)) = wire.get("raw") else {
                panic!("{entry}");
            };
            let mut message = Object::new();
            message.insert("notice", ProtocolValue::String(notice(row).to_json()));
            assert_eq!(string(&entry[1]), payload(&message), "{entry}");
        }
    }
}
