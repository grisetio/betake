use std::collections::{HashMap, HashSet};

use betake_adapter_protocol::ElementTarget;
use betake_adapter_protocol::types::{ElementInspection, ElementMatch, RenderedPart, RenderedText};
use betake_core::credentials::{REDACTED, Scrubber};
use betake_core::time::Span;
use betake_core::{Monotonic, TabId};
use betake_protocol::{Failure, JsonString, NonEmptyText, Object, Outcome, Value, Warning};

use crate::clock::Clock;

#[derive(Debug)]
pub struct Secrets {
    clock: Clock,
    permanent: Scrubber,
    ephemeral: Vec<(Monotonic, Scrubber)>,
    filled: HashMap<TabId, HashSet<String>>,
}

impl Default for Secrets {
    fn default() -> Self {
        Self::new(Clock::system())
    }
}

impl Secrets {
    pub fn new(clock: Clock) -> Self {
        Self {
            clock,
            permanent: Scrubber::default(),
            ephemeral: Vec::new(),
            filled: HashMap::new(),
        }
    }

    fn prune(&mut self) {
        let now = self.clock.monotonic();
        self.ephemeral.retain(|(expires_at, _)| now < *expires_at);
    }

    pub fn learn<'a>(&mut self, values: impl IntoIterator<Item = &'a str>) {
        self.prune();
        for value in values {
            self.permanent.add(value);
        }
    }

    pub fn learn_expiring<'a>(&mut self, values: impl IntoIterator<Item = &'a str>, ttl: Span) {
        self.prune();
        let mut scrubber = Scrubber::default();
        for value in values {
            scrubber.add(value);
        }
        if !scrubber.is_empty() {
            let expires_at = self.clock.monotonic().saturating_add(ttl);
            self.ephemeral.push((expires_at, scrubber));
        }
    }

    fn live(&self) -> impl Iterator<Item = &Scrubber> {
        let now = self.clock.monotonic();
        self.ephemeral
            .iter()
            .filter(move |(expires_at, _)| now < *expires_at)
            .map(|(_, scrubber)| scrubber)
    }

    fn nothing_to_scrub(&self) -> bool {
        self.permanent.is_empty() && self.live().next().is_none()
    }

    fn scrub_text(&self, text: &str) -> Option<String> {
        self.permanent.scrub_with(text, self.live())
    }

    pub fn filled(&mut self, tab: TabId, target: &ElementTarget) {
        self.filled
            .entry(tab)
            .or_default()
            .insert(target.as_str().to_owned());
    }

    pub fn unfilled(&mut self, tab: TabId, target: &ElementTarget) {
        if let Some(filled) = self.filled.get_mut(&tab) {
            filled.remove(target.as_str());
        }
    }

    pub fn is_filled(&self, tab: TabId, target: &str) -> bool {
        self.filled
            .get(&tab)
            .is_some_and(|filled| filled.contains(target))
    }

    pub fn filled_in(&self, tab: TabId) -> Vec<ElementTarget> {
        let mut found: Vec<&String> = self
            .filled
            .get(&tab)
            .map(|filled| filled.iter().collect())
            .unwrap_or_default();
        found.sort_unstable();
        found
            .into_iter()
            .filter_map(|token| ElementTarget::new(token.as_str()))
            .collect()
    }

    pub fn forget_tab(&mut self, tab: TabId) {
        self.filled.remove(&tab);
    }

    pub fn forget_all_tabs(&mut self) {
        self.filled.clear();
    }

    pub fn mask_rendered(&self, tab: TabId, rendered: &mut RenderedText) {
        for part in &mut rendered.parts {
            match part {
                RenderedPart::Text(_) => {}
                RenderedPart::Control(mark) => {
                    if self.is_filled(tab, mark.target.as_str()) {
                        mark.value = mark.value.as_ref().map(|_| redacted());
                        mark.shown_text = mark.shown_text.as_ref().map(|_| redacted());
                    }
                }
                RenderedPart::Frame(frame) => {
                    if let Some(document) = frame.document.as_mut() {
                        self.mask_rendered(tab, document);
                    }
                }
            }
        }
    }

    pub fn mask_match(&self, tab: TabId, found: &mut ElementMatch) {
        if found
            .target
            .as_ref()
            .is_some_and(|target| self.is_filled(tab, target.as_str()))
        {
            found.text = found.text.as_ref().map(|_| redacted());
        }
    }

    pub fn redact_inspection(
        &self,
        tab: TabId,
        target: &ElementTarget,
        inspection: ElementInspection,
    ) -> ElementInspection {
        let filled = self.is_filled(tab, target.as_str());
        match inspection {
            ElementInspection::Value(mut found) if filled => {
                found.value = redacted();
                ElementInspection::Value(found)
            }
            ElementInspection::Attribute(mut found) if filled => {
                found.value = redacted();
                ElementInspection::Attribute(found)
            }
            ElementInspection::Text(mut found) => {
                self.mask_rendered(tab, &mut found.rendered_text);
                ElementInspection::Text(found)
            }
            ElementInspection::Value(_)
            | ElementInspection::Attribute(_)
            | ElementInspection::AttributeMissing(_) => inspection,
        }
    }

    pub fn scrub_bytes(&self, bytes: Vec<u8>) -> Vec<u8> {
        self.permanent
            .scrub_bytes_with(&bytes, self.live())
            .unwrap_or(bytes)
    }

    fn scrub_run(&self, run: &mut String, units: &mut Vec<u16>) -> bool {
        let scrubbed = self.scrub_text(run);
        units.extend(scrubbed.as_deref().unwrap_or(run).encode_utf16());
        run.clear();
        scrubbed.is_some()
    }

    fn scrub_string(&self, text: &JsonString) -> Option<JsonString> {
        if let Some(plain) = text.to_utf8() {
            return self
                .scrub_text(&plain)
                .map(|scrubbed| JsonString::from(scrubbed.as_str()));
        }
        let mut units = Vec::with_capacity(text.units().len());
        let mut run = String::new();
        let mut changed = false;
        for decoded in char::decode_utf16(text.units().iter().copied()) {
            match decoded {
                Ok(character) => run.push(character),
                Err(lone) => {
                    changed |= self.scrub_run(&mut run, &mut units);
                    units.push(lone.unpaired_surrogate());
                }
            }
        }
        changed |= self.scrub_run(&mut run, &mut units);
        changed.then(|| JsonString::from_units(units))
    }

    pub fn scrub_value(&self, value: &Value) -> Option<Value> {
        match value {
            Value::String(text) => self.scrub_string(text).map(Value::String),
            Value::Array(items) => {
                let scrubbed: Vec<Option<Value>> =
                    items.iter().map(|item| self.scrub_value(item)).collect();
                scrubbed.iter().any(Option::is_some).then(|| {
                    Value::Array(
                        scrubbed
                            .into_iter()
                            .zip(items)
                            .map(|(scrubbed, item)| scrubbed.unwrap_or_else(|| item.clone()))
                            .collect(),
                    )
                })
            }
            Value::Object(fields) => self.scrub_object(fields).map(Value::Object),
            Value::Null | Value::Bool(_) | Value::Integer(_) | Value::Float(_) => None,
        }
    }

    pub fn scrub_object(&self, fields: &Object) -> Option<Object> {
        if self.nothing_to_scrub() {
            return None;
        }
        let mut changed = false;
        let mut scrubbed = Object::new();
        for (key, value) in fields.iter() {
            let named = self.scrub_string(key);
            let replaced = self.scrub_value(value);
            changed |= named.is_some() || replaced.is_some();
            scrubbed.insert(
                named.unwrap_or_else(|| key.clone()),
                replaced.unwrap_or_else(|| value.clone()),
            );
        }
        changed.then_some(scrubbed)
    }

    fn scrub_detail(&self, detail: &NonEmptyText) -> Option<NonEmptyText> {
        NonEmptyText::new(self.scrub_string(detail.text())?)
    }

    pub fn scrub_outcome(&self, outcome: Outcome) -> Outcome {
        if self.nothing_to_scrub() {
            return outcome;
        }
        match outcome {
            Outcome::Succeeded(result) => {
                Outcome::Succeeded(self.scrub_object(&result).unwrap_or(result))
            }
            Outcome::Failed(failure) => Outcome::Failed(Failure {
                detail: self.scrub_detail(&failure.detail).unwrap_or(failure.detail),
                code: failure.code,
            }),
        }
    }

    pub fn scrub_warnings(&self, warnings: &[Warning]) -> Vec<Warning> {
        warnings
            .iter()
            .map(|warning| Warning {
                code: warning.code.clone(),
                detail: self
                    .scrub_detail(&warning.detail)
                    .unwrap_or_else(|| warning.detail.clone()),
                fields: self
                    .scrub_object(&warning.fields)
                    .unwrap_or_else(|| warning.fields.clone()),
            })
            .collect()
    }
}

