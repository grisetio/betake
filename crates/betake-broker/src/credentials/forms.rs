use std::io::Read;
use std::path::Path;

use betake_adapter_protocol::types::{FieldPurpose, FormRule};
use betake_protocol::{Object, Value, decode_payload};

const FORMS_LIMIT: u64 = 1 << 20;
const SELECTOR_LIMIT: usize = 1024;

pub fn rules_in(forms: &Object, origin: &str) -> Vec<FormRule> {
    let Some(Value::Object(selectors)) = forms.get(origin) else {
        return Vec::new();
    };
    FieldPurpose::ALL
        .iter()
        .filter_map(|purpose| {
            let Some(Value::String(selector)) = selectors.get(purpose.as_str()) else {
                return None;
            };
            let selector = selector.to_utf8()?;
            (!selector.trim().is_empty() && selector.len() <= SELECTOR_LIMIT).then_some(FormRule {
                purpose: *purpose,
                selector,
            })
        })
        .collect()
}

pub fn read_forms(path: Option<&Path>) -> Object {
    let Some(path) = path else {
        return Object::new();
    };
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path)
        .and_then(|file| file.take(FORMS_LIMIT).read_to_end(&mut bytes))
        .is_ok();
    if !read {
        return Object::new();
    }
    decode_payload(&bytes).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::FieldPurpose;
    use betake_protocol::decode_payload;

    use super::{read_forms, rules_in};

    #[test]
    fn an_origin_names_selectors_by_purpose_and_anything_else_is_ignored() {
        let forms = decode_payload(
            br##"{"https://a.example":{"password":"#pw","submit":" ","username":"#user","nonsense":"x"},"https://b.example":"#x"}"##,
        )
        .expect("forms");
        let rules = rules_in(&forms, "https://a.example");
        let purposes: Vec<FieldPurpose> = rules.iter().map(|rule| rule.purpose).collect();
        assert_eq!(
            vec![FieldPurpose::Username, FieldPurpose::Password],
            purposes
        );
        assert_eq!("#user", rules[0].selector);
        assert!(rules_in(&forms, "https://b.example").is_empty());
        assert!(rules_in(&forms, "https://c.example").is_empty());
    }

    #[test]
    fn a_missing_or_malformed_file_names_no_rules() {
        assert!(read_forms(None).is_empty());
        assert!(read_forms(Some(std::path::Path::new("/nonexistent/forms.v1.json"))).is_empty());
    }
}
