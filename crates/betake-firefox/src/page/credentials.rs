use betake_adapter_protocol::types::{
    AdapterError, CaptureCandidate, CaptureCandidateKind, CaptureCandidatesResult, CaptureOrigins,
    CaptureVia, Cookie, FieldContext, FieldOrigins, SecretFillKind, SecretFillStatus,
};
use betake_adapter_protocol::{ElementTarget, FiniteF64, SecretText};
use betake_core::credentials::{
    FieldReading, FrameTruth, Submission, WebOrigin, check_fill, redact_blind_label,
};

use super::fault::{Fault, Step, detached};
use super::reply::{field, int, is_true, list, number, object, target, text};
use super::target::{TOP_FRAME, Target, markers, scoped};
use super::{Host, Page};
use crate::scripts::{
    CAPTURE_CANDIDATES_SCRIPT, CAPTURE_READ_SCRIPT, FIELD_CONTEXT_SCRIPT, GUARD_FORM_SCRIPT,
    OTP_BOX_SCRIPT, OTP_GROUP_SCRIPT, SECRET_MATCH_SCRIPT,
};
use crate::wire::json::{Json, Object};

const CONTEXT_FAILURE: &str = "the field could not be read";

pub struct OtpBox {
    pub focused: bool,
    pub occupied: bool,
}

pub enum CaptureRead {
    Dom {
        masked: bool,
        value: Option<SecretText>,
    },
    Clipboard,
}

struct FrameState {
    frame: i64,
    parent: Option<i64>,
    url: Option<String>,
    sandboxed: bool,
}

impl FrameState {
    fn origin(&self) -> Option<String> {
        self.url
            .as_deref()
            .and_then(WebOrigin::of_url)
            .map(|origin| origin.to_string())
    }
}

fn safe_ancestry(frames: &[FrameState], frame: i64, origin: Option<&str>) -> bool {
    let mut current = frame;
    for _ in 0..frames.len() {
        let Some(state) = frames.iter().find(|state| state.frame == current) else {
            return false;
        };
        if state.sandboxed
            || origin.is_some_and(|expected| state.origin().as_deref() != Some(expected))
        {
            return false;
        }
        match state.parent {
            None => return current == TOP_FRAME,
            Some(parent) => current = parent,
        }
    }
    false
}

fn sandboxed_ancestry(frames: &[FrameState], frame: i64) -> bool {
    !safe_ancestry(frames, frame, None)
}

fn same_origin_ancestry(frames: &[FrameState], frame: i64, expected_origin: &str) -> bool {
    safe_ancestry(frames, frame, Some(expected_origin))
}

fn frame_states(found: &Json) -> Vec<FrameState> {
    list(found)
        .unwrap_or_default()
        .iter()
        .filter_map(object)
        .filter_map(|item| {
            Some(FrameState {
                frame: int(field(item, "frame"))?,
                parent: int(field(item, "parent")),
                url: text(field(item, "url")).map(str::to_owned),
                sandboxed: is_true(field(item, "sandboxed")),
            })
        })
        .collect()
}

fn reading(read: &Json) -> Option<FieldReading> {
    FieldReading::of_text(&read.to_text())
}

fn capture_read(read: Json, via: CaptureVia) -> Option<CaptureRead> {
    let mut fields = read.into_object()?;
    let value = fields.take("value")?;
    let value = if value.is_null() {
        None
    } else {
        Some(SecretText::new(value.into_string()?))
    };
    let masked = fields.get("masked")?.as_bool()?;
    match (fields.text("action")?, via) {
        ("dom", CaptureVia::Auto | CaptureVia::Dom) => Some(CaptureRead::Dom { masked, value }),
        ("clipboard", CaptureVia::Auto | CaptureVia::Clipboard) if value.is_none() && !masked => {
            Some(CaptureRead::Clipboard)
        }
        _ => None,
    }
}