pub fn redacted() -> String {
    REDACTED.to_owned()
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::ElementTarget;
    use betake_adapter_protocol::types::{
        AttributeInspection, ChildFrame, ControlMark, ElementInspection, ElementMatch,
        RenderedPart, RenderedText, ValueInspection,
    };
    use betake_core::TabId;
    use betake_core::time::Span;
    use betake_protocol::{
        ClockCommand, ClockStep, Failure, JsonString, NonEmptyText, Object, Outcome,
        UnstableErrorCode, Value, Warning, WarningCode,
    };

    use super::Secrets;
    use crate::clock::Clock;

    fn text(value: &str) -> Value {
        Value::String(JsonString::from(value))
    }

    fn advance(clock: &Clock, seconds: u64) {
        let controls = clock.controls().expect("a controllable clock");
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(controls.answer(ClockCommand::Advance {
                us: ClockStep::new(seconds * 1_000_000).expect("a step"),
            }));
    }

    fn shown(secrets: &Secrets, said: &str) -> String {
        let mut result = Object::new();
        result.insert("said", text(said));
        let scrubbed = secrets.scrub_object(&result).unwrap_or(result);
        match scrubbed.get("said") {
            Some(Value::String(said)) => said.to_utf8().expect("utf8"),
            other => panic!("said is {other:?}"),
        }
    }

    #[test]
    fn a_code_learned_for_two_minutes_leaves_output_until_then_and_a_password_stays_hidden() {
        let clock = Clock::controllable();
        let mut secrets = Secrets::new(clock.clone());
        secrets.learn(["hunter2!"]);
        secrets.learn_expiring(["492039", ""], Span::from_secs(120));
        let said = "code 492039 password hunter2!";
        advance(&clock, 119);
        assert_eq!("code [REDACTED] password [REDACTED]", shown(&secrets, said));
        assert_eq!(
            b"<[REDACTED]>".to_vec(),
            secrets.scrub_bytes(b"<492039>".to_vec())
        );
        advance(&clock, 2);
        assert_eq!("code 492039 password [REDACTED]", shown(&secrets, said));
        assert_eq!(
            b"<492039>".to_vec(),
            secrets.scrub_bytes(b"<492039>".to_vec())
        );
        assert_eq!(1, secrets.ephemeral.len());
        secrets.learn(["other!"]);
        assert!(secrets.ephemeral.is_empty());
    }

    #[test]
    fn a_code_alone_is_scrubbed_and_overlaps_a_password_as_one_redaction() {
        let clock = Clock::controllable();
        let mut secrets = Secrets::new(clock.clone());
        secrets.learn_expiring(["r2fa1"], Span::from_secs(120));
        let failed = secrets.scrub_outcome(Outcome::Failed(Failure {
            code: UnstableErrorCode::InvalidRequest.into(),
            detail: NonEmptyText::new("typed r2fa1").expect("detail"),
        }));
        let Outcome::Failed(failure) = failed else {
            panic!("still a failure");
        };
        assert_eq!(
            Some("typed [REDACTED]".to_owned()),
            failure.detail.text().to_utf8()
        );
        secrets.learn(["hunter2"]);
        assert_eq!("<[REDACTED]>", shown(&secrets, "<hunter2fa1>"));
        advance(&clock, 120);
        assert_eq!("<[REDACTED]fa1>", shown(&secrets, "<hunter2fa1>"));
        let mut expired = Secrets::new(clock.clone());
        expired.learn_expiring(["r2fa1"], Span::from_secs(1));
        advance(&clock, 1);
        let mut result = Object::new();
        result.insert("said", text("typed r2fa1"));
        assert_eq!(None, expired.scrub_object(&result));
    }

    #[test]
    fn learned_values_leave_results_failures_and_warnings() {
        let mut secrets = Secrets::default();
        assert_eq!(None, secrets.scrub_object(&Object::new()));
        secrets.learn(["hunter2!", ""]);
        let mut nested = Object::new();
        nested.insert("url", text("https://a.example/?p=hunter2%21"));
        let mut result = Object::new();
        result.insert("status", text("filled"));
        result.insert("page", Value::Object(nested));
        result.insert(
            "list",
            Value::Array(vec![text("x hunter2! y"), Value::Bool(true)]),
        );
        let Outcome::Succeeded(scrubbed) = secrets.scrub_outcome(Outcome::Succeeded(result)) else {
            panic!("still a result");
        };
        let shown =
            String::from_utf8(crate::json::compact(&scrubbed).expect("json")).expect("utf8");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("[REDACTED]"), "{shown}");
        assert_eq!(Some(&text("filled")), scrubbed.get("status"));
        let failed = secrets.scrub_outcome(Outcome::Failed(Failure {
            code: UnstableErrorCode::InvalidRequest.into(),
            detail: NonEmptyText::new("typed hunter2! twice").expect("detail"),
        }));
        let Outcome::Failed(failure) = failed else {
            panic!("still a failure");
        };
        assert_eq!(
            Some("typed [REDACTED] twice".to_owned()),
            failure.detail.text().to_utf8()
        );
        let warned = secrets.scrub_warnings(&[Warning {
            code: WarningCode::parse(&JsonString::from("browser_restarted")).expect("code"),
            detail: NonEmptyText::new("cut at aHVudGVyMiE=").expect("detail"),
            fields: Object::new(),
        }]);
        assert_eq!(
            Some("cut at [REDACTED]".to_owned()),
            warned
                .first()
                .and_then(|warning| warning.detail.text().to_utf8())
        );
        let mut clean = Object::new();
        clean.insert("title", text("nothing here"));
        assert_eq!(None, secrets.scrub_object(&clean));
    }

    #[test]
    fn a_lone_surrogate_an_object_key_or_bytes_that_are_not_utf8_hide_no_secret() {
        let mut secrets = Secrets::default();
        secrets.learn(["hunter2!"]);
        let mut units = vec![0xd800];
        units.extend("x hunter2! y".encode_utf16());
        units.push(0xdc00);
        units.extend("aHVudGVyMiE=".encode_utf16());
        let mut result = Object::new();
        result.insert("title", Value::String(JsonString::from_units(units)));
        let mut keyed = Object::new();
        keyed.insert("hunter2!", text("value"));
        result.insert("headers", Value::Object(keyed));
        let scrubbed = secrets.scrub_object(&result).expect("scrubbed");
        let Some(Value::String(title)) = scrubbed.get("title") else {
            panic!("title kept");
        };
        let mut expected = vec![0xd800];
        expected.extend("x [REDACTED] y".encode_utf16());
        expected.push(0xdc00);
        expected.extend("[REDACTED]".encode_utf16());
        assert_eq!(expected, title.units());
        let Some(Value::Object(headers)) = scrubbed.get("headers") else {
            panic!("headers kept");
        };
        assert_eq!(Some(&text("value")), headers.get("[REDACTED]"));
        assert_eq!(None, headers.get("hunter2!"));
        let mut bytes = b"\xff\xfe<svg>".to_vec();
        bytes.extend_from_slice(b"hunter2!</svg>\x80");
        assert_eq!(
            b"\xff\xfe<svg>[REDACTED]</svg>\x80".to_vec(),
            secrets.scrub_bytes(bytes)
        );
    }

    #[test]
    fn filled_controls_are_masked_in_read_and_inspection_but_others_stay() {
        let mut secrets = Secrets::default();
        let tab = TabId::parse("tab-1").expect("tab");
        let filled = ElementTarget::new("0:d1:7").expect("target");
        let other = ElementTarget::new("0:d1:8").expect("target");
        secrets.filled(tab, &filled);
        let control = |target: &ElementTarget, value: &str| {
            RenderedPart::Control(ControlMark {
                target: target.clone(),
                value: Some(value.to_owned()),
                placeholder: None,
                shown_text: Some(value.to_owned()),
            })
        };
        let mut rendered = RenderedText {
            parts: vec![
                control(&filled, "alice@example.com"),
                RenderedPart::Frame(ChildFrame {
                    document: Some(RenderedText {
                        parts: vec![control(&filled, "deep")],
                    }),
                }),
                control(&other, "search words"),
            ],
        };
        secrets.mask_rendered(tab, &mut rendered);
        let shown = format!("{rendered:?}");
        assert!(!shown.contains("alice"), "{shown}");
        assert!(!shown.contains("deep"), "{shown}");
        assert!(shown.contains("search words"), "{shown}");
        let value = secrets.redact_inspection(
            tab,
            &filled,
            ElementInspection::Value(ValueInspection {
                input_type: Some("password".to_owned()),
                value: "hunter2!".to_owned(),
            }),
        );
        assert!(!format!("{value:?}").contains("hunter2"));
        let attribute = secrets.redact_inspection(
            tab,
            &filled,
            ElementInspection::Attribute(AttributeInspection {
                input_type: Some("email".to_owned()),
                value: "alice@example.com".to_owned(),
            }),
        );
        assert!(!format!("{attribute:?}").contains("alice"));
        let untouched = secrets.redact_inspection(
            tab,
            &other,
            ElementInspection::Value(ValueInspection {
                input_type: Some("search".to_owned()),
                value: "search words".to_owned(),
            }),
        );
        assert!(format!("{untouched:?}").contains("search words"));
        let found = |target: &ElementTarget, text: Option<&str>| ElementMatch {
            role: "textbox".to_owned(),
            name: Some("Email".to_owned()),
            target: Some(target.clone()),
            text: text.map(str::to_owned),
            name_mismatch: false,
        };
        let mut masked = found(&filled, Some("alice@example.com"));
        secrets.mask_match(tab, &mut masked);
        assert_eq!(found(&filled, Some("[REDACTED]")), masked);
        let mut empty = found(&filled, None);
        secrets.mask_match(tab, &mut empty);
        assert_eq!(found(&filled, None), empty);
        let mut kept = found(&other, Some("search words"));
        secrets.mask_match(tab, &mut kept);
        assert_eq!(found(&other, Some("search words")), kept);
    }

    #[test]
    fn filled_targets_belong_to_their_tab_until_it_is_forgotten() {
        let mut secrets = Secrets::default();
        let tab = TabId::parse("tab-1").expect("tab");
        let target = ElementTarget::new("0:d1:7").expect("target");
        secrets.filled(tab, &target);
        assert!(secrets.is_filled(tab, "0:d1:7"));
        assert_eq!(vec![target.clone()], secrets.filled_in(tab));
        assert!(!secrets.is_filled(TabId::parse("tab-2").expect("tab"), "0:d1:7"));
        secrets.unfilled(tab, &target);
        assert!(!secrets.is_filled(tab, "0:d1:7"));
        secrets.filled(tab, &target);
        secrets.forget_tab(tab);
        assert!(secrets.filled_in(tab).is_empty());
        secrets.filled(tab, &target);
        secrets.forget_all_tabs();
        assert!(!secrets.is_filled(tab, "0:d1:7"));
    }
}