fn candidate(item: &Json, frame: i64) -> Option<CaptureCandidate> {
    let fields = object(item)?;
    let kind = CaptureCandidateKind::from_name(fields.text("kind")?)?;
    let label = match kind {
        CaptureCandidateKind::Input
        | CaptureCandidateKind::Code
        | CaptureCandidateKind::Pre
        | CaptureCandidateKind::Text => None,
        CaptureCandidateKind::Button
        | CaptureCandidateKind::Heading
        | CaptureCandidateKind::Dialog => fields.text("label").and_then(redact_blind_label),
    };
    let length = fields.get("byte_len")?;
    let byte_len = if length.is_null() {
        None
    } else {
        Some(int(length).filter(|length| *length >= 0)?)
    };
    Some(CaptureCandidate {
        target: target(fields.get("target")?, frame)?.token()?,
        kind,
        byte_len,
        multiline: fields.get("multiline")?.as_bool()?,
        masked: fields.get("masked")?.as_bool()?,
        command_like: fields.get("command_like")?.as_bool()?,
        label,
    })
}

fn cookie(item: &Object) -> Option<Cookie> {
    let when = field(item, "expires");
    let expires = if when.is_null() {
        None
    } else {
        Some(FiniteF64::new(number(when)?)?)
    };
    Some(Cookie {
        name: text(field(item, "name"))?.to_owned(),
        value: text(field(item, "value"))?.to_owned(),
        domain: text(field(item, "domain"))?.to_owned(),
        path: text(field(item, "path"))?.to_owned(),
        expires,
        secure: field(item, "secure").as_bool()?,
        http_only: field(item, "httpOnly").as_bool()?,
    })
}

pub fn cookies(found: &Json) -> Option<Vec<Cookie>> {
    list(found)?
        .iter()
        .map(|item| object(item).and_then(cookie))
        .collect()
}

impl<H: Host> Page<'_, H> {
    pub async fn check_capture_origins(
        &mut self,
        frame: i64,
        expected: &CaptureOrigins,
    ) -> Result<bool, AdapterError> {
        let frames = frame_states(&self.frames().await.map_err(Fault::into_error)?);
        Ok(expected.top_origin == expected.frame_origin
            && same_origin_ancestry(&frames, frame, &expected.frame_origin))
    }

    pub async fn capture_read(
        &mut self,
        target: &ElementTarget,
        via: CaptureVia,
    ) -> Result<CaptureRead, AdapterError> {
        let element = scoped(target).ok_or_else(|| detached().into_error())?;
        let arg = Object::new().with("via", via.as_str());
        match self
            .run(
                element.frame(),
                CAPTURE_READ_SCRIPT,
                arg.into(),
                Some(&element),
            )
            .await
        {
            Ok(read) => capture_read(read, via).ok_or_else(|| Fault::Malformed.into_error()),
            Err(fault) => Err(self
                .element_failure(fault, Some(&element), CONTEXT_FAILURE)
                .await
                .into_error()),
        }
    }

    pub async fn capture_candidates(
        &mut self,
        limit: usize,
    ) -> Result<CaptureCandidatesResult, AdapterError> {
        let frames = frame_states(&self.frames().await.map_err(Fault::into_error)?);
        let top = frames.iter().find(|state| state.frame == TOP_FRAME);
        let origin = top.and_then(FrameState::origin);
        let children = frames.iter().filter(|state| {
            state.frame != TOP_FRAME
                && origin
                    .as_deref()
                    .is_some_and(|expected| same_origin_ancestry(&frames, state.frame, expected))
        });
        let mut candidates = Vec::new();
        for state in top
            .filter(|state| !state.sandboxed)
            .into_iter()
            .chain(children)
        {
            let remaining = limit - candidates.len();
            if remaining == 0 {
                break;
            }
            let arg = Object::new().with("limit", remaining as u64);
            let found = match self
                .run(state.frame, CAPTURE_CANDIDATES_SCRIPT, arg.into(), None)
                .await
            {
                Ok(found) => found,
                Err(Fault::Stale | Fault::Gone) if state.frame != TOP_FRAME => continue,
                Err(fault) => return Err(fault.into_error()),
            };
            let malformed = || Fault::Malformed.into_error();
            let items = object(&found)
                .and_then(|fields| list(field(fields, "candidates")))
                .ok_or_else(malformed)?;
            for item in items.iter().take(remaining) {
                candidates.push(candidate(item, state.frame).ok_or_else(malformed)?);
            }
        }
        Ok(CaptureCandidatesResult { origin, candidates })
    }

    pub async fn otp_box(&mut self, target: &Target) -> Result<Option<OtpBox>, AdapterError> {
        let read = self
            .run(target.frame(), OTP_BOX_SCRIPT, Json::Null, Some(target))
            .await;
        let fields = match read {
            Ok(Json::Object(ref fields)) => fields,
            Ok(Json::Null) | Err(Fault::Stale | Fault::Gone) => return Ok(None),
            Ok(_) => return Err(Fault::Malformed.into_error()),
            Err(fault) => return Err(fault.into_error()),
        };
        let flag = |name| {
            field(fields, name)
                .as_bool()
                .ok_or_else(|| Fault::Malformed.into_error())
        };
        Ok(Some(OtpBox {
            focused: flag("focused")?,
            occupied: flag("occupied")?,
        }))
    }

    pub async fn otp_group(
        &mut self,
        first: &ElementTarget,
        length: usize,
    ) -> Result<Vec<ElementTarget>, AdapterError> {
        let element = scoped(first).ok_or_else(|| detached().into_error())?;
        let frame = element.frame();
        let found = match self
            .run(
                frame,
                OTP_GROUP_SCRIPT,
                Json::from(length as u64),
                Some(&element),
            )
            .await
        {
            Ok(found) => found,
            Err(fault) => {
                return Err(self
                    .element_failure(fault, Some(&element), CONTEXT_FAILURE)
                    .await
                    .into_error());
            }
        };
        let malformed = || Fault::Malformed.into_error();
        let fields = list(&found).ok_or_else(malformed)?;
        if fields.is_empty() {
            return Ok(Vec::new());
        }
        if fields.len() != length || target(&fields[0], frame).as_ref() != Some(&element) {
            return Err(malformed());
        }
        let mut tokens = vec![first.clone()];
        for field in &fields[1..] {
            let token = target(field, frame)
                .filter(|field| field.document() == element.document())
                .and_then(|field| field.token())
                .ok_or_else(malformed)?;
            if tokens.contains(&token) {
                return Err(malformed());
            }
            tokens.push(token);
        }
        Ok(tokens)
    }

    pub async fn secret_matches(
        &mut self,
        fields: &[ElementTarget],
        expected: &str,
        kind: SecretFillKind,
        complete: bool,
    ) -> Result<bool, AdapterError> {
        let targets = fields
            .iter()
            .map(scoped)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| detached().into_error())?;
        let first = targets
            .first()
            .ok_or_else(|| Fault::Malformed.into_error())?;
        let totp = kind == SecretFillKind::Totp;
        let arg = Object::new()
            .with("fields", markers(&targets))
            .with("expected", expected)
            .with("totp", totp)
            .with("complete", complete);
        match self
            .run(first.frame(), SECRET_MATCH_SCRIPT, arg.into(), None)
            .await
        {
            Ok(Json::Bool(matches)) => Ok(matches),
            Ok(Json::Null) | Err(Fault::Stale | Fault::Gone) => Ok(complete && totp),
            Ok(_) => Err(Fault::Malformed.into_error()),
            Err(fault) => Err(fault.into_error()),
        }
    }

    pub async fn prepare_secret(
        &mut self,
        target: &ElementTarget,
        reveal: bool,
        origins: &FieldOrigins,
        kind: SecretFillKind,
    ) -> Result<Option<SecretFillStatus>, AdapterError> {
        let context = self.field_context(target, reveal).await?;
        match check_fill(&context, origins, kind) {
            Err(status) => Ok(Some(status)),
            Ok(Submission::Allow) => Ok(None),
            Ok(Submission::BlockNative) => {
                let element = scoped(target).ok_or_else(|| detached().into_error())?;
                match self
                    .run(
                        element.frame(),
                        GUARD_FORM_SCRIPT,
                        Json::Bool(false),
                        Some(&element),
                    )
                    .await
                {
                    Ok(Json::Bool(true)) => Ok(None),
                    Ok(_) => Ok(Some(SecretFillStatus::UnsafeForm)),
                    Err(fault) => Err(self
                        .element_failure(fault, Some(&element), CONTEXT_FAILURE)
                        .await
                        .into_error()),
                }
            }
        }
    }

    pub async fn field_context(
        &mut self,
        target: &ElementTarget,
        reveal: bool,
    ) -> Result<FieldContext, AdapterError> {
        let element = scoped(target)
            .ok_or_else(detached)
            .map_err(Fault::into_error)?;
        if reveal {
            self.host.reveal(&element).await?;
        }
        match self.read_context(&element).await {
            Ok(context) => Ok(context),
            Err(fault) => Err(self
                .element_failure(fault, Some(&element), CONTEXT_FAILURE)
                .await
                .into_error()),
        }
    }

    async fn read_context(&mut self, element: &Target) -> Step<FieldContext> {
        let read = self
            .run(
                element.frame(),
                FIELD_CONTEXT_SCRIPT,
                Json::Null,
                Some(element),
            )
            .await?;
        let reading = reading(&read).ok_or(Fault::Malformed)?;
        let frames = frame_states(&self.frames().await?);
        let url = |frame: i64| {
            frames
                .iter()
                .find(|state| state.frame == frame)
                .and_then(|state| state.url.as_deref())
        };
        let frame_sandboxed = sandboxed_ancestry(&frames, element.frame());
        Ok(reading.context(FrameTruth {
            top: url(TOP_FRAME),
            frame: url(element.frame()),
            frame_sandboxed,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CaptureCandidateKind, candidate, cookies, frame_states, reading, same_origin_ancestry,
        sandboxed_ancestry,
    };
    use crate::page::Target;
    use crate::wire::json::Json;

    fn parsed(text: &str) -> Json {
        Json::parse(text).unwrap()
    }

    #[test]
    fn frames_carry_their_sandbox_flag_and_a_missing_flag_is_not_sandboxed() {
        let states = frame_states(&parsed(
            r#"[{"frame":0,"parent":null,"url":"https://a.example/","sandboxed":false},
                {"frame":9,"parent":0,"url":"about:srcdoc","sandboxed":true},
                {"frame":"bad"}]"#,
        ));
        assert_eq!(2, states.len());
        assert!(states[1].sandboxed);
        assert_eq!(Some("about:srcdoc"), states[1].url.as_deref());
    }

    #[test]
    fn a_frame_below_a_sandboxed_or_unknown_frame_counts_as_sandboxed() {
        let states = frame_states(&parsed(
            r#"[{"frame":0,"parent":null,"url":"https://a.example/","sandboxed":false},
                {"frame":1,"parent":0,"url":"https://a.example/box","sandboxed":true},
                {"frame":2,"parent":1,"url":"https://a.example/leaf","sandboxed":false},
                {"frame":3,"parent":0,"url":"https://a.example/plain","sandboxed":false},
                {"frame":4,"parent":7,"url":"https://a.example/lost","sandboxed":false},
                {"frame":5,"parent":null,"url":"https://a.example/root","sandboxed":false}]"#,
        ));
        assert!(!sandboxed_ancestry(&states, 0));
        assert!(!sandboxed_ancestry(&states, 3));
        assert!(sandboxed_ancestry(&states, 2));
        assert!(sandboxed_ancestry(&states, 4));
        assert!(sandboxed_ancestry(&states, 5));
        assert!(sandboxed_ancestry(&states, 9));
    }

    #[test]
    fn capture_requires_an_unbroken_same_origin_chain_to_the_top() {
        let states = frame_states(&parsed(
            r#"[{"frame":0,"parent":null,"url":"https://A.example:443/"},
                {"frame":1,"parent":0,"url":"https://a.example/child"},
                {"frame":2,"parent":1,"url":"https://a.example/leaf"},
                {"frame":3,"parent":0,"url":"https://b.example/"},
                {"frame":4,"parent":3,"url":"https://a.example/leaf"},
                {"frame":5,"parent":0,"url":"https://a.example/","sandboxed":true},
                {"frame":6,"parent":5,"url":"https://a.example/leaf"},
                {"frame":7,"parent":8,"url":"https://a.example/lost"},
                {"frame":9,"parent":9,"url":"https://a.example/loop"},
                {"frame":10,"parent":null,"url":"https://a.example/"},
                {"frame":11,"parent":0,"url":"about:blank"}]"#,
        ));
        for frame in 0..=11 {
            assert_eq!(
                frame <= 2,
                same_origin_ancestry(&states, frame, "https://a.example"),
                "{frame}"
            );
        }
        assert!(!same_origin_ancestry(&states, 3, "https://b.example"));
        let mut states = states;
        states[0].sandboxed = true;
        assert!(!same_origin_ancestry(&states, 0, "https://a.example"));
        assert!(!same_origin_ancestry(&states, 2, "https://a.example"));
    }

    #[test]
    fn candidates_scope_targets_and_only_keep_redacted_control_labels() {
        let item = parsed(
            r#"{"target":{"$element":"copy","$document":"doc"},"kind":"button",
            "byte_len":null,"multiline":false,"masked":false,"command_like":false,
            "label":"Copy sk_live_abc"}"#,
        );
        let parsed = candidate(&item, 7).unwrap();
        assert_eq!(parsed.kind, CaptureCandidateKind::Button);
        assert_eq!(Some("Copy [redacted]"), parsed.label.as_deref());
        assert_eq!(Some(parsed.target), Target::new(7, "doc", "copy").token());
        assert_eq!(parsed.byte_len, None);
        let mut fields = item.into_object().unwrap();
        fields.set("byte_len", 35_i64);
        fields.set("multiline", true);
        fields.set("command_like", true);
        for kind in ["input", "pre", "code", "text"] {
            fields.set("kind", kind);
            let parsed = candidate(&fields.clone().into(), 1).unwrap();
            assert_eq!(None, parsed.label);
            assert_eq!(Some(35), parsed.byte_len);
            assert!(parsed.multiline && parsed.command_like && !parsed.masked);
        }
        fields.set("kind", "other");
        assert!(candidate(&fields.clone().into(), 1).is_none());
        fields.set("kind", "text");
        fields.set("target", "bogus");
        assert!(candidate(&fields.into(), 1).is_none());
    }

    #[test]
    fn a_field_reading_crosses_from_the_wire_json() {
        let read = parsed(
            r#"{"document_origin":"https://a.example","sandboxed":false,"has_form":false,
                "actions":[],"methods":[],"input_type":"password","autocomplete":"",
                "visible":true,"unoccluded":true}"#,
        );
        assert_eq!("password", reading(&read).unwrap().input_type);
        assert!(reading(&parsed("{}")).is_none());
    }

    #[test]
    fn cookies_parse_whole_or_not_at_all_and_replies_name_their_parts() {
        let found = cookies(&parsed(
            r#"[{"name":"sid","value":"v","domain":".a.example","path":"/","expires":17.5,
                 "secure":true,"httpOnly":true}]"#,
        ))
        .unwrap();
        assert_eq!("sid", found[0].name);
        assert_eq!(Some(17.5), found[0].expires.map(|when| when.get()));
        assert!(cookies(&parsed(r#"[{"name":"sid"}]"#)).is_none());
    }
}
